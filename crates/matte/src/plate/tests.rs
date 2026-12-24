use super::*;
#[path = "diagnostic_tests.rs"]
mod diagnostic_tests;
#[path = "edge_tests.rs"]
mod edge_tests;
#[path = "ring_tests.rs"]
mod ring_tests;
#[path = "robust_tests.rs"]
mod robust_tests;
#[path = "station_tests.rs"]
mod station_tests;
use crate::frame::PlanarFrame;
use notele_core::camera::{CameraMount, CameraPose, MountAttitude, Ptz, RadialDistortion};
use notele_core::conformance::SplitMix64;
use notele_core::geometry::{FieldPoint, ImageSize};

fn camera() -> CameraModel {
    CameraModel {
        mount: CameraMount {
            camera: notele_core::CameraId("test".into()),
            rotation_centre: FieldPoint::new(0.0, 0.0, 3.0),
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize {
            width: 320,
            height: 180,
        },
        principal_point: ImagePoint::new(160.0, 90.0),
        max_valid_radius: 3.0,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: 0.0,
                tilt_rad: std::f64::consts::FRAC_PI_2,
                focal_px: 240.0,
            },
            distortion: RadialDistortion::NONE,
        },
    }
}
fn region() -> PlateRegion {
    PlateRegion::around(7, [-0.4, 0.4, -0.3, 0.3]).unwrap()
}
fn source() -> PlateSource {
    PlateSource {
        clip_sha256: "a".repeat(64),
        frames: vec![0, 1, 2],
        view: "truth".into(),
        captured_by: "test".into(),
    }
}
fn truth(x: f64, y: f64) -> [f64; 3] {
    [
        450.0 + 40.0 * x + 12.0 * (3.0 * y).sin(),
        480.0 + 20.0 * x + 10.0 * y,
        510.0 - 15.0 * x + 10.0 * y,
    ]
}
fn picture(cam: &CameraModel, seed: u64) -> [Vec<u16>; 3] {
    let mut out = [Vec::new(), Vec::new(), Vec::new()];
    let mut rng = SplitMix64::new(seed);
    for row in 0..cam.raster.height {
        for col in 0..cam.raster.width {
            let ray = cam
                .pixel_ray(ImagePoint::new(f64::from(col) + 0.5, f64::from(row) + 0.5))
                .unwrap();
            let p = SurfaceModel::Flat.intersect(&ray).unwrap();
            let c = truth(p.x, p.y);
            out[0].push((c[0] + rng.range(-1.0, 1.0)).round() as u16);
            if col % 2 == 0 {
                out[1].push((c[1] + rng.range(-1.0, 1.0)).round() as u16);
                out[2].push((c[2] + rng.range(-1.0, 1.0)).round() as u16);
            }
        }
    }
    out
}
fn fv<'a>(p: &'a [Vec<u16>; 3], cam: &CameraModel) -> FrameView<'a> {
    FrameView::Planar16(PlanarFrame {
        width: cam.raster.width,
        height: cam.raster.height,
        y: &p[0],
        cb: &p[1],
        cr: &p[2],
    })
}
fn captured() -> Plate {
    let c = camera();
    let mut cap = PlateCapture::new(region(), &SurfaceModel::Flat).unwrap();
    for s in 1..=3 {
        cap.add_frame(&fv(&picture(&c, s), &c), &c).unwrap();
    }
    cap.finish(1, source()).unwrap()
}

#[test]
fn capture_recovers_textured_floor_with_independent_noise() {
    let p = captured();
    let mut sum = [0.0; 3];
    let mut n = 0;
    for j in 0..p.height {
        for i in 0..p.width {
            let xy = p.region.centre(i, j);
            if inside(p.region.graphic, xy) {
                let k = (j * p.width + i) as usize;
                assert_eq!(p.valid[k], 1);
                let t = truth(xy[0], xy[1]);
                for (ch, plane) in [&p.y, &p.cb, &p.cr].iter().enumerate() {
                    sum[ch] += (f64::from(plane[k]) - t[ch]).abs();
                }
                n += 1;
            }
        }
    }
    let mae = sum.map(|s| s / n as f64);
    eprintln!("plate capture MAE codes: {mae:?}; texels={n}");
    // Smooth texture, one-code independent noise and integer sampling: < 0.5 code/channel.
    assert!(mae.iter().all(|e| *e < 0.5), "{mae:?}");
}

