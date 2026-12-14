//! Boundary and malformed-input checks, kept fast and deterministic.
use super::*;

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
    let raw = raw_key(&f, &lut, &view, correction, &params);
    assert!(raw.iter().all(|v| *v > 0.9999));
    assert!(
        raw_key(&f, &lut, &view, Correction::IDENTITY, &params)
            .iter()
            .all(|v| *v == 0.0)
    );
}

#[test]
fn capture_ninety_five_percent_boundary_and_sparse_patches() {
    let mut c = camera();
    let pic = picture(&c, 5);
    // Move the picture boundary through the graphic's left edge. The two
    // offsets straddle the 95% texel visibility boundary, not an image mask.
    for (u, accepted) in [(29.5, true), (28.5, false)] {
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
        assert_eq!(result.is_ok(), accepted, "u={u}: {result:?}");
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
    assert!(p.patches.len() < MIN_PATCHES);
    let header = p.header_toml("floor.bin", &"d".repeat(64)).unwrap();
    let (back, _) = Plate::parse(&header, &p.data_bytes()).unwrap();
    assert_eq!(p, back);
    let c = camera();
    let v = draw(&p, &c, &SurfaceModel::Flat, 1);
    assert!(
        fit_correction(&fv(&picture(&c, 5), &c), &v, &vec![1.0; v.valid.len()])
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
fn fit_degenerate_and_malformed_inputs_fail_without_panics() {
    let (mut v, pic, raw, _) = fit_fixture();
    let c = CameraModel {
        raster: notele_core::geometry::ImageSize {
            width: 32,
            height: 16,
        },
        ..camera()
    };
    v.y.fill(100.0);
    assert!(fit_correction(&fv(&pic, &c), &v, &raw).correction.is_none());
    v.patch[0] = 255;
    assert!(fit_correction(&fv(&pic, &c), &v, &raw).correction.is_none());
    assert!(v.check().is_err());
    v.patch[0] = 1;
    v.cb.pop();
    assert!(v.check().is_err());
    let mut hold = LightingHold::default();
    assert!(!hold.update(None).alarm);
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
            "schema_version = 1",
            "schema_version = 1.0",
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
        "data",
        "data_sha256",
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
