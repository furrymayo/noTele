//! Unit tests for the camera, lens and projection maths (SPEC §4.5 to §4.7).

use super::*;
use crate::geometry::{FieldVector, SurfacePoint};

const EPS: f64 = 1e-12;

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

fn close3(a: [f64; 3], b: [f64; 3], tol: f64) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| close(*x, *y, tol))
}

fn mount(centre: FieldPoint, attitude: MountAttitude, nodal: f64) -> CameraMount {
    CameraMount {
        camera: CameraId("test".into()),
        rotation_centre: centre,
        attitude,
        nodal_offset_m: nodal,
    }
}

fn camera(
    centre: FieldPoint,
    attitude: MountAttitude,
    nodal: f64,
    pan: f64,
    tilt: f64,
    focal: f64,
    k: RadialDistortion,
) -> CameraModel {
    CameraModel {
        mount: mount(centre, attitude, nodal),
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: k.conditioned_radius().min(2.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: pan,
                tilt_rad: tilt,
                focal_px: focal,
            },
            distortion: k,
        },
    }
}

fn level(pan: f64, tilt: f64) -> CameraModel {
    camera(
        FieldPoint::new(0.0, -50.0, 10.0),
        MountAttitude::default(),
        0.0,
        pan,
        tilt,
        2000.0,
        RadialDistortion::NONE,
    )
}

// --- SPEC §4.5: pose parameterisation -------------------------------------

#[test]
fn pan_zero_tilt_zero_looks_along_plus_y() {
    let [r, d, f] = head_axes(0.0, 0.0);
    assert!(close3(f, [0.0, 1.0, 0.0], EPS));
    assert!(close3(r, [1.0, 0.0, 0.0], EPS));
    // Camera +y is down, so it is field -z for a level camera.
    assert!(close3(d, [0.0, 0.0, -1.0], EPS));
}

#[test]
fn positive_pan_turns_toward_plus_x_and_positive_tilt_looks_down() {
    let f = Ptz {
        pan_rad: 0.3,
        tilt_rad: 0.0,
        focal_px: 1.0,
    }
    .forward_in_head();
    assert!(f[0] > 0.0 && f[1] > 0.0 && close(f[2], 0.0, EPS));
    let f = Ptz {
        pan_rad: 0.0,
        tilt_rad: 0.2,
        focal_px: 1.0,
    }
    .forward_in_head();
    assert!(f[2] < 0.0 && close(f[0], 0.0, EPS));
}

#[test]
fn camera_axes_are_right_handed_for_any_pan_and_tilt() {
    for i in 0..50 {
        let p = -3.0 + 0.13 * f64::from(i);
        let t = -1.2 + 0.05 * f64::from(i);
        let rot = Rotation::from_rows(head_axes(p, t)[0], head_axes(p, t)[1], head_axes(p, t)[2]);
        assert!(rot.orthonormality_error() < 1e-14, "pan {p} tilt {t}");
    }
}

#[test]
fn attitude_composes_roll_after_pitch() {
    // M = R_y(roll) * R_x(pitch): M * z = R_y(roll) (0, -sin p, cos p).
    let (roll, pitch) = (0.1_f64, 0.2_f64);
    let m = MountAttitude {
        roll_rad: roll,
        pitch_rad: pitch,
    }
    .matrix();
    let want = [
        roll.sin() * pitch.cos(),
        -pitch.sin(),
        roll.cos() * pitch.cos(),
    ];
    assert!(close3(m.apply([0.0, 0.0, 1.0]), want, EPS));
    assert!(m.orthonormality_error() < 1e-15);
    assert_eq!(MountAttitude::default().matrix(), Rotation::IDENTITY);
}

#[test]
fn rotation_is_rows_times_attitude_transpose() {
    let att = MountAttitude {
        roll_rad: 0.02,
        pitch_rad: -0.015,
    };
    let cam = camera(
        FieldPoint::new(3.0, -40.0, 12.0),
        att,
        0.2,
        0.4,
        0.25,
        3000.0,
        RadialDistortion::NONE,
    );
    let r = cam.rotation();
    assert!(r.orthonormality_error() < 1e-15);
    // The optical axis in the field frame is M * f_H.
    let f_field = att.matrix().apply(cam.pose.ptz.forward_in_head());
    assert!(close3(cam.optical_axis().to_array(), f_field, 1e-15));
    // A tilted mount rolls the image: field +z no longer maps to pure
    // camera -y.
    let up = r.apply([0.0, 0.0, 1.0]);
    assert!(up[0].abs() > 1e-4);
}

