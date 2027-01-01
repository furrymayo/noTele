use super::*;
use crate::CameraId;
use crate::camera::{CameraMount, CameraPose, Ptz, RadialDistortion};
use crate::conformance::SplitMix64;

const RASTER: ImageSize = ImageSize::HD_1080;

/// A long-lens CF reference (the stand-in's geometry: 28 600 px, 130 m
/// from the plate, 7.6 m up), with a little barrel distortion.
fn reference() -> CameraModel {
    CameraModel {
        mount: CameraMount {
            camera: CameraId("cf".into()),
            rotation_centre: FieldPoint::new(130.718, 3.048, 7.62),
            attitude: MountAttitude {
                roll_rad: 2e-3,
                pitch_rad: -1e-3,
            },
            nodal_offset_m: 0.2,
        },
        raster: RASTER,
        principal_point: ImagePoint::new(962.0, 538.0),
        max_valid_radius: 0.9,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: -1.5894,
                tilt_rad: 0.0571,
                focal_px: 28_600.0,
            },
            distortion: RadialDistortion { k1: -5e-3, k2: 0.0 },
        },
    }
}

fn gauss(rng: &mut SplitMix64) -> f64 {
    let (u1, u2) = (rng.unit().max(1e-300), rng.unit());
    (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
}

/// Patch centres on a grid over the reference image.
fn grid(nx: u32, ny: u32) -> Vec<ImagePoint> {
    let mut out = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            out.push(ImagePoint::new(
                100.0 + 1720.0 * f64::from(i) / f64::from(nx - 1),
                80.0 + 920.0 * f64::from(j) / f64::from(ny - 1),
            ));
        }
    }
    out
}

fn truth_motion() -> ReferenceMotion {
    ReferenceMotion {
        right_rad: 3.1e-3,
        down_rad: -8.2e-3,
        axis_rad: 4e-4,
        ln_focal_ratio: 0.08,
    }
}

fn matches(
    r: &CameraModel,
    m: &ReferenceMotion,
    pts: &[ImagePoint],
    sigma: f64,
    rng: &mut SplitMix64,
) -> Vec<Correspondence> {
    pts.iter()
        .filter_map(|&q| {
            let p = warp(r, m, q)?;
            Some(Correspondence {
                reference_px: q,
                frame_px: ImagePoint::new(p.u + sigma * gauss(rng), p.v + sigma * gauss(rng)),
                ncc: 0.9,
                info: ISOTROPIC,
            })
        })
        .collect()
}

/// Largest image distance between two motions' warps over the raster.
fn image_gap(r: &CameraModel, a: &ReferenceMotion, b: &ReferenceMotion) -> f64 {
    grid(5, 4)
        .into_iter()
        .filter_map(|q| Some(warp(r, a, q)?.distance(warp(r, b, q)?)))
        .fold(0.0, f64::max)
}

#[test]
fn the_warp_inverts_and_is_the_identity_for_no_motion() {
    let r = reference();
    for q in grid(4, 3) {
        let p = warp(&r, &ReferenceMotion::IDENTITY, q).unwrap();
        assert!(p.distance(q) < 1e-9, "{p:?} {q:?}");
        let m = truth_motion();
        let back = unwarp(&r, &m, warp(&r, &m, q).unwrap()).unwrap();
        assert!(back.distance(q) < 1e-7);
    }
}

#[test]
fn rotation_vector_and_log_round_trip() {
    for w in [[1e-3, -2e-3, 5e-4], [0.0, 0.0, 0.0], [0.3, -0.1, 0.2]] {
        let back = rotation_log(&rotation_vector(w)).unwrap();
        for k in 0..3 {
            assert!((back[k] - w[k]).abs() < 1e-12, "{w:?} {back:?}");
        }
        assert!(rotation_vector(w).orthonormality_error() < 1e-14);
    }
}