#[test]
fn region_and_difference_parameters_reject_bad_inputs() {
    for r in [
        [0.0, 0.0, 0.0, 1.0],
        [f64::NAN, 1.0, 0.0, 1.0],
        [0.0, 1.0, 2.0, 1.0],
    ] {
        assert!(PlateRegion::around(1, r).is_err());
    }
    assert_eq!(region().region, [-0.9, 0.9, -0.8, 0.8]);
    assert!(DifferenceParams::default().check().is_ok());
    for p in [
        DifferenceParams {
            d_lo: 64.0,
            ..DifferenceParams::default()
        },
        DifferenceParams {
            w_c: f32::NAN,
            ..DifferenceParams::default()
        },
        DifferenceParams {
            w_c: 0.0,
            ..DifferenceParams::default()
        },
        DifferenceParams {
            d_hi: 4097.0,
            ..DifferenceParams::default()
        },
    ] {
        assert!(p.check().is_err());
    }
}

#[test]
fn capture_visibility_is_relative_to_sampleable_frames_and_checks_raster() {
    let c = camera();
    let pic = picture(&c, 3);
    let mut missing = c.clone();
    missing.mount.rotation_centre.x = 100.0;
    let make = |seen, total| {
        let mut cap = PlateCapture::new(region(), &SurfaceModel::Flat).unwrap();
        for i in 0..total {
            cap.add_frame(&fv(&pic, &c), if i < seen { &c } else { &missing })
                .unwrap();
        }
        cap.finish(
            1,
            PlateSource {
                frames: (0..total).collect(),
                ..source()
            },
        )
    };
    assert!(make(1, 2).is_ok());
    let brief = make(1, 3).unwrap();
    assert_eq!(brief.valid, make(3, 3).unwrap().valid);
    assert!(make(0, 3).unwrap().valid.iter().all(|v| *v == 0));
    assert!(make(2, 3).is_ok());
    let mut cap = PlateCapture::new(region(), &SurfaceModel::Flat).unwrap();
    assert!(
        cap.add_frame(
            &fv(&pic, &c),
            &CameraModel {
                raster: ImageSize {
                    width: 318,
                    height: 180
                },
                ..c
            }
        )
        .is_err()
    );
    assert!(cap.finish(1, source()).is_err());
}

#[test]
fn capture_bilinear_pixel_centres_and_valid_only_gaussian() {
    let c = camera();
    let pic = picture(&c, 2);
    let f = fv(&pic, &c);
    let a = sample_frame(&f, ImagePoint::new(10.75, 8.25)).unwrap();
    let mut expected = [0.0; 3];
    for (x, y, w) in [
        (10, 7, 0.1875),
        (11, 7, 0.0625),
        (10, 8, 0.5625),
        (11, 8, 0.1875),
    ] {
        for (k, v) in f.colour(x, y).iter().enumerate() {
            expected[k] += w * v;
        }
    }
    assert_eq!(a, expected);
    assert!(sample_frame(&f, ImagePoint::new(0.49, 10.0)).is_none());
    let mut planes = [vec![100.0; 25], vec![200.0; 25], vec![300.0; 25]];
    let mut valid = vec![1; 25];
    valid[12] = 0;
    for plane in &mut planes {
        plane[12] = 999.0;
    }
    low_pass(&mut planes, &valid, 5, 5);
    assert_eq!(valid[12], 0);
    for (ch, plane) in planes.iter().enumerate() {
        for (i, v) in plane.iter().enumerate() {
            if valid[i] == 1 {
                assert!((*v - 100.0 * (ch + 1) as f32).abs() < 1e-4);
            }
        }
    }
}