#[test]
fn nodal_offset_moves_the_centre_along_the_optical_axis() {
    let c = camera(
        FieldPoint::new(1.0, 2.0, 3.0),
        MountAttitude::default(),
        0.3,
        0.0,
        0.0,
        2000.0,
        RadialDistortion::NONE,
    )
    .centre();
    assert!(close3(c.to_array(), [1.0, 2.3, 3.0], EPS));
    let tilted = camera(
        FieldPoint::new(0.0, 0.0, 0.0),
        MountAttitude::default(),
        1.0,
        0.0,
        std::f64::consts::FRAC_PI_2,
        2000.0,
        RadialDistortion::NONE,
    )
    .centre();
    // Looking straight down: the centre is 1 m below the rotation centre.
    assert!(close3(tilted.to_array(), [0.0, 0.0, -1.0], EPS));
}

// --- SPEC §4.7 required properties (fixed cases; the random ones are in
// `conformance`) ---------------------------------------------------------

#[test]
fn hand_computed_projection() {
    // Camera at (0, -50, 10) looking at the origin.
    let tilt = 10.0_f64.atan2(50.0);
    let cam = level(0.0, tilt);
    let o = cam.project(FieldPoint::new(0.0, 0.0, 0.0)).unwrap();
    assert!(o.distance(cam.principal_point) < 1e-9);
    // (1, 0, 0): x_c = 1, y_c = 0, z_c = sqrt(50^2 + 10^2).
    let p = cam.project(FieldPoint::new(1.0, 0.0, 0.0)).unwrap();
    let want_u = 960.0 + 2000.0 / 2600.0_f64.sqrt();
    assert!(close(p.u, want_u, 1e-9), "{} vs {want_u}", p.u);
    assert!(close(p.v, 540.0, 1e-9));
}

#[test]
fn level_camera_at_pan_zero_sees_plus_x_right_and_plus_z_up() {
    let cam = level(0.0, 0.0);
    let p = FieldPoint::new(0.0, 0.0, 10.0);
    let a = cam.project(p).unwrap();
    let right = cam.project(FieldPoint::new(1.0, 0.0, 10.0)).unwrap();
    let up = cam.project(FieldPoint::new(0.0, 0.0, 11.0)).unwrap();
    assert!(right.u > a.u && close(right.v, a.v, 1e-12));
    assert!(up.v < a.v && close(up.u, a.u, 1e-12));
}

#[test]
fn optical_axis_projects_to_the_principal_point() {
    let cam = camera(
        FieldPoint::new(-20.0, -60.0, 25.0),
        MountAttitude {
            roll_rad: 0.01,
            pitch_rad: 0.02,
        },
        0.25,
        0.7,
        0.3,
        12_000.0,
        RadialDistortion { k1: -0.1, k2: 0.01 },
    );
    for lambda in [1.0, 10.0, 100.0, 1000.0] {
        let p = cam.centre().offset(cam.optical_axis(), lambda);
        let px = cam.project(p).unwrap();
        assert!(px.distance(cam.principal_point) < 1e-9, "{lambda}");
    }
}

#[test]
fn behind_the_camera_is_none() {
    let cam = level(0.0, 0.0);
    assert!(cam.project(FieldPoint::new(0.0, -60.0, 10.0)).is_none());
    // Exactly in the camera's plane: z = 0 is not in front.
    assert!(cam.project(FieldPoint::new(5.0, -50.0, 10.0)).is_none());
}

