//! The hold mean's arithmetic on synthetic frames whose displacements are
//! known (D-083 round 2).

use super::*;
use notele_core::CameraId;
use notele_core::camera::{CameraMount, CameraPose, MountAttitude, Ptz, RadialDistortion};
use notele_core::confidence::R95;
use notele_core::conformance::SplitMix64;
use notele_core::geometry::{FieldPoint, ImageSize};

/// A smooth texture (wavelengths of 12 to 30 px), 10-bit codes.
fn texture(u: f64, v: f64) -> f64 {
    500.0
        + 120.0 * (0.31 * u + 0.17 * v).sin()
        + 90.0 * (0.23 * v - 0.11 * u + 1.0).sin()
        + 60.0 * (0.53 * u + 0.41 * v + 2.0).sin()
}

const W: u32 = 192;
const H: u32 = 108;
/// 1080p px per raster px of the test raster.
const K: f64 = 1920.0 / 192.0;

/// A frame of the texture seen displaced by `g + l` raster px.
fn frame(g: (f64, f64), l: (f64, f64)) -> Vec<u16> {
    let mut out = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            let (u, v) = (f64::from(x) + 0.5, f64::from(y) + 0.5);
            out.push(
                texture(u - g.0 - l.0, v - g.1 - l.1)
                    .round()
                    .clamp(0.0, 1023.0) as u16,
            );
        }
    }
    out
}

/// The registration of a frame displaced globally by `g` raster px.
fn shift(g: (f64, f64)) -> Similarity {
    Similarity {
        a: 1.0,
        b: 0.0,
        tx: g.0 * K,
        ty: g.1 * K,
    }
}