#[test]
fn patches_are_ordered_deterministic_and_invalid_candidates_drop() {
    let mut p = captured();
    // D-063 (c): the fixture camera sees ring 1 only, so 8 patches; ring 1
    // starts at the region corner (graphic - 0.45 m).
    assert_eq!(p.patches.len(), PATCHES_PER_RING);
    assert!((p.patches[0].centre[0] + 0.85).abs() < 1e-12);
    assert!((p.patches[0].centre[1] + 0.75).abs() < 1e-12);
    assert!(p.patches[1].centre[0] > p.patches[0].centre[0]);
    assert_eq!(p.patches, captured().patches);
    let first = p.patches[0];
    for j in 0..p.height {
        for i in 0..p.width {
            if first.contains(p.region.centre(i, j)) {
                p.valid[(j * p.width + i) as usize] = 0;
            }
        }
    }
    let kept = choose_patches(&p);
    assert!(!kept.contains(&first));
    // D-060 (c): an invalid station is replaced by its nearest valid flat
    // station on the 64-station ring, so the count need not drop; no kept
    // square may touch an invalid texel.
    for k in &kept {
        assert!(patch_valid_for_test(&p, k), "{k:?}");
    }
}

fn patch_valid_for_test(p: &Plate, s: &SensorPatch) -> bool {
    let half = s.size_m / 2.0;
    (0..p.height).all(|j| {
        (0..p.width).all(|i| {
            let c = p.region.centre(i, j);
            let overlaps = (c[0] - s.centre[0]).abs() < half + TEXEL_M / 2.0
                && (c[1] - s.centre[1]).abs() < half + TEXEL_M / 2.0;
            !overlaps || p.valid[(j * p.width + i) as usize] == 1
        })
    })
}

#[test]
fn draw_uses_core_surface_rays_bilinear_validity_and_row_bands() {
    let p = captured();
    let c = camera();
    let v = draw(&p, &c, &SurfaceModel::Flat, 1);
    assert_eq!(v, draw(&p, &c, &SurfaceModel::Flat, 4));
    assert!(v.valid.contains(&1));
    assert!(v.valid.contains(&0));
    assert!(v.patch.iter().any(|p| *p > 0));
    for (k, ok) in v.valid.iter().enumerate() {
        if *ok == 1 {
            let ray = c
                .pixel_ray(ImagePoint::new(
                    (k % 320) as f64 + 0.5,
                    (k / 320) as f64 + 0.5,
                ))
                .unwrap();
            let h = SurfaceModel::Flat.intersect(&ray).unwrap();
            assert!(inside(p.region.region, [h.x, h.y]));
            assert!((f64::from(v.y[k]) - truth(h.x, h.y)[0]).abs() < 1.0);
        }
    }
    let mut invalid = p.clone();
    invalid.valid.fill(0);
    assert!(
        draw(&invalid, &c, &SurfaceModel::Flat, 2)
            .valid
            .iter()
            .all(|v| *v == 0)
    );
}

fn fit_fixture() -> (PlateView, [Vec<u16>; 3], Vec<f32>, Correction) {
    let n = 16 * 32;
    let mut v = PlateView {
        width: 32,
        height: 16,
        y: vec![0.0; n],
        cb: vec![0.0; n],
        cr: vec![0.0; n],
        valid: vec![1; n],
        patch: vec![0; n],
        support: None,
    };
    // D-055 member: g 17/16, shifts +5 / +20 / -8 about 64 / 512 / 512.
    // Exactly representable, so the quantised frame stays exact.
    let corr = Correction {
        gain: [1.0625; 3],
        offset: [1.0, -12.0, -40.0],
    };
    assert_eq!(corr.family_reason(), "");
    let mut pic = [vec![0; n], vec![0; n / 2], vec![0; n / 2]];
    for i in 0..n {
        // Distinct PATCH medians identify a joint model under D4.
        let value = 160.0 + 32.0 * (i / 32) as f32 + 16.0 * (i % 2) as f32;
        v.y[i] = value;
        v.cb[i] = value;
        v.cr[i] = value;
        v.patch[i] = (i / 32 + 1) as u8;
        pic[0][i] = (corr.gain[0] * value + corr.offset[0]) as u16;
        if i % 2 == 0 {
            pic[1][i / 2] = (corr.gain[1] * value + corr.offset[1]) as u16;
            pic[2][i / 2] = (corr.gain[2] * value + corr.offset[2]) as u16;
        }
    }
    // Chroma at odd centres is interpolated, including the last odd pixel.
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    let f = fv(&pic, &c);
    for i in 0..n {
        let col = f.colour(i % 32, i / 32);
        v.cb[i] = (col[1] - corr.offset[1]) / corr.gain[1];
        v.cr[i] = (col[2] - corr.offset[2]) / corr.gain[2];
    }
    (v, pic, vec![1.0; n], corr)
}