#[test]
fn beyond_the_valid_radius_is_none_never_extrapolated() {
    let k = RadialDistortion { k1: -0.2, k2: 0.0 };
    let mut cam = level(0.0, 0.0);
    cam.pose.distortion = k;
    cam.max_valid_radius = 0.5;
    // Normalised radius 0.4: valid. 0.6: invalid.
    let c = cam.centre();
    assert!(
        cam.project(FieldPoint::new(c.x + 4.0, c.y + 10.0, c.z))
            .is_some()
    );
    assert!(
        cam.project(FieldPoint::new(c.x + 6.0, c.y + 10.0, c.z))
            .is_none()
    );
    // A pixel whose undistorted radius would exceed the limit gives no ray.
    let far = ImagePoint::new(960.0 + 2000.0 * k.distorted_radius(0.55), 540.0);
    assert!(cam.pixel_ray(far).is_none());
}

#[test]
fn pixel_ray_passes_through_the_projected_point() {
    let cam = camera(
        FieldPoint::new(10.0, -45.0, 18.0),
        MountAttitude {
            roll_rad: -0.01,
            pitch_rad: 0.005,
        },
        0.3,
        -0.2,
        0.35,
        2500.0,
        RadialDistortion {
            k1: -0.08,
            k2: 0.004,
        },
    );
    for (x, y, z) in [(0.0, 0.0, 0.0), (5.0, 3.0, 0.2), (-8.0, -10.0, 1.5)] {
        let p = FieldPoint::new(x, y, z);
        let px = cam.project(p).unwrap();
        let ray = cam.pixel_ray(px).unwrap();
        assert!(close(ray.direction.norm(), 1.0, 1e-15));
        let v = p.minus(ray.origin);
        let t = v.dot(ray.direction);
        assert!(t > 0.0);
        assert!(ray.at(t).distance(p) < 1e-9, "{x} {y} {z}");
    }
}

#[test]
fn camera_to_field_inverts_field_to_camera() {
    let cam = camera(
        FieldPoint::new(10.0, -45.0, 18.0),
        MountAttitude {
            roll_rad: 0.02,
            pitch_rad: -0.01,
        },
        0.3,
        1.1,
        0.4,
        2500.0,
        RadialDistortion::NONE,
    );
    let p = FieldPoint::new(-3.0, 7.0, 0.5);
    assert!(cam.camera_to_field(cam.field_to_camera(p)).distance(p) < 1e-12);
}

#[test]
fn bad_focal_length_gives_no_ray() {
    let mut cam = level(0.0, 0.0);
    cam.pose.ptz.focal_px = 0.0;
    assert!(cam.undistort(ImagePoint::new(100.0, 100.0)).is_none());
    cam.pose.ptz.focal_px = f64::NAN;
    assert!(cam.pixel_ray(ImagePoint::new(100.0, 100.0)).is_none());
}

// --- SPEC §4.6: distortion and its inverse --------------------------------

#[test]
fn distortion_formula() {
    let k = RadialDistortion { k1: -0.1, k2: 0.02 };
    let n = NormalisedPoint::new(0.3, -0.4); // r = 0.5
    let s = 1.0 - 0.1 * 0.25 + 0.02 * 0.0625;
    let d = k.distort(n);
    assert!(close(d.x, 0.3 * s, 1e-15) && close(d.y, -0.4 * s, 1e-15));
    // Negative k1 is barrel: points move toward the centre.
    assert!(d.radius() < n.radius());
    assert!(close(k.distorted_radius(0.5), 0.5 * s, 1e-15));
}