#[test]
fn the_fit_recovers_a_generated_motion_from_a_far_seed() {
    let r = reference();
    let t = truth_motion();
    let mut rng = SplitMix64::new(3);
    let c = matches(&r, &t, &grid(8, 6), 0.1, &mut rng);
    let f = fit(&r, &c, ReferenceMotion::IDENTITY, RASTER, 1.0).unwrap();
    assert_eq!(f.inliers, c.len());
    assert_eq!(f.quadrants, 4);
    let gap = image_gap(&r, &f.motion, &t);
    assert!(gap < 0.08, "image gap {gap} px");
    assert!(f.rms_px < 0.2, "{}", f.rms_px);
    assert_eq!(
        judge(&counts(c.len()), Some(&f), DEFAULT_FOCAL_RATIO_RANGE),
        None
    );
    // Noise-free: exact.
    let c = matches(&r, &t, &grid(8, 6), 0.0, &mut rng);
    let f = fit(&r, &c, ReferenceMotion::IDENTITY, RASTER, 1.0).unwrap();
    assert!(image_gap(&r, &f.motion, &t) < 1e-6);
    // The covariance's residual sigma is floored on a noise-free frame.
    assert!((f.sigma_px - SIGMA_FLOOR_PX).abs() < 1e-12);
}

#[test]
fn the_fit_works_in_a_half_raster_with_1080p_thresholds() {
    // A 960 x 540 frame: the reference camera scaled by 1/2; residuals are
    // reported in 1080p-equivalent pixels (twice the raster's).
    let mut r = reference();
    r.raster = ImageSize {
        width: 960,
        height: 540,
    };
    r.principal_point = ImagePoint::new(481.0, 269.0);
    r.pose.ptz.focal_px *= 0.5;
    let pts: Vec<ImagePoint> = grid(8, 6)
        .into_iter()
        .map(|p| ImagePoint::new(p.u / 2.0, p.v / 2.0))
        .collect();
    let mut rng = SplitMix64::new(5);
    let c = matches(&r, &truth_motion(), &pts, 0.1, &mut rng);
    let f = fit(&r, &c, ReferenceMotion::IDENTITY, r.raster, 2.0).unwrap();
    assert_eq!(f.quadrants, 4);
    // 0.1 raster px of noise per axis: about 0.14 raster px of residual
    // length, 0.28 in 1080p-equivalent px.
    assert!(f.rms_px > 0.18 && f.rms_px < 0.4, "{}", f.rms_px);
}

fn counts(n: usize) -> MatchCounts {
    MatchCounts {
        patches: n,
        usable: n,
        bracketed: n,
        above_floor: n,
    }
}

fn chi2(c: &[[f64; 4]; 4], d: [f64; 4]) -> f64 {
    let ci = invert(*c).unwrap();
    let mut s = 0.0;
    for i in 0..4 {
        for j in 0..4 {
            s += d[i] * ci[i][j] * d[j];
        }
    }
    s
}

#[test]
fn the_covariance_is_honest_by_monte_carlo() {
    // Independent Gaussian matching noise: s² (JᵀWJ)⁻¹ should give chi²(4)
    // errors: mean 4, 95 % below 9.488.
    let r = reference();
    let t = truth_motion();
    let mut rng = SplitMix64::new(11);
    let pts = grid(8, 6);
    let trials = 300;
    let (mut sum, mut inside, mut inside_used) = (0.0, 0, 0);
    for _ in 0..trials {
        let c = matches(&r, &t, &pts, 0.15, &mut rng);
        let f = fit(&r, &c, t, RASTER, 1.0).unwrap();
        let d: [f64; 4] = std::array::from_fn(|k| f.motion.params()[k] - t.params()[k]);
        let x = chi2(&f.covariance_plain, d);
        sum += x;
        inside += usize::from(x <= 9.488);
        inside_used += usize::from(chi2(&f.covariance, d) <= 9.488);
    }
    let mean = sum / f64::from(trials);
    let share = inside as f64 / f64::from(trials);
    assert!((3.3..=4.8).contains(&mean), "mean chi2 {mean}");
    assert!((0.91..=0.99).contains(&share), "95 % share {share}");
    // The covariance in use is never smaller than the plain one.
    assert!(inside_used >= inside, "{inside_used} {inside}");
}

