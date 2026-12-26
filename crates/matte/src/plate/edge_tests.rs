//! Boundary and malformed-input checks, kept fast and deterministic.
use super::*;

#[test]
fn region_patches_pool_into_one_frame_correction() {
    let (mut a, pic, raw, expected) = fit_fixture();
    let mut b = a.clone();
    a.patch[3 * 32..].fill(0);
    b.patch[..3 * 32].fill(0);
    b.patch[5 * 32..].fill(0);
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    let frame = fv(&pic, &c);
    assert!(
        fit_correction(&frame, &a, &raw)
            .unwrap()
            .correction
            .is_none()
    );
    assert!(
        fit_correction(&frame, &b, &raw)
            .unwrap()
            .correction
            .is_none()
    );
    let fit = fit_correction_regions(&frame, &[&a, &b], &raw).unwrap();
    assert_eq!(fit.patches_used, 5);
    let correction = fit.correction.unwrap();
    for ch in 0..3 {
        assert!((correction.gain[ch] - expected.gain[ch]).abs() < 1e-5);
        assert!((correction.offset[ch] - expected.offset[ch]).abs() < 1e-3);
    }
    b.valid.pop();
    assert!(fit_correction_regions(&frame, &[&a, &b], &raw).is_err());
}

#[test]
fn malformed_plate_key_and_fit_inputs_are_integrity_errors() {
    let (view, pic, raw, _) = fit_fixture();
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    let frame = fv(&pic, &c);
    let lut = Lut {
        nodes: vec![1.0; crate::lut::LUT_LEN],
    };
    let params = DifferenceParams::default();
    let check = |v: &PlateView, correction, p: &DifferenceParams, key: &str| {
        assert!(
            raw_key(&frame, &lut, v, correction, p)
                .unwrap_err()
                .to_string()
                .contains(key)
        );
        assert!(
            key_frame(&frame, &lut, v, correction, p)
                .unwrap_err()
                .to_string()
                .contains(key)
        );
    };
    let mut bad = view.clone();
    bad.width = 16;
    bad.height = 32; // Same plane lengths, wrong raster.
    check(&bad, Correction::IDENTITY, &params, "view");
    assert!(fit_correction(&frame, &bad, &raw).is_err());
    bad = view.clone();
    bad.cb.pop();
    check(&bad, Correction::IDENTITY, &params, "view");
    assert!(fit_correction(&frame, &bad, &raw).is_err());
    bad = view.clone();
    bad.y[0] = f32::NAN;
    check(&bad, Correction::IDENTITY, &params, "view");
    assert!(fit_correction(&frame, &bad, &raw).is_err());
    check(
        &view,
        Correction {
            gain: [f32::NAN; 3],
            offset: [0.0; 3],
        },
        &params,
        "correction",
    );
    check(
        &view,
        Correction::IDENTITY,
        &DifferenceParams {
            d_hi: 0.0,
            ..params
        },
        "d_hi",
    );
    assert!(fit_correction(&frame, &view, &raw[..raw.len() - 1]).is_err());
    let mut bad_raw = raw;
    bad_raw[0] = f32::NAN;
    assert!(fit_correction(&frame, &view, &bad_raw).is_err());
    let short = FrameView::Planar16(PlanarFrame {
        width: 32,
        height: 16,
        y: &[],
        cb: &[],
        cr: &[],
    });
    assert!(raw_key(&short, &lut, &view, Correction::IDENTITY, &params).is_err());
    assert!(key_frame(&short, &lut, &view, Correction::IDENTITY, &params).is_err());
    assert!(fit_correction(&short, &view, &bad_raw).is_err());
}

#[test]
fn uniform_patch_level_change_is_corrected_without_hold() {
    let (mut view, mut pic, raw, _) = fit_fixture();
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    for (plane, value) in [&mut view.y, &mut view.cb, &mut view.cr]
        .into_iter()
        .zip([400.0, 480.0, 520.0])
    {
        plane.fill(value);
    }
    for (plane, value) in pic.iter_mut().zip([420, 473, 531]) {
        plane.fill(value);
    }
    let fit = fit_correction(&fv(&pic, &c), &view, &raw).unwrap();
    assert_eq!(fit.patches_used, 16);
    assert_eq!(fit.offset_only, [false; 3]);
    let correction = fit.correction.unwrap();
    let y_gain = (420.0_f32 - 64.0) / (400.0 - 64.0);
    assert!((correction.gain[0] - y_gain).abs() < 1e-6);
    assert!((correction.gain[0] * 400.0 + correction.offset[0] - 420.0).abs() < 1e-4);
    // D-055: Cb/Cr take Y's gain about neutral plus a shift; the corrected
    // plate colour still lands on the frame.
    assert_eq!(&correction.gain[1..], &[correction.gain[0]; 2]);
    for (ch, plate, frame) in [(1, 480.0, 473.0), (2, 520.0, 531.0)] {
        let predicted = correction.gain[ch] * plate + correction.offset[ch];
        assert!((predicted - frame).abs() < 1e-3, "{correction:?}");
    }
    assert_eq!(correction.family_reason(), "");
    let state = LightingHold::default().update(Some(correction));
    assert_eq!(state.held_frames, 0);
    assert!(!state.alarm);
}