#[test]
fn monotonic_and_conditioned_radius() {
    // k2 = 0: g'(r) = 1 + 3 k1 r^2.
    let k = RadialDistortion { k1: -0.1, k2: 0.0 };
    assert!(close(k.monotonic_radius(), (1.0 / 0.3_f64).sqrt(), 1e-12));
    assert!(close(k.conditioned_radius(), 3.0_f64.sqrt(), 1e-12));
    assert!(close(
        k.distorted_radius_slope(k.monotonic_radius()),
        0.0,
        1e-12
    ));
    assert!(close(
        k.distorted_radius_slope(k.conditioned_radius()),
        MIN_RADIAL_SLOPE,
        1e-12
    ));
    // Pincushion never turns over.
    let k = RadialDistortion { k1: 0.05, k2: 0.01 };
    assert_eq!(k.monotonic_radius(), f64::INFINITY);
    // k1 < 0 with k2 > 0 large enough: g' stays positive.
    let k = RadialDistortion { k1: -0.1, k2: 0.05 };
    assert_eq!(k.monotonic_radius(), f64::INFINITY);
    // Both negative: one positive root.
    let k = RadialDistortion {
        k1: -0.05,
        k2: -0.02,
    };
    let r = k.monotonic_radius();
    assert!(r.is_finite() && close(k.distorted_radius_slope(r), 0.0, 1e-12));
    // k1 = 0, k2 < 0.
    let k = RadialDistortion { k1: 0.0, k2: -0.2 };
    let r = k.conditioned_radius();
    assert!(close(k.distorted_radius_slope(r), MIN_RADIAL_SLOPE, 1e-12));
    // No distortion.
    assert_eq!(RadialDistortion::NONE.monotonic_radius(), f64::INFINITY);
    // Non-finite coefficients: nothing is valid.
    let k = RadialDistortion {
        k1: f64::NAN,
        k2: 0.0,
    };
    assert_eq!(k.monotonic_radius(), 0.0);
    assert!(k.undistort_radius(0.1, 1.0).is_none());
}

#[test]
fn undistort_round_trips_inside_the_valid_radius() {
    for k in [
        RadialDistortion::NONE,
        RadialDistortion { k1: -0.2, k2: 0.0 },
        RadialDistortion {
            k1: -0.25,
            k2: -0.05,
        },
        RadialDistortion { k1: 0.08, k2: 0.05 },
        RadialDistortion { k1: -0.1, k2: 0.05 },
    ] {
        let limit = k.conditioned_radius().min(3.0);
        for i in 0..=1000 {
            let r = limit * f64::from(i) / 1000.0;
            let back = k.undistort_radius(k.distorted_radius(r), limit).unwrap();
            assert!(
                (back - r).abs() <= UNDISTORT_TOLERANCE,
                "{k:?} r={r} back={back}"
            );
        }
    }
}

#[test]
fn undistort_rejects_bad_input_and_points_beyond_the_limit() {
    let k = RadialDistortion { k1: -0.2, k2: 0.0 };
    assert_eq!(k.undistort_radius(0.0, 1.0), Some(0.0));
    assert!(k.undistort_radius(-0.1, 1.0).is_none());
    assert!(k.undistort_radius(f64::NAN, 1.0).is_none());
    assert!(k.undistort_radius(f64::INFINITY, 1.0).is_none());
    assert!(k.undistort_radius(0.1, f64::NAN).is_none());
    // Beyond r_max = 0.5.
    assert!(k.undistort_radius(k.distorted_radius(0.6), 0.5).is_none());
    // Beyond the conditioned radius even if r_max is larger.
    let rc = k.conditioned_radius();
    assert!(
        k.undistort_radius(k.distorted_radius(rc * 1.01), 10.0)
            .is_none()
    );
    // The point form keeps direction.
    let d = k.distort(NormalisedPoint::new(0.3, -0.2));
    let n = k.undistort(d, 1.0).unwrap();
    assert!(close(n.x, 0.3, 1e-12) && close(n.y, -0.2, 1e-12));
    assert_eq!(
        k.undistort(NormalisedPoint::new(0.0, 0.0), 1.0),
        Some(NormalisedPoint::new(0.0, 0.0))
    );
}

#[test]
fn frame_valid_radius_follows_refined_distortion() {
    // A profile limit of 1.5 with a refined k1 that turns over earlier.
    let mut cam = level(0.0, 0.0);
    cam.max_valid_radius = 1.5;
    cam.pose.distortion = RadialDistortion { k1: -0.3, k2: 0.0 };
    assert!(close(cam.valid_radius(), 1.0, 1e-12)); // (0.9 / 0.9)^0.5
    cam.pose.distortion = RadialDistortion::NONE;
    assert_eq!(cam.valid_radius(), 1.5);
}

// --- SPEC §4.6: lens profile ----------------------------------------------