#[test]
fn the_cluster_covariance_grows_under_spatially_correlated_error() {
    // A smooth displacement field (shimmer-like, one wave across the frame)
    // on top of the noise: the plain covariance cannot see the correlation;
    // the cluster estimate is larger.
    let r = reference();
    let t = truth_motion();
    let mut rng = SplitMix64::new(17);
    let mut c = matches(&r, &t, &grid(10, 7), 0.05, &mut rng);
    for m in &mut c {
        let phase = m.reference_px.u / 600.0 + m.reference_px.v / 450.0;
        m.frame_px.u += 0.3 * phase.sin();
        m.frame_px.v += 0.3 * (1.3 * phase).cos();
    }
    let f = fit(&r, &c, t, RASTER, 1.0).unwrap();
    let cl = f.covariance_cluster.unwrap();
    assert!(trace(&cl) > trace(&f.covariance_plain));
    // The inflated plain covariance dominates both in every direction.
    let k = inflation(&f.covariance_plain, &cl).unwrap();
    assert!(k > 1.0);
    let big = scaled(&f.covariance_plain, k);
    let mut rng = SplitMix64::new(3);
    for _ in 0..50 {
        let d: [f64; 4] = std::array::from_fn(|_| gauss(&mut rng));
        let q = |m: &[[f64; 4]; 4]| -> f64 {
            (0..4)
                .map(|i| (0..4).map(|j| d[i] * m[i][j] * d[j]).sum::<f64>())
                .sum()
        };
        assert!(q(&big) >= q(&cl) * (1.0 - 1e-9) && q(&big) >= q(&f.covariance_plain));
    }
}