#[test]
fn correction_recovers_channels_and_rejects_covered_and_residual_patches() {
    let (v, mut pic, mut raw, expected) = fit_fixture();
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    let check = |fit: Fit| {
        let got = fit.correction.unwrap();
        for ch in 0..3 {
            assert!((got.gain[ch] - expected.gain[ch]).abs() < 1e-5);
            assert!((got.offset[ch] - expected.offset[ch]).abs() < 1e-3);
        }
    };
    check(fit_correction(&fv(&pic, &c), &v, &raw).unwrap());
    raw[..32].fill(0.0);
    let fit = fit_correction(&fv(&pic, &c), &v, &raw).unwrap();
    assert_eq!(fit.patches_seen, 16);
    assert_eq!(fit.patches_used, 15);
    check(fit);
    pic[0][32..64].fill(900);
    let fit = fit_correction(&fv(&pic, &c), &v, &raw).unwrap();
    assert_eq!(fit.patches_used, 14);
    check(fit);
    raw[3 * 32..].fill(0.0);
    assert!(
        fit_correction(&fv(&pic, &c), &v, &raw)
            .unwrap()
            .correction
            .is_none()
    );
}

#[test]
fn correction_requires_ninety_percent_sixteen_pixels_and_gain_bounds() {
    let (mut v, pic, mut raw, _) = fit_fixture();
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    raw[..3].fill(0.0);
    assert_eq!(
        fit_correction(&fv(&pic, &c), &v, &raw)
            .unwrap()
            .patches_used,
        16
    );
    raw[3] = 0.0;
    assert_eq!(
        fit_correction(&fv(&pic, &c), &v, &raw)
            .unwrap()
            .patches_used,
        15
    );
    v.patch[..17].fill(0);
    assert_eq!(
        fit_correction(&fv(&pic, &c), &v, &vec![1.0; 512])
            .unwrap()
            .patches_used,
        15
    );
    for x in &mut v.y {
        *x /= 4.0;
    }
    assert!(
        fit_correction(&fv(&pic, &c), &v, &raw)
            .unwrap()
            .correction
            .is_none()
    );
}

#[test]
fn lighting_hold_alarms_immediately_retains_verified_scalars_and_recovers() {
    let mut h = LightingHold::default();
    // Stored identity at cold start has not been verified.
    assert!(h.update(None).alarm);
    // D-055 member: g 1.05, shift +4 in every channel.
    let corr = Correction {
        gain: [1.05; 3],
        offset: [0.8, -21.6, -21.6],
    };
    assert_eq!(corr.family_reason(), "");
    assert_eq!(h.update(Some(corr)).held_frames, 0);
    for n in 1..=40 {
        let s = h.update(None);
        assert_eq!(s.held_frames, n);
        assert_eq!(s.correction, corr);
        assert!(s.alarm, "even the first unsupported frame is unsafe");
    }
    for invalid in [
        Correction {
            gain: [f32::NAN; 3],
            offset: [0.0; 3],
        },
        Correction {
            gain: [1.0; 3],
            offset: [0.0, 25.0, 0.0],
        },
    ] {
        let s = h.update(Some(invalid));
        assert!(s.alarm);
        assert_eq!(
            s.correction, corr,
            "invalid input cannot erase verified scalars"
        );
    }
    let s = h.update(Some(corr));
    assert!(!s.alarm);
    assert_eq!(s.held_frames, 0);
}