fn profile() -> LensProfile {
    LensProfile {
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(961.0, 539.0),
        samples: vec![
            LensSample {
                focal_px: 1000.0,
                distortion: RadialDistortion {
                    k1: -0.12,
                    k2: 0.01,
                },
            },
            LensSample {
                focal_px: 4000.0,
                distortion: RadialDistortion {
                    k1: -0.04,
                    k2: 0.002,
                },
            },
            LensSample {
                focal_px: 20_000.0,
                distortion: RadialDistortion { k1: 0.01, k2: 0.0 },
            },
        ],
        focal_range_px: (900.0, 25_000.0),
        max_valid_radius: 2.0,
    }
}

#[test]
fn profile_interpolates_in_ln_focal() {
    let p = profile();
    // Exact at samples.
    for s in &p.samples {
        assert_eq!(p.distortion_at(s.focal_px), Some(s.distortion));
    }
    // The geometric mean of two samples is half way in ln(focal).
    let mid = p.distortion_at((1000.0_f64 * 4000.0).sqrt()).unwrap();
    assert!(close(mid.k1, -0.08, 1e-12) && close(mid.k2, 0.006, 1e-12));
    // A quarter of the way in ln(focal) between 4000 and 20000.
    let f = (4000.0_f64.ln() + 0.25 * (20_000.0_f64.ln() - 4000.0_f64.ln())).exp();
    let q = p.distortion_at(f).unwrap();
    assert!(close(q.k1, -0.04 + 0.25 * 0.05, 1e-12));
    // Not linear in focal itself: 2500 px is not the k1 midpoint.
    let lin = p.distortion_at(2500.0).unwrap();
    assert!(!close(lin.k1, -0.08, 1e-3));
}

#[test]
fn profile_clamps_to_end_samples_and_refuses_outside_its_range() {
    let p = profile();
    assert_eq!(p.distortion_at(900.0), Some(p.samples[0].distortion));
    assert_eq!(p.distortion_at(25_000.0), Some(p.samples[2].distortion));
    assert!(p.distortion_at(899.9).is_none());
    assert!(p.distortion_at(25_000.1).is_none());
    assert!(p.distortion_at(f64::NAN).is_none());
    assert!(p.distortion_at(-1.0).is_none());
    let mut unsorted = p.clone();
    unsorted.samples.swap(0, 1);
    assert!(unsorted.distortion_at(2000.0).is_none());
    let mut empty = p;
    empty.samples.clear();
    assert!(empty.distortion_at(2000.0).is_none());
}

#[test]
fn profile_check() {
    let p = profile();
    assert_eq!(p.check(), Ok(()));
    let mut q = p.clone();
    q.samples.clear();
    assert_eq!(q.check(), Err(LensProfileError::NoSamples));
    let mut q = p.clone();
    q.samples[1].focal_px = 1000.0;
    assert_eq!(q.check(), Err(LensProfileError::BadSampleFocal(1)));
    let mut q = p.clone();
    q.samples[2].distortion.k2 = f64::INFINITY;
    assert_eq!(q.check(), Err(LensProfileError::BadSampleDistortion(2)));
    let mut q = p.clone();
    q.focal_range_px = (3000.0, 2000.0);
    assert_eq!(q.check(), Err(LensProfileError::BadFocalRange));
    let mut q = p.clone();
    q.max_valid_radius = 0.0;
    assert_eq!(q.check(), Err(LensProfileError::BadValidRadius));
    let mut q = p.clone();
    q.samples[0].distortion = RadialDistortion { k1: -0.3, k2: 0.0 };
    assert_eq!(
        q.check(),
        Err(LensProfileError::ValidRadiusBeyondConditioned(0))
    );
    let mut q = p.clone();
    q.principal_point = ImagePoint::new(-1.0, 540.0);
    assert_eq!(q.check(), Err(LensProfileError::BadPrincipalPoint));
    let mut q = p.clone();
    // At 900 px the corner radius is about 1.2; a 1.0 limit cannot reach it.
    q.max_valid_radius = 1.0;
    assert_eq!(
        q.check(),
        Err(LensProfileError::CornerOutsideValidRadius(0))
    );
    assert!(!LensProfileError::NoSamples.to_string().is_empty());
}