#[test]
fn each_refusal_reads_in_its_order() {
    let r = reference();
    let t = truth_motion();
    let mut rng = SplitMix64::new(23);
    let range = DEFAULT_FOCAL_RATIO_RANGE;
    let good = matches(&r, &t, &grid(8, 6), 0.05, &mut rng);
    let n = good.len();
    let f = fit(&r, &good, t, RASTER, 1.0).unwrap();
    assert_eq!(judge(&counts(n), Some(&f), range), None);
    // Counts before the fit, in order.
    let mut k = counts(n);
    k.usable = 15;
    assert_eq!(
        judge(&k, Some(&f), range),
        Some(RegistrationRefusal::PatchCount)
    );
    let mut k = counts(n);
    k.bracketed = 15;
    assert_eq!(
        judge(&k, Some(&f), range),
        Some(RegistrationRefusal::SearchRange)
    );
    let mut k = counts(n);
    k.above_floor = 15;
    assert_eq!(
        judge(&k, Some(&f), range),
        Some(RegistrationRefusal::NccFloor)
    );
    assert_eq!(
        judge(&counts(n), None, range),
        Some(RegistrationRefusal::TooFewInliers)
    );
    // A match under the NCC floor never enters the fit.
    let mut low = good.clone();
    for m in low.iter_mut().skip(12) {
        m.ncc = 0.49;
    }
    let f12 = fit(&r, &low, t, RASTER, 1.0).unwrap();
    assert_eq!(f12.inliers, 12);
    assert_eq!(
        judge(&counts(n), Some(&f12), range),
        Some(RegistrationRefusal::TooFewInliers)
    );
    // Wrong matches drop out of the fit as outliers.
    let mut wrong = good.clone();
    for m in wrong.iter_mut().step_by(5) {
        m.frame_px.u += 4.0 + 6.0 * rng.unit();
        m.frame_px.v -= 4.0 + 6.0 * rng.unit();
    }
    let fw = fit(&r, &wrong, t, RASTER, 1.0).unwrap();
    assert_eq!(fw.inliers, n - n.div_ceil(5));
    assert!(image_gap(&r, &fw.motion, &t) < 0.1);
    assert_eq!(judge(&counts(n), Some(&fw), range), None);
    // Quadrants: every patch in the left half.
    let left: Vec<Correspondence> = good
        .iter()
        .copied()
        .filter(|m| m.frame_px.u < 900.0)
        .collect();
    let fl = fit(&r, &left, t, RASTER, 1.0).unwrap();
    assert!(fl.inliers >= MIN_INLIERS && fl.quadrants == 2);
    assert_eq!(
        judge(&counts(left.len()), Some(&fl), range),
        Some(RegistrationRefusal::TooFewQuadrants)
    );
    // Residual: 0.6 px of noise per axis.
    let noisy = matches(&r, &t, &grid(8, 6), 0.6, &mut rng);
    let fr = fit(&r, &noisy, t, RASTER, 1.0).unwrap();
    assert!(fr.rms_px > MAX_RESIDUAL_PX, "{}", fr.rms_px);
    assert_eq!(
        judge(&counts(n), Some(&fr), range),
        Some(RegistrationRefusal::Residual)
    );
    // Focal ratio 1.083 outside a [0.9, 1.05] range.
    assert_eq!(
        judge(&counts(n), Some(&f), [0.9, 1.05]),
        Some(RegistrationRefusal::FocalRange)
    );
    // The model check without a result refuses (never a pass by default).
    let mut fm = f.clone();
    fm.model_check = None;
    assert_eq!(
        judge(&counts(n), Some(&fm), range),
        Some(RegistrationRefusal::ModelCheck)
    );
    assert_eq!(RegistrationRefusal::WORDS.len(), 12);
    assert_eq!(
        RegistrationRefusal::LensUncertified { reference: 2 }.word(),
        RegistrationRefusal::WORDS[0]
    );
    assert_eq!(
        RegistrationRefusal::MountShift.word(),
        RegistrationRefusal::WORDS[11]
    );
}

/// Ground points the reference sees, around the plate.
fn ground_points(r: &CameraModel) -> Vec<FieldPoint> {
    let mut out = Vec::new();
    for q in grid(8, 6) {
        if let Some(ray) = r.pixel_ray(q)
            && ray.direction.z < 0.0
        {
            out.push(ray.at(-ray.origin.z / ray.direction.z));
        }
    }
    out
}

#[test]
fn the_model_check_fires_on_a_translated_camera_and_not_on_a_turned_one() {
    let r = reference();
    let pts = ground_points(&r);
    assert!(pts.len() >= 40);
    // The head moved 5 mm sideways and 5 mm down on its platform: the
    // ground seen from a new position is a plane-induced homography, not a
    // rotation about the calibrated centre (at these grazing angles a few
    // millimetres already give 0.25 px of residual).
    let mut moved = r.clone();
    moved.mount.rotation_centre = FieldPoint::new(130.718, 3.053, 7.615);
    let mut rng = SplitMix64::new(29);
    let c: Vec<Correspondence> = pts
        .iter()
        .filter_map(|x| {
            let (a, b) = (r.project(*x)?, moved.project(*x)?);
            Some(Correspondence {
                reference_px: a,
                frame_px: ImagePoint::new(
                    b.u + 0.03 * gauss(&mut rng),
                    b.v + 0.03 * gauss(&mut rng),
                ),
                ncc: 0.9,
                info: ISOTROPIC,
            })
        })
        .collect();
    let f = fit(&r, &c, ReferenceMotion::IDENTITY, RASTER, 1.0).unwrap();
    let mc = f.model_check.unwrap();
    assert!(mc.ratio > MODEL_CHECK_MARGIN, "{mc:?}");
    assert!(
        f.rms_px <= MAX_RESIDUAL_PX,
        "rms {} px: the residual rule alone would pass it",
        f.rms_px
    );
    assert_eq!(
        judge(&counts(c.len()), Some(&f), DEFAULT_FOCAL_RATIO_RANGE),
        Some(RegistrationRefusal::ModelCheck)
    );
    // Pure rotation and zoom with the same noise: the check passes.
    let turned = matches(&r, &truth_motion(), &grid(8, 6), 0.03, &mut rng);
    let ft = fit(&r, &turned, ReferenceMotion::IDENTITY, RASTER, 1.0).unwrap();
    let mt = ft.model_check.unwrap();
    assert!(mt.ratio < 1.2, "{mt:?}");
}