#[test]
fn y_model_is_selected_at_conditioned_patch_span_and_chroma_shares_its_gain() {
    let (mut view, mut pic, raw, _) = fit_fixture();
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    // Intra-patch scatter cannot identify affine parameters. Only the
    // strict-majority span of patch medians may select a joint model.
    for row in 0..16 {
        for (ch, value) in [
            400.0,
            200.0 + 16.0 * row as f32,
            520.0 + 2.0 * (row % 2) as f32,
        ]
        .into_iter()
        .enumerate()
        {
            let plane = match ch {
                0 => &mut view.y,
                1 => &mut view.cb,
                _ => &mut view.cr,
            };
            plane[row * 32..(row + 1) * 32].fill(value);
            let width = if ch == 0 { 32 } else { 16 };
            // Y 400 -> 428: g = 364/336 = 13/12. Cb spans 240 codes but
            // still gets no model of its own (D-055).
            let g = 13.0 / 12.0;
            let frame = match ch {
                0 => 428.0,
                1 => 512.0 + g * (value - 512.0) + 6.0,
                _ => 512.0 + g * (value - 512.0) - 8.0,
            };
            pic[ch][row * width..(row + 1) * width].fill(frame.round() as u16);
        }
    }
    let (fit, d) = fit_correction_regions_diagnostic(&fv(&pic, &c), &[&view], &raw).unwrap();
    assert_eq!(fit.offset_only, [false; 3]);
    assert_eq!(
        d.models,
        [
            "gain_about_black_64",
            "shared_gain_about_neutral",
            "shared_gain_about_neutral"
        ]
    );
    let correction = fit.correction.unwrap();
    assert!((correction.gain[0] - 13.0 / 12.0).abs() < 1e-6);
    assert_eq!(&correction.gain[1..], &[correction.gain[0]; 2]);
    let shift = correction.family_shift();
    assert!(
        (shift[1] - 6.0).abs() <= 0.6 && (shift[2] + 8.0).abs() <= 0.6,
        "{shift:?}"
    );
}

#[test]
fn gaussian_is_sigma_one_five_by_five_and_preserves_invalid_centres() {
    let mut planes = [vec![0.0; 81], vec![0.0; 81], vec![0.0; 81]];
    for p in &mut planes {
        p[40] = 1.0;
    }
    let valid = vec![1; 81];
    low_pass(&mut planes, &valid, 9, 9);
    let norm: f64 = (-2i32..=2)
        .flat_map(|y| (-2i32..=2).map(move |x| (-0.5 * f64::from(x * x + y * y)).exp()))
        .sum();
    for y in 0..9 {
        for x in 0..9 {
            let (dx, dy) = (x as i32 - 4, y as i32 - 4);
            let expected = if dx.abs() <= 2 && dy.abs() <= 2 {
                (-0.5 * f64::from(dx * dx + dy * dy)).exp() / norm
            } else {
                0.0
            };
            assert!((f64::from(planes[0][y * 9 + x]) - expected).abs() < 1e-8);
        }
    }
    let mut planes = [vec![1.0; 81], vec![1.0; 81], vec![1.0; 81]];
    let mut valid = valid;
    valid[40] = 0;
    for p in &mut planes {
        p[40] = 99.0;
    }
    low_pass(&mut planes, &valid, 9, 9);
    assert_eq!(planes[0][40], 99.0);
    assert_eq!(planes[0][39], 1.0);
}