#[test]
fn camera_from_profile_uses_the_profile_distortion() {
    let p = profile();
    let ptz = Ptz {
        pan_rad: 0.1,
        tilt_rad: 0.2,
        focal_px: 2000.0,
    };
    let m = mount(
        FieldPoint::new(0.0, -50.0, 10.0),
        MountAttitude::default(),
        0.1,
    );
    let cam = CameraModel::from_profile(m.clone(), &p, ptz).unwrap();
    assert_eq!(cam.pose.distortion, p.distortion_at(2000.0).unwrap());
    assert_eq!(cam.principal_point, p.principal_point);
    assert_eq!(cam.max_valid_radius, p.max_valid_radius);
    let off = Ptz {
        focal_px: 50_000.0,
        ..ptz
    };
    assert!(CameraModel::from_profile(m, &p, off).is_none());
}

#[test]
fn surface_point_type_round_trip() {
    // FieldPoint <-> SurfacePoint helpers used by the projection callers.
    let p = FieldPoint::new(1.0, 2.0, 3.0);
    assert_eq!(p.surface_point(), SurfacePoint::new(1.0, 2.0));
    assert_eq!(p.offset(FieldVector::new(1.0, 0.0, 0.0), 2.0).x, 3.0);
}

/// The review's camera for R4-S1 (MB-01 round 5): k1 = 3, k2 = -1 at its
/// conditioned radius, focal 60 px, a 192 x 108 raster with a principal
/// point just off the half pixel, looking at a wall from (20, -6, 10).
fn r4_convergence_camera() -> CameraModel {
    let k = RadialDistortion { k1: 3.0, k2: -1.0 };
    let mut cam = crate::conformance::aimed_camera(
        FieldPoint::new(20.0, -6.0, 10.0),
        FieldPoint::new(20.0, 0.0, 10.0),
        60.0,
        k,
    );
    cam.raster = ImageSize {
        width: 192,
        height: 108,
    };
    cam.principal_point = ImagePoint::new(96.1250001, 54.4999999);
    cam.max_valid_radius = k.conditioned_radius().min(20.0);
    cam
}

/// Review R4-S1 (MB-01 round 5): an inverse whose last update converged
/// returns its root. At pixel (28.5, 17.5) of the review's camera the
/// twentieth update lands within the tolerance of the root
/// (r = 0.6310183933...), which the round-4 inverse only checked on a
/// next pass it never made, returning no ray.
#[test]
fn an_inverse_converged_on_its_last_update_returns_its_root() {
    let cam = r4_convergence_camera();
    let px = ImagePoint::new(28.5, 17.5);
    let n = cam
        .undistort(px)
        .expect("a root converged on the last update");
    let f = cam.pose.ptz.focal_px;
    let d = NormalisedPoint::new(
        (px.u - cam.principal_point.u) / f,
        (px.v - cam.principal_point.v) / f,
    );
    let r = n.radius();
    assert!((r - 0.631_018_393_3).abs() < 1e-9, "{r}");
    assert!((cam.pose.distortion.distorted_radius(r) - d.radius()).abs() < 1e-12);
    assert!(cam.pixel_ray(px).is_some());
}

/// The round-4 inverse, verbatim, as the reference for the property below.
fn round4_undistort_radius(k: &RadialDistortion, rd: f64, r_max: f64) -> Option<f64> {
    if !rd.is_finite()
        || rd < 0.0
        || r_max.is_nan()
        || r_max < 0.0
        || !k.k1.is_finite()
        || !k.k2.is_finite()
    {
        return None;
    }
    if rd == 0.0 {
        return Some(0.0);
    }
    let limit = r_max.min(k.conditioned_radius());
    let mut lo = 0.0_f64;
    let mut hi = if limit.is_finite() {
        if k.distorted_radius(limit) < rd * (1.0 - 8.0 * f64::EPSILON) {
            return None;
        }
        limit
    } else {
        let mut h = rd.max(1.0);
        let mut n = 0;
        while k.distorted_radius(h) < rd {
            h *= 2.0;
            n += 1;
            if n > 64 || !h.is_finite() {
                return None;
            }
        }
        h
    };
    let mut r = rd.clamp(lo, hi);
    let mut tried_hi = false;
    for _ in 0..UNDISTORT_MAX_ITERATIONS {
        let f = k.distorted_radius(r) - rd;
        if f < 0.0 {
            lo = r;
        } else {
            hi = r;
        }
        if f == 0.0 {
            return Some(r);
        }
        let slope = k.distorted_radius_slope(r);
        let newton = r - f / slope;
        let newton_ok = slope > 0.0 && newton.is_finite();
        if newton_ok && (newton - r).abs() <= UNDISTORT_TOLERANCE {
            return Some(newton.clamp(lo, hi));
        }
        let next = if newton_ok && newton > lo && newton < hi {
            newton
        } else if newton_ok && newton >= hi && !tried_hi {
            tried_hi = true;
            hi
        } else {
            0.5 * (lo + hi)
        };
        if !next.is_finite() {
            return None;
        }
        if (next - r).abs() <= UNDISTORT_TOLERANCE {
            return Some(next);
        }
        r = next;
    }
    None
}