#[test]
fn composition_is_the_reference_rotation_after_the_motion_exactly() {
    let r = reference();
    for m in [
        ReferenceMotion::IDENTITY,
        truth_motion(),
        ReferenceMotion {
            axis_rad: -2e-3,
            ..truth_motion()
        },
    ] {
        let c = compose(&r, &m).unwrap();
        let want = m.rotation().compose(&r.rotation());
        for (a, b) in c.rotation().m.iter().flatten().zip(want.m.iter().flatten()) {
            assert!((a - b).abs() < 1e-12);
        }
        assert!(c.centre().distance(r.centre()) < 1e-12);
        assert!((c.pose.ptz.focal_px - r.pose.ptz.focal_px * m.focal_ratio()).abs() < 1e-9);
        assert_eq!(c.pose.distortion, r.pose.distortion);
        assert_eq!(c.principal_point, r.principal_point);
        // Projecting a field point through the composed camera is the warp of
        // its reference image.
        for x in ground_points(&r).into_iter().step_by(7) {
            let (a, b) = (
                c.project(x).unwrap(),
                warp(&r, &m, r.project(x).unwrap()).unwrap(),
            );
            assert!(a.distance(b) < 1e-6, "{a:?} {b:?}");
        }
        // Carried back by calibrated geometry.
        let back = ReferenceMotion::between(&r, &c).unwrap();
        assert!(image_gap(&r, &back, &m) < 1e-6);
    }
    let i = compose(&r, &ReferenceMotion::IDENTITY).unwrap();
    assert!((i.pose.ptz.pan_rad - r.pose.ptz.pan_rad).abs() < 1e-9);
    assert!((i.pose.ptz.tilt_rad - r.pose.ptz.tilt_rad).abs() < 1e-9);
    assert!((i.mount.attitude.roll_rad - r.mount.attitude.roll_rad).abs() < 1e-9);
}