#[test]
fn difference_applies_all_six_correction_scalars_before_distance() {
    let (view, pic, _, correction) = fit_fixture();
    let c = CameraModel {
        raster: ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    let lut = crate::lut::Lut {
        nodes: vec![1.0; crate::lut::LUT_LEN],
    };
    let params = DifferenceParams {
        mode: Combine::Difference,
        d_lo: 0.0,
        d_hi: 1.0,
        w_c: 2.0,
    };
    let f = fv(&pic, &c);
    let raw = raw_key(&f, &lut, &view, correction, &params).unwrap();
    assert!(raw.iter().all(|v| *v > 0.9999));
    assert!(
        raw_key(&f, &lut, &view, Correction::IDENTITY, &params)
            .unwrap()
            .iter()
            .all(|v| *v == 0.0)
    );
}

#[test]
fn capture_partial_graphic_and_sparse_patches_are_valid() {
    let mut c = camera();
    let pic = picture(&c, 5);
    // A shot that sees only part of a graphic captures what it sees.
    for u in [29.5, 28.5, 0.5] {
        c.principal_point.u = u;
        let mut cap = PlateCapture::new(region(), &SurfaceModel::Flat).unwrap();
        cap.add_frame(&fv(&pic, &c), &c).unwrap();
        let result = cap.finish(
            1,
            PlateSource {
                frames: vec![0],
                ..source()
            },
        );
        let p = result.unwrap();
        assert!(p.valid.contains(&1));
        assert!(p.valid.contains(&0));
        let view = draw(&p, &c, &SurfaceModel::Flat, 1);
        assert!(view.valid.contains(&1));
        let lut = Lut {
            nodes: vec![0.25; crate::lut::LUT_LEN],
        };
        let params = DifferenceParams {
            mode: Combine::Difference,
            ..DifferenceParams::default()
        };
        let key = raw_key(&fv(&pic, &c), &lut, &view, Correction::IDENTITY, &params).unwrap();
        assert!(
            key.iter()
                .zip(&view.valid)
                .any(|(k, v)| *v == 1 && *k > 0.9)
        );
        assert!(
            key.iter()
                .zip(&view.valid)
                .all(|(k, v)| *v == 1 || *k == 0.25)
        );
    }
    let mut p = captured();
    // A capture can retain an almost fully seen graphic but no visible
    // margin patches. Such plates are serialised, not silently refused.
    for j in 0..p.height {
        for i in 0..p.width {
            if !inside(p.region.graphic, p.region.centre(i, j)) {
                p.valid[(j * p.width + i) as usize] = 0;
            }
        }
    }
    p.patches = choose_patches(&p);
    // The edit stands in for a different capture; its derived colour support
    // follows the texels, as `finish` and `parse` compute it.
    p.support = PlateSupport::of_plate(&p).map(std::sync::Arc::new);
    assert!(p.patches.len() < MIN_PATCHES);
    let header = p.header_toml("floor.bin", &"d".repeat(64)).unwrap();
    let (back, _) = Plate::parse(&header, &p.data_bytes()).unwrap();
    assert_eq!(p, back);
    let c = camera();
    let v = draw(&p, &c, &SurfaceModel::Flat, 1);
    assert!(
        fit_correction(&fv(&picture(&c, 5), &c), &v, &vec![1.0; v.valid.len()])
            .unwrap()
            .correction
            .is_none()
    );
}

#[test]
fn capture_and_draw_use_surface_height_not_a_flat_shortcut() {
    use notele_core::field::CrownProfile;
    let surface = SurfaceModel::Crown(CrownProfile {
        crown_height_m: 0.2,
        half_width_m: 1.0,
    });
    let c = camera();
    let region = region();
    let (w, h) = region.dimensions().unwrap();
    let mut p = captured();
    // Encode field y in the plate, then compare the drawn sample with the
    // core intersection on the nonflat surface, not the flat intersection.
    for j in 0..h {
        for i in 0..w {
            p.y[(j * w + i) as usize] = (400.0 + 100.0 * region.centre(i, j)[1]) as f32;
        }
    }
    let v = draw(&p, &c, &surface, 2);
    let mut tested = 0;
    for i in 0..v.valid.len() {
        if v.valid[i] == 1 {
            let ray = c
                .pixel_ray(ImagePoint::new(
                    (i % 320) as f64 + 0.5,
                    (i / 320) as f64 + 0.5,
                ))
                .unwrap();
            let hit = surface.intersect(&ray).unwrap();
            assert!((f64::from(v.y[i]) - (400.0 + 100.0 * hit.y)).abs() < 1e-4);
            tested += 1;
        }
    }
    assert!(tested > 1000);
    let mut cap = PlateCapture::new(region, &surface).unwrap();
    let mut pic = [
        vec![0; 320 * 180],
        vec![512; 160 * 180],
        vec![512; 160 * 180],
    ];
    for i in 0..pic[0].len() {
        let ray = c
            .pixel_ray(ImagePoint::new(
                (i % 320) as f64 + 0.5,
                (i / 320) as f64 + 0.5,
            ))
            .unwrap();
        if let Some(hit) = surface.intersect(&ray) {
            pic[0][i] = (400.0 + 100.0 * hit.y).round().clamp(4.0, 1019.0) as u16;
        }
    }
    cap.add_frame(&fv(&pic, &c), &c).unwrap();
    let p = cap
        .finish(
            1,
            PlateSource {
                frames: vec![0],
                ..source()
            },
        )
        .unwrap();
    let mut max = 0.0f64;
    for j in 0..h {
        for i in 0..w {
            let xy = region.centre(i, j);
            if inside(region.graphic, xy) {
                max =
                    max.max((f64::from(p.y[(j * w + i) as usize]) - (400.0 + 100.0 * xy[1])).abs());
            }
        }
    }
    assert!(max < 0.7, "{max}");
}

#[test]
fn fit_low_spread_and_malformed_inputs_do_not_panic() {
    let (mut v, mut pic, raw, _) = fit_fixture();
    let c = CameraModel {
        raster: notele_core::geometry::ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    // Y 100 -> 103: g 39/36, inside D-055; flat chroma at shift < 1 code.
    v.y.fill(100.0);
    v.cb.fill(480.0);
    v.cr.fill(520.0);
    pic[0].fill(103);
    pic[1].fill(478);
    pic[2].fill(521);
    let fit = fit_correction(&fv(&pic, &c), &v, &raw).unwrap();
    assert!(fit.correction.is_some(), "{}", fit.unsupported_reason);
    assert_eq!(fit.offset_only, [false, false, false]);
    assert!((fit.correction.unwrap().gain[0] - (103.0 - 64.0) / (100.0 - 64.0)).abs() < 1e-6);
    v.patch[0] = 255;
    assert!(fit_correction(&fv(&pic, &c), &v, &raw).is_err());
    assert!(v.check().is_err());
    v.patch[0] = 1;
    v.cb.pop();
    assert!(v.check().is_err());
    let mut hold = LightingHold::default();
    assert!(hold.update(None).alarm);
    let s = hold.update(Some(Correction {
        gain: [f32::NAN; 3],
        offset: [0.0; 3],
    }));
    assert_eq!(s.held_frames, 2);
}

#[test]
fn plate_file_unsigned_limits_nested_unknowns_and_bad_types() {
    let mut p = captured();
    p.revision = u64::MAX;
    p.region.graphic_id = u32::MAX;
    p.source.frames = vec![u32::MAX];
    p.source.captured_by = "test \"quoted\"\\\n\t".into();
    let bytes = p.data_bytes();
    let header = p.header_toml("floor.bin", &"e".repeat(64)).unwrap();
    assert_eq!(Plate::parse(&header, &bytes).unwrap().0, p);
    for (from, to, key) in [
        ("[source]", "[source]\nextra = 1", "source.extra"),
        ("[[patch]]", "[[patch]]\nextra = 1", "patch[0].extra"),
        (
            "schema_version = 2",
            "schema_version = 2.0",
            "schema_version",
        ),
        ("height = 320", "height = \"320\"", "height"),
        ("texel_m = 0.005", "texel_m = 5", "texel_m"),
        (
            "graphic = [-0.4, 0.4, -0.3, 0.3]",
            "graphic = [0.0]",
            "graphic",
        ),
        ("view = \"truth\"", "view = false", "source.view"),
    ] {
        assert!(header.contains(from), "{from}");
        let bad = header.replace(from, to);
        let err = Plate::parse(&bad, &bytes).unwrap_err();
        assert!(err.to_string().contains(key), "{err}");
    }
    let mut bad = bytes.clone();
    *bad.last_mut().unwrap() = 2;
    assert!(Plate::parse(&header, &bad).is_err());
    for key in [
        "format",
        "schema_version",
        "revision",
        "graphic_id",
        "graphic",
        "region",
        "texel_m",
        "width",
        "height",
        "ring_offsets_m",
        "tile_texels",
        "data",
        "data_sha256",
        "station",
    ] {
        let stripped = header
            .lines()
            .filter(|l| !l.starts_with(&format!("{key} =")))
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            Plate::parse(&stripped, &bytes)
                .unwrap_err()
                .to_string()
                .contains(key)
        );
    }
    p.y[0] = f32::INFINITY;
    assert!(p.header_toml("floor.bin", &"e".repeat(64)).is_err());
}