/// Review R4-S1 (MB-01 round 5): the last-update check changes nothing the
/// round-4 inverse answered. Over a grid of profiles (k1, k2, valid radius)
/// and distorted radii up to past the valid one, every root it returned is
/// returned again bit for bit; only cases it answered `None` may now give
/// a root, and each such root agrees with an independent bisection root
/// within 1e-11 (relative above 1); the review's pixel is one of them. Nothing loosened: the tolerance and the iteration
/// count are unchanged.
#[test]
fn the_last_update_check_changes_no_earlier_root() {
    let cam = r4_convergence_camera();
    let review_rd = {
        let f = cam.pose.ptz.focal_px;
        ((28.5 - cam.principal_point.u) / f).hypot((17.5 - cam.principal_point.v) / f)
    };
    let (mut same, mut gained, mut still_none, mut review_gained) = (0, 0, 0, false);
    let mut cases: Vec<(RadialDistortion, f64, f64)> =
        vec![(cam.pose.distortion, review_rd, cam.max_valid_radius)];
    for k1 in [-3.0, -1.0, -0.3, -0.1, 0.0, 0.1, 0.3, 1.0, 3.0] {
        for k2 in [-1.0, -0.1, 0.0, 0.05, 0.2, 1.0, 10.0] {
            let k = RadialDistortion { k1, k2 };
            for r_max in [0.5, 3.0, 20.0, k.conditioned_radius()] {
                let limit = r_max.min(k.conditioned_radius()).min(50.0);
                let top = 1.2 * k.distorted_radius(limit);
                for i in 0..=400 {
                    cases.push((k, top * f64::from(i) / 400.0, r_max));
                }
            }
        }
    }
    for (k, rd, r_max) in cases {
        let old = round4_undistort_radius(&k, rd, r_max);
        let new = k.undistort_radius(rd, r_max);
        match (old, new) {
            (Some(a), Some(b)) => {
                assert_eq!(a.to_bits(), b.to_bits(), "k {k:?} rd {rd} r_max {r_max}");
                same += 1;
            }
            (Some(a), None) => panic!("lost the root {a} at k {k:?} rd {rd} r_max {r_max}"),
            (None, Some(b)) => {
                // An independent reference: 200 bisections of g(r) = rd on
                // [0, b + 1] (g increases there; b is inside the bracket).
                let (mut lo, mut hi) = (0.0, b + 1.0);
                for _ in 0..200 {
                    let m = 0.5 * (lo + hi);
                    if k.distorted_radius(m) < rd {
                        lo = m;
                    } else {
                        hi = m;
                    }
                }
                let reference = 0.5 * (lo + hi);
                assert!(
                    (b - reference).abs() <= 1e-11 * reference.max(1.0),
                    "k {k:?} rd {rd}: new root {b}, reference {reference}"
                );
                gained += 1;
                review_gained |= rd == review_rd;
            }
            (None, None) => still_none += 1,
        }
    }
    eprintln!(
        "inverse property: {same} roots unchanged bit for bit, {gained} new roots, \
         {still_none} still none"
    );
    assert!(review_gained, "the review's pixel still has no root");
    assert!(same > 50_000);
}