#[test]
fn the_propagated_e95_covers_sampled_motion_errors() {
    // Draw motions from N(m, C) and measure where each draws a ground
    // point, seen back through the nominal camera, in the ground: the
    // published radius (R95 sqrt(largest eigenvalue)) covers at least 95 %.
    let r = reference();
    let t = truth_motion();
    let mut rng = SplitMix64::new(31);
    let c = matches(&r, &t, &grid(8, 6), 0.2, &mut rng);
    let f = fit(&r, &c, t, RASTER, 1.0).unwrap();
    let cam = compose(&r, &f.motion).unwrap();
    let place = |s: [f64; 2]| FieldPoint::new(s[0], s[1], 0.0);
    let x = ground_points(&r)[20];
    let e = registration_e95_m(&cam, &f.motion, &f.covariance_plain, &place, [x.x, x.y]);
    assert!(e.is_finite() && e > 0.0 && e < 0.05, "{e} m");
    // Cholesky of C.
    let cv = f.covariance_plain;
    let mut l = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..=i {
            let s: f64 = (0..j).map(|k| l[i][k] * l[j][k]).sum();
            l[i][j] = if i == j {
                (cv[i][i] - s).sqrt()
            } else {
                (cv[i][j] - s) / l[j][j]
            };
        }
    }
    let trials = 400;
    let mut inside = 0;
    for _ in 0..trials {
        let z: [f64; 4] = std::array::from_fn(|_| gauss(&mut rng));
        let p: [f64; 4] = std::array::from_fn(|i| {
            f.motion.params()[i] + (0..=i).map(|k| l[i][k] * z[k]).sum::<f64>()
        });
        let drawn = compose(&r, &ReferenceMotion::from_params(p)).unwrap();
        let q = drawn.project(x).unwrap();
        let ray = cam.pixel_ray(q).unwrap();
        let h = ray.at(-ray.origin.z / ray.direction.z);
        inside += usize::from((h.x - x.x).hypot(h.y - x.y) <= e);
    }
    // The left-perturbation Jacobian agrees with differences through
    // compose (the parameterisation the covariance is over).
    let through_compose = {
        let p = f.motion.params();
        let mut worst: f64 = 0.0;
        for k in 0..4 {
            let (mut a, mut b) = (p, p);
            a[k] += 1e-7;
            b[k] -= 1e-7;
            let qa = compose(&r, &ReferenceMotion::from_params(a))
                .unwrap()
                .project(x)
                .unwrap();
            let qb = compose(&r, &ReferenceMotion::from_params(b))
                .unwrap()
                .project(x)
                .unwrap();
            let mut c1 = [[0.0; 4]; 4];
            c1[k][k] = 1e-8;
            let e1 = registration_e95_m(&cam, &f.motion, &c1, &place, [x.x, x.y]);
            let mut g = [[0.0; 2]; 2];
            for s in 0..2 {
                let (mut u, mut v) = ([x.x, x.y], [x.x, x.y]);
                u[s] += 1e-3;
                v[s] -= 1e-3;
                let (pu, pv) = (
                    cam.project(place(u)).unwrap(),
                    cam.project(place(v)).unwrap(),
                );
                g[0][s] = (pu.u - pv.u) / 2e-3;
                g[1][s] = (pu.v - pv.v) / 2e-3;
            }
            let gi = invert(g).unwrap();
            let dq = [(qa.u - qb.u) / 2e-7 * 1e-4, (qa.v - qb.v) / 2e-7 * 1e-4];
            let ds = [
                gi[0][0] * dq[0] + gi[0][1] * dq[1],
                gi[1][0] * dq[0] + gi[1][1] * dq[1],
            ];
            worst = worst.max((e1 - R95 * ds[0].hypot(ds[1])).abs() / e1);
        }
        worst
    };
    assert!(through_compose < 1e-4, "{through_compose}");
    assert!(
        inside as f64 / f64::from(trials) >= 0.94,
        "{inside} of {trials}"
    );
    // Off the lens: infinite.
    let far = |_s: [f64; 2]| FieldPoint::new(130.0, 2000.0, 0.0);
    assert_eq!(
        registration_e95_m(&cam, &f.motion, &f.covariance_plain, &far, [0.0, 0.0]),
        f64::INFINITY
    );
}

#[test]
fn published_sample_and_graphic_e95_follow_the_rule() {
    assert!((sample_e95_m(0.01, 0.0) - 0.015).abs() < 1e-15);
    assert!((sample_e95_m(0.03, 0.04) - 0.075).abs() < 1e-15);
    assert_eq!(sample_e95_m(f64::INFINITY, 0.0), f64::INFINITY);
    assert_eq!(sample_e95_m(0.01, f64::NAN), f64::INFINITY);
    assert!((graphic_e95_m([(0.01, 0.0), (0.03, 0.04)]) - 0.075).abs() < 1e-15);
    assert_eq!(
        graphic_e95_m([(0.01, 0.0), (f64::INFINITY, 0.0)]),
        f64::INFINITY
    );
    assert_eq!(graphic_e95_m(std::iter::empty()), f64::INFINITY);
}