#[test]
fn difference_raw_thresholds_modes_chroma_and_outside_fallback() {
    let (mut v, pic, _, _) = fit_fixture();
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    let f = fv(&pic, &c);
    let lut = crate::lut::Lut {
        nodes: vec![0.25; crate::lut::LUT_LEN],
    };
    for i in 0..512 {
        let colour = f.colour(i % 32, i / 32);
        v.y[i] = colour[0];
        v.cb[i] = colour[1];
        v.cr[i] = colour[2];
    }
    let mut params = DifferenceParams {
        mode: Combine::Difference,
        ..DifferenceParams::default()
    };
    v.y[0] -= 100.0;
    v.y[1] -= 44.0;
    v.cb[2] -= 22.0;
    v.valid[3] = 0;
    let r = raw_key(&f, &lut, &v, Correction::IDENTITY, &params).unwrap();
    assert_eq!(&r[..5], &[0.0, 0.5, 0.5, 0.25, 1.0]);
    params.mode = Combine::Min;
    let r = raw_key(&f, &lut, &v, Correction::IDENTITY, &params).unwrap();
    assert_eq!(&r[..5], &[0.0, 0.25, 0.25, 0.25, 0.25]);
    assert_eq!(
        key_frame(&f, &lut, &v, Correction::IDENTITY, &params).unwrap(),
        crate::reference::median3x3(&r, 32, 16)
            .into_iter()
            .map(crate::reference::quantise)
            .collect::<Vec<_>>()
    );
}

#[test]
fn no_per_pixel_state_and_plate_never_changes_without_capture() {
    let p = captured();
    let before = p.data_bytes();
    let header = p.header_toml("floor.bin", &"b".repeat(64)).unwrap();
    let c = camera();
    let v = draw(&p, &c, &SurfaceModel::Flat, 2);
    let lut = crate::lut::Lut {
        nodes: vec![1.0; crate::lut::LUT_LEN],
    };
    let mut hold = LightingHold::default();
    let mut health = PlateHealth::default();
    let b = picture(&c, 80);
    let alone = key_frame(
        &fv(&b, &c),
        &lut,
        &v,
        Correction::IDENTITY,
        &DifferenceParams::default(),
    )
    .unwrap();
    for i in 0..50 {
        let pic = picture(&c, i);
        let corr = hold.update(Some(Correction {
            gain: [1.0 + i as f32 * 0.001, 0.95, 1.05],
            offset: [i as f32, -4.0, 3.0],
        }));
        key_frame(
            &fv(&pic, &c),
            &lut,
            &v,
            corr.correction,
            &DifferenceParams::default(),
        )
        .unwrap();
        health.update(0.99);
    }
    assert_eq!(
        alone,
        key_frame(
            &fv(&b, &c),
            &lut,
            &v,
            Correction::IDENTITY,
            &DifferenceParams::default()
        )
        .unwrap()
    );
    assert_eq!(before, p.data_bytes());
    assert_eq!(header, p.header_toml("floor.bin", &"b".repeat(64)).unwrap());
    // Plate has private fields and exposes only shared references: no mutable API.
    assert!(std::mem::size_of::<LightingHold>() <= 32);
    assert!(std::mem::size_of::<PlateHealth>() <= 80); // scalar history only, independent of raster/plate
}

#[test]
fn health_uses_full_window_maximum_and_recovers() {
    let mut h = PlateHealth::new(3, 0.95).unwrap();
    assert!(!h.update(0.8));
    assert!(!h.update(0.8));
    assert!(h.update(0.8));
    assert!(!h.update(0.96));
    assert!(!h.update(0.0));
    assert!(!h.update(0.0));
    assert!(h.update(0.0));
    assert!(PlateHealth::new(0, 0.95).is_err());
    assert!(PlateHealth::new(3, f32::NAN).is_err());
}