fn gauss(rng: &mut SplitMix64) -> f64 {
    let (u1, u2) = (rng.unit().max(1e-300), rng.unit());
    (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
}

#[test]
fn the_stored_patch_is_the_registered_mean_over_the_hold() {
    let mut rng = SplitMix64::new(21);
    let fp = Footprint::centred(96.0, 54.0, 32);
    // Frame 0 is the reference frame (its registration the identity); the
    // others carry known sub-pixel global shifts and their own local
    // displacement of the patch (shimmer).
    let mut frames = Vec::new();
    for f in 0..30 {
        let g = if f == 0 {
            (0.0, 0.0)
        } else {
            (rng.range(-3.0, 3.0), rng.range(-3.0, 3.0))
        };
        let l = (rng.range(-0.8, 0.8), rng.range(-0.8, 0.8));
        frames.push((frame(g, l), shift(g)));
    }
    // As `calibrate venue` does it: every frame resampled through its
    // registration, then the stored patches.
    let samples = vec![
        frames
            .iter()
            .map(|(luma, sim)| resample(luma, W, H, sim, fp).map(|r| r.0))
            .collect::<Vec<_>>(),
    ];
    let stored = stored_patches(&samples, HOLD_MEAN_MIN_FRAMES)
        .unwrap()
        .remove(0);
    // The expected array, pixel by pixel: the mean over the hold of each
    // frame sampled where its registration puts the patch's pixel.
    let mut expected = Vec::new();
    for j in 0..32 {
        for i in 0..32 {
            let (u, v) = (fp.x0 + f64::from(i) + 0.5, fp.y0 + f64::from(j) + 0.5);
            let mut s = 0.0;
            for (luma, sim) in &frames {
                let (fu, fv) = (u + sim.tx / K, v + sim.ty / K);
                s += bilinear(luma, W, H, fu, fv).unwrap();
            }
            expected.push((s / frames.len() as f64).round() as u16);
        }
    }
    assert_eq!(stored, expected);
    // The reference frame's own patch (round 1's) is not the mean.
    let single: Vec<u16> = resample(&frames[0].0, W, H, &frames[0].1, fp)
        .unwrap()
        .0
        .iter()
        .map(|v| v.round() as u16)
        .collect();
    let differ = single.iter().zip(&stored).filter(|(a, b)| a != b).count();
    assert!(differ > 500, "only {differ} of 1024 samples differ");
}

#[test]
fn a_footprint_leaving_the_raster_reads_its_edge_to_4_px_and_is_skipped_beyond() {
    let f = frame((0.0, 0.0), (0.0, 0.0));
    let fp = Footprint::centred(16.0, 16.0, 32);
    let (inside, n) = resample(&f, W, H, &shift((0.0, 0.0)), fp).unwrap();
    assert_eq!(n, 0);
    // Shifted 1 px left, the border column reads the edge pixel.
    let (edge, n) = resample(&f, W, H, &shift((-1.0, 0.0)), fp).unwrap();
    assert_eq!(n, 32);
    assert_eq!(edge[0], f64::from(f[0]));
    // 5 px beyond the raster: not averaged.
    let outside = resample(&f, W, H, &shift((-5.0, 0.0)), fp);
    assert!(outside.is_none());
    let samples = vec![vec![Some(inside.clone()), None, Some(edge)]];
    assert_eq!(stored_patches(&samples, 2).unwrap().len(), 1);
    assert_eq!(stored_patches(&samples, 3), Err((0, 2)));
}

/// Per-patch, per-axis displacement series of `n` frames (`kind` 0: the
/// suite's narrow-band shimmer, 2.75 Hz at 59.94 fps, 0.75 px, a random
/// phase per patch and axis; 1: AR(1) with `rho`, unit innovations).
fn series(rng: &mut SplitMix64, kind: u32, rho: f64, n: usize) -> Vec<f64> {
    match kind {
        0 => {
            let w = 2.0 * std::f64::consts::PI * 2.75 / 59.94;
            let ph = rng.range(0.0, 2.0 * std::f64::consts::PI);
            (0..n).map(|t| 0.75 * (w * t as f64 + ph).sin()).collect()
        }
        _ => {
            let mut v = gauss(rng) / (1.0 - rho * rho).sqrt();
            (0..n)
                .map(|t| {
                    if t > 0 {
                        v = rho * v + gauss(rng);
                    }
                    v
                })
                .collect()
        }
    }
}

/// The share of patches whose true mean error (2D) is within `R95 x` the
/// pooled sigma estimated from their deviations from the mean, over
/// `draws` holds of `p` patches and `n` frames.
fn coverage(kind: u32, rho: f64, n: usize, seed: u64) -> f64 {
    let mut rng = SplitMix64::new(seed);
    let (p, draws) = (32, 120);
    let (mut covered, mut total) = (0u32, 0u32);
    for _ in 0..draws {
        let mut dev = Vec::new();
        let mut errs = Vec::new();
        for _ in 0..p {
            let x = series(&mut rng, kind, rho, n);
            let y = series(&mut rng, kind, rho, n);
            let (mx, my) = (
                x.iter().sum::<f64>() / n as f64,
                y.iter().sum::<f64>() / n as f64,
            );
            // What the calibration measures: each frame against the mean.
            dev.push(
                x.iter()
                    .zip(&y)
                    .map(|(a, b)| (a - mx, b - my))
                    .collect::<Vec<_>>(),
            );
            errs.push(mx.hypot(my));
        }
        let sigma = patch_sigma_px(&dev, &vec![None; p], 1.0).unwrap();
        for e in errs {
            covered += u32::from(e <= R95 * sigma);
            total += 1;
        }
    }
    f64::from(covered) / f64::from(total)
}

#[test]
fn the_pooled_sigma_covers_the_error_of_the_mean_on_shimmer_and_an_ar1_series() {
    // 1 s holds at 59.94 fps, and the stand-in's 41-frame holds.
    for n in [60, 41] {
        let c = coverage(0, 0.0, n, 5);
        assert!(c >= 0.95, "narrow-band shimmer, {n} frames: {c}");
        let c = coverage(1, 0.3, n, 6);
        assert!(c >= 0.95, "AR(1) rho 0.3, {n} frames: {c}");
    }
}

#[test]
fn the_variance_of_a_white_series_mean_is_its_plain_variance_over_n() {
    let mut rng = SplitMix64::new(3);
    let x: Vec<f64> = (0..600).map(|_| gauss(&mut rng)).collect();
    // At least the plain variance over N (unit here), and the largest of
    // three estimators is conservative, not wild.
    let v = variance_of_mean(&x).unwrap() * 600.0;
    let plain = {
        let m = x.iter().sum::<f64>() / 600.0;
        x.iter().map(|a| (a - m).powi(2)).sum::<f64>() / 599.0
    };
    assert!(v >= plain && v < 2.5, "{v} {plain}");
    assert_eq!(variance_of_mean(&[1.0]), None);
    assert_eq!(variance_of_mean(&[1.0, f64::NAN]), None);
}

#[test]
fn a_residual_far_above_the_holds_median_is_dropped() {
    let r = [0.40, 0.42, 0.38, 0.41, 0.39, 0.43, 1.2, f64::NAN];
    assert_eq!(
        keep_by_residual(&r),
        vec![true, true, true, true, true, true, false, false]
    );
    assert!(keep_by_residual(&[]).is_empty());
}

fn patch_of(f: &dyn Fn(f64, f64) -> f64, d: (f64, f64), gain: f64, off: f64) -> Vec<f64> {
    (0..32 * 32)
        .map(|k| {
            let (i, j) = ((k % 32) as f64, (k / 32) as f64);
            gain * f(i - d.0, j - d.1) + off
        })
        .collect()
}

#[test]
fn a_patch_displacement_is_measured_to_a_fiftieth_of_a_pixel_and_an_edge_across_only() {
    let t = patch_of(&texture, (0.0, 0.0), 1.0, 0.0);
    let f = patch_of(&texture, (0.3, -0.45), 1.1, 5.0);
    let d = displacement(&t, &f, 32).unwrap();
    assert!(
        (d.0 - 0.3).abs() < 0.02 && (d.1 + 0.45).abs() < 0.02,
        "{d:?}"
    );
    assert!(template_shape(&t, 32).unwrap().1.is_none());
    // A straight edge (texture along x only): only the across component.
    let edge = |u: f64, _v: f64| 500.0 + 200.0 * (0.4 * u).sin();
    let t = patch_of(&edge, (0.0, 0.0), 1.0, 0.0);
    let (_, across) = template_shape(&t, 32).unwrap();
    let a = across.unwrap();
    assert!(a.0.abs() > 0.999, "{a:?}");
    let f = patch_of(&edge, (0.4, 0.7), 1.0, 0.0);
    let d = displacement(&t, &f, 32).unwrap();
    assert!((d.0 - 0.4).abs() < 0.02 && d.1.abs() < 1e-9, "{d:?}");
    // A flat patch has no texture to measure.
    assert_eq!(displacement(&vec![512.0; 1024], &f, 32), None);
}

fn camera() -> CameraModel {
    CameraModel {
        mount: CameraMount {
            camera: CameraId("cf".into()),
            rotation_centre: FieldPoint::new(130.7, 3.0, 7.6),
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: 0.9,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: -1.5894,
                tilt_rad: 0.057,
                focal_px: 28_600.0,
            },
            distortion: RadialDistortion::NONE,
        },
    }
}