#[test]
fn the_reference_is_chosen_by_geometry_inside_its_range() {
    let a = reference();
    // A second framing 0.01 rad to the side at the same zoom, and a narrow
    // one (focal x 1.41) on a's aim.
    let b = compose(
        &a,
        &ReferenceMotion {
            down_rad: 0.01,
            ..ReferenceMotion::IDENTITY
        },
    )
    .unwrap();
    let c = compose(
        &a,
        &ReferenceMotion {
            ln_focal_ratio: 1.41f64.ln(),
            ..ReferenceMotion::IDENTITY
        },
    )
    .unwrap();
    let range = DEFAULT_FOCAL_RATIO_RANGE;
    let refs = [(&a, range), (&b, range), (&c, range)];
    // A frame near b.
    let f = compose(
        &a,
        &ReferenceMotion {
            down_rad: 0.009,
            ..ReferenceMotion::IDENTITY
        },
    )
    .unwrap();
    let (i, m) = choose_reference(&refs, &f).unwrap();
    assert_eq!(i, 1);
    assert!((m.down_rad + 0.001).abs() < 1e-9 && m.ln_focal_ratio.abs() < 1e-12);
    // On a's aim at focal x 1.3: a's range ends at 1.15, c's contains it.
    let f = compose(
        &a,
        &ReferenceMotion {
            ln_focal_ratio: 1.3f64.ln(),
            ..ReferenceMotion::IDENTITY
        },
    )
    .unwrap();
    assert_eq!(choose_reference(&refs, &f).unwrap().0, 2);
    // Between the ranges (x 1.18): a's ends at 1.15, c's starts at 1.2.
    let f = compose(
        &a,
        &ReferenceMotion {
            ln_focal_ratio: 1.18f64.ln(),
            ..ReferenceMotion::IDENTITY
        },
    )
    .unwrap();
    assert!(choose_reference(&refs, &f).is_none());
}

#[test]
fn the_consensus_at_a_forced_motion_refuses_a_wrong_one() {
    let r = reference();
    let t = truth_motion();
    let mut rng = SplitMix64::new(37);
    let c = matches(&r, &t, &grid(8, 6), 0.08, &mut rng);
    let k = counts(c.len());
    let ok = consensus(&r, &c, &t, RASTER, 1.0);
    assert_eq!(judge_consensus(&k, &ok), None);
    // 1 px of pan error: every residual near 1 px.
    let wrong = ReferenceMotion {
        down_rad: t.down_rad + 1.0 / 30_000.0,
        ..t
    };
    let bad = consensus(&r, &c, &wrong, RASTER, 1.0);
    assert_eq!(
        judge_consensus(&k, &bad),
        Some(RegistrationRefusal::Residual),
        "{bad:?}"
    );
}

#[test]
fn an_edge_patch_does_not_pull_the_fit_along_its_edge() {
    // A third of the patches lie on horizontal edges (information across,
    // y, only) and are off by 3 px along x; with their information shape
    // they do not move the fit, isotropic they would.
    let r = reference();
    let t = truth_motion();
    let mut rng = SplitMix64::new(41);
    let mut c = matches(&r, &t, &grid(8, 6), 0.05, &mut rng);
    for m in c.iter_mut().step_by(3) {
        m.frame_px.u += 3.0;
        m.info = [0.0, 0.0, 2.0];
    }
    let f = fit(&r, &c, t, RASTER, 1.0).unwrap();
    assert!(
        image_gap(&r, &f.motion, &t) < 0.1,
        "{}",
        image_gap(&r, &f.motion, &t)
    );
    assert!(f.rms_px < 0.2, "{}", f.rms_px);
    let s = info_shape([0.0, 0.0, 2.0]);
    assert!((s[0] + s[2] - 2.0).abs() < 1e-12 && s[0] > 0.0 && s[0] < 0.05);
    assert_eq!(info_shape([f64::NAN, 0.0, 1.0]), ISOTROPIC);
    let rot = info_shape([1.0, 0.99, 1.0]);
    assert!((rot[0] + rot[2] - 2.0).abs() < 1e-12);
}