#[test]
fn plate_file_exact_round_trip_and_strict_errors() {
    let p = captured();
    let bytes = p.data_bytes();
    let hash = "c".repeat(64);
    let header = p.header_toml("floor.bin", &hash).unwrap();
    let (back, info) = Plate::parse(&header, &bytes).unwrap();
    assert_eq!(p, back);
    assert_eq!(info.data_name, "floor.bin");
    assert_eq!(info.data_sha256, hash);
    assert_eq!(
        header,
        back.header_toml(&info.data_name, &info.data_sha256)
            .unwrap()
    );
    for (from, to, key) in [
        ("schema_version = 2", "schema_version = 3", "schema_version"),
        ("schema_version = 2", "schema_version = 1", "stale"),
        ("tile_texels = 20", "tile_texels = 10", "tile_texels"),
        (
            "ring_offsets_m = [0.45, 2.5]",
            "ring_offsets_m = [0.25, 2.5]",
            "ring_offsets_m",
        ),
        ("ring = 1", "ring = 3", "ring"),
        ("texel_m = 0.005", "texel_m = 0.01", "texel_m"),
        ("format = \"notele-plate\"", "format = \"wrong\"", "format"),
        ("revision = 1", "revision = 0", "revision"),
        ("width = 360", "width = 1", "width"),
        ("size_m = 0.1", "size_m = nan", "size_m"),
    ] {
        assert!(header.contains(from), "{from}");
        let err = Plate::parse(&header.replace(from, to), &bytes).unwrap_err();
        assert!(err.to_string().contains(key), "{err}");
    }
    assert!(
        Plate::parse(&("unknown = 1\n".to_owned() + &header), &bytes)
            .unwrap_err()
            .to_string()
            .contains("unknown")
    );
    assert!(Plate::parse(&header, &bytes[..bytes.len() - 1]).is_err());
    let mut bad = bytes.clone();
    bad[..4].copy_from_slice(&f32::NAN.to_le_bytes());
    assert!(Plate::parse(&header, &bad).is_err());
    assert!(p.header_toml("../floor.bin", &hash).is_err());
    assert!(p.header_toml("floor.bin", "bad").is_err());
}

#[test]
fn r16_capture_load_and_draw_carry_one_colour_support_covering_the_drawn_colours() {
    let p = captured();
    let support = p.support().expect("capture computes the colour support");
    eprintln!(
        "captured plate: {} grid colours -> {} hull vertices",
        support.colours(),
        support.vertices().len()
    );
    assert!(support.vertices().len() < support.colours());
    // Load recomputes it from the hashed texels: equal, never stored apart.
    let header = p.header_toml("floor.bin", &"d".repeat(64)).unwrap();
    let (back, _) = Plate::parse(&header, &p.data_bytes()).unwrap();
    assert_eq!(back.support(), p.support());
    // `draw` attaches the plate's own support; bilinear draws stay inside it.
    let c = camera();
    let view = draw(&p, &c, &SurfaceModel::Flat, 2);
    assert!(std::sync::Arc::ptr_eq(
        view.support.as_ref().unwrap(),
        support
    ));
    let mut rng = SplitMix64::new(1717);
    let dot = |u: &[f64; 3], v: [f64; 3]| u[0] * v[0] + u[1] * v[1] + u[2] * v[2];
    let mut drawn = 0;
    for _ in 0..2000 {
        let u: [f64; 3] = std::array::from_fn(|_| rng.range(-1.0, 1.0));
        let h = support
            .vertices()
            .iter()
            .map(|v| dot(&u, *v))
            .fold(f64::NEG_INFINITY, f64::max)
            + SUPPORT_MARGIN_CODES * u.iter().map(|x| x.abs()).sum::<f64>();
        for i in 0..view.valid.len() {
            if view.valid[i] == 1 {
                let colour = [view.y[i], view.cb[i], view.cr[i]].map(f64::from);
                assert!(
                    dot(&u, colour) <= h,
                    "drawn colour {colour:?} outside support"
                );
                drawn += 1;
            }
        }
    }
    assert!(drawn > 0);
}