#[test]
fn a_registration_is_expressed_in_reference_motion_parameters() {
    let cam = camera();
    let m = ReferenceMotion {
        right_rad: 4e-5,
        down_rad: -7e-5,
        axis_rad: 2e-4,
        ln_focal_ratio: 0.003,
    };
    // The similarity a registration would report for that motion (pixel
    // centres at whole coordinates).
    let (mut src, mut dst) = (Vec::new(), Vec::new());
    for j in 0..7 {
        for i in 0..11 {
            let q = ImagePoint::new(100.0 + 172.0 * f64::from(i), 60.0 + 160.0 * f64::from(j));
            let p = reg::warp(&cam, &m, q).unwrap();
            src.push((q.u - 0.5, q.v - 0.5));
            dst.push((p.u - 0.5, p.v - 0.5));
        }
    }
    let sim = Similarity::fit_plain(&src, &dst).unwrap();
    let got = motion_of(&cam, &sim).unwrap();
    for (a, b) in got.params().iter().zip(m.params()) {
        assert!((a - b).abs() <= 1e-3 * b.abs() + 1e-9, "{:?} {:?}", got, m);
    }
    assert!(
        motion_of(&cam, &Similarity::IDENTITY)
            .unwrap()
            .params()
            .iter()
            .all(|v| v.abs() < 1e-12)
    );
}

#[test]
fn the_sample_covariance_of_the_holds_motions() {
    let p = [
        [1.0, 0.0, 0.0, 2.0],
        [3.0, 0.0, 0.0, 2.0],
        [2.0, 0.0, 0.0, 2.0],
    ];
    let c = sample_covariance(&p).unwrap();
    assert!((c[0][0] - 1.0).abs() < 1e-12 && c[3][3] == 0.0 && c[0][3] == 0.0);
    assert_eq!(sample_covariance(&p[..1]), None);
}
