//! D-063: two capture-time sensor-patch rings (8 flat stations at 0.45 m,
//! 8 at 2.5 m from the graphic), ring 2 stored as hashed station tiles.
//! Written against the pre-D-063 API only (`patches`, `centre`, `size_m`,
//! `data_bytes`, `header_toml`, `parse`, `draw`, the fit), so the same file
//! compiles on e7c2dc0 and fails there on its assertions (RED), and passes
//! at head (GREEN). The oracle is independent of `capture.rs`.
use super::*;

const STATIONS: usize = 64;
const PER_RING: usize = 8;
const RING1_M: f64 = 0.45;
const RING2_M: f64 = 2.5;

/// A camera 10 m above the graphic that sees ring 2 (±2.95 m by ±2.85 m)
/// at about 1.6 cm per pixel, so every 0.10 m patch spans > 16 pixels.
fn wide() -> CameraModel {
    let mut c = camera();
    c.mount.rotation_centre = FieldPoint::new(0.0, 0.0, 10.0);
    c.raster = ImageSize {
        width: 1920,
        height: 1080,
    };
    c.principal_point = ImagePoint::new(960.0, 540.0);
    c.pose.ptz.focal_px = 1280.0;
    c
}
/// Chebyshev distance outside the fixture graphic (`[-0.4, 0.4, -0.3, 0.3]`):
/// the ring at offset `d` is the level set `outside(x, y) == d`.
fn outside(x: f64, y: f64) -> f64 {
    (x.abs() - 0.4).max(y.abs() - 0.3)
}
/// A 6 cm stripe texture of ±40 codes in Y (MAD far above τ = 6).
fn stripes(x: f64, y: f64) -> f64 {
    if ((x + y) / 0.03).floor().rem_euclid(2.0) == 0.0 {
        40.0
    } else {
        -40.0
    }
}
fn render(cam: &CameraModel, seed: u64, colour: &dyn Fn(f64, f64) -> [f64; 3]) -> [Vec<u16>; 3] {
    let mut out = [Vec::new(), Vec::new(), Vec::new()];
    let mut rng = SplitMix64::new(seed);
    for row in 0..cam.raster.height {
        for col in 0..cam.raster.width {
            let ray = cam
                .pixel_ray(ImagePoint::new(f64::from(col) + 0.5, f64::from(row) + 0.5))
                .unwrap();
            let p = SurfaceModel::Flat.intersect(&ray).unwrap();
            let c = colour(p.x, p.y);
            out[0].push((c[0] + rng.range(-1.0, 1.0)).round().clamp(4.0, 1019.0) as u16);
            if col % 2 == 0 {
                out[1].push((c[1] + rng.range(-1.0, 1.0)).round().clamp(4.0, 1019.0) as u16);
                out[2].push((c[2] + rng.range(-1.0, 1.0)).round().clamp(4.0, 1019.0) as u16);
            }
        }
    }
    out
}
fn capture_with(cam: &CameraModel, colour: &dyn Fn(f64, f64) -> [f64; 3]) -> Plate {
    let mut cap = PlateCapture::new(region(), &SurfaceModel::Flat).unwrap();
    for s in 1..=3 {
        cap.add_frame(&fv(&render(cam, s, colour), cam), cam)
            .unwrap();
    }
    cap.finish(1, source()).unwrap()
}
fn ring_station(offset: f64, k: usize) -> [f64; 2] {
    let g = region().graphic;
    let r = [g[0] - offset, g[1] + offset, g[2] - offset, g[3] + offset];
    let (w, h) = (r[1] - r[0], r[3] - r[2]);
    let d = 2.0 * (w + h) * k as f64 / STATIONS as f64;
    if d < w {
        [r[0] + d, r[2]]
    } else if d < w + h {
        [r[1], r[2] + d - w]
    } else if d < 2.0 * w + h {
        [r[1] - (d - w - h), r[3]]
    } else {
        [r[0], r[3] - (d - 2.0 * w - h)]
    }
}
fn centres(p: &Plate) -> Vec<[f64; 2]> {
    p.patches.iter().map(|s| s.centre).collect()
}
fn assert_centres(got: &[[f64; 2]], want: &[[f64; 2]]) {
    assert_eq!(got.len(), want.len(), "got {got:?}\nwant {want:?}");
    for (g, w) in got.iter().zip(want) {
        assert!(
            (g[0] - w[0]).abs() < 1e-9 && (g[1] - w[1]).abs() < 1e-9,
            "got {got:?}\nwant {want:?}"
        );
    }
}
fn ring_targets(offset: f64) -> Vec<[f64; 2]> {
    (0..PER_RING).map(|j| ring_station(offset, 8 * j)).collect()
}

#[test]
fn d063_rings_sit_045_and_25_m_out_with_eight_targets_each() {
    let p = capture_with(&wide(), &|x, y| truth(x, y));
    let mut want = ring_targets(RING1_M);
    want.extend(ring_targets(RING2_M));
    assert_centres(&centres(&p), &want);
    assert!(p.patches.iter().all(|s| s.size_m == PATCH_M));
    for (i, a) in p.patches.iter().enumerate() {
        for b in &p.patches[i + 1..] {
            assert!(
                (a.centre[0] - b.centre[0]).abs() >= PATCH_M
                    || (a.centre[1] - b.centre[1]).abs() >= PATCH_M,
                "{a:?} overlaps {b:?}"
            );
        }
    }
    // The narrow fixture camera never sees ring 2: ring 1 alone, 8 patches.
    assert_centres(&centres(&captured()), &ring_targets(RING1_M));
}

#[test]
fn d063_no_slot_passes_between_rings() {
    // Ring 1 textured all round: ring 2 contributes its 8, nothing more.
    let p = capture_with(&wide(), &|x, y| {
        let mut c = truth(x, y);
        if (0.38..0.52).contains(&outside(x, y)) {
            c[0] += stripes(x, y);
        }
        c
    });
    assert_centres(&centres(&p), &ring_targets(RING2_M));
    // Ring 2 textured all round: ring 1 keeps its 8, nothing more.
    let q = capture_with(&wide(), &|x, y| {
        let mut c = truth(x, y);
        if (2.38..2.62).contains(&outside(x, y)) {
            c[0] += stripes(x, y);
        }
        c
    });
    assert_centres(&centres(&q), &ring_targets(RING1_M));
}

/// FNV-1a 64 over bytes (stable, dependency-free).
fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

#[test]
fn d063_region_texels_are_byte_identical_to_the_d060_capture() {
    // Control (passes before and after D-063): the region's planes and valid
    // bytes lead the data and equal what e7c2dc0 captured from these frames.
    let p = captured();
    let n = p.width as usize * p.height as usize;
    let bytes = p.data_bytes();
    assert!(bytes.len() >= n * 13);
    let h = fnv(&bytes[..n * 13]);
    eprintln!("region bytes fnv1a64 {h:#018x} over {} bytes", n * 13);
    assert_eq!(h, REGION_FNV_E7C2DC0);
    let w = capture_with(&wide(), &|x, y| truth(x, y));
    let m = w.width as usize * w.height as usize;
    let h = fnv(&w.data_bytes()[..m * 13]);
    eprintln!("wide region bytes fnv1a64 {h:#018x}");
    assert_eq!(h, WIDE_REGION_FNV_E7C2DC0);
}
/// Measured on e7c2dc0 with this file (see the commit message).
const REGION_FNV_E7C2DC0: u64 = 0x47d2_87fc_9cde_3b04;
const WIDE_REGION_FNV_E7C2DC0: u64 = 0xa519_219c_f8a8_b959;

#[test]
fn d063_station_tiles_are_hashed_and_a_tileless_plate_is_refused() {
    let p = capture_with(&wide(), &|x, y| truth(x, y));
    let n = p.width as usize * p.height as usize;
    let tiles = STATIONS * 20 * 20;
    let bytes = p.data_bytes();
    // Region bytes, then 64 tiles of 20 x 20 texels (3 f32 planes + valid).
    assert_eq!(bytes.len(), n * 13 + tiles * 13);
    let hash = "c".repeat(64);
    let header = p.header_toml("floor.bin", &hash).unwrap();
    assert!(header.contains("schema_version = 2"), "{header}");
    let (back, _) = Plate::parse(&header, &bytes).unwrap();
    assert_eq!(back, p);
    // A tile-less (schema 1) plate is stale: refused, never loaded.
    let old = header.replace("schema_version = 2", "schema_version = 1");
    let err = Plate::parse(&old, &bytes[..n * 13]).unwrap_err();
    assert!(err.to_string().contains("stale"), "{err}");
    // Tiles are hashed data: texturing the stored tile of a chosen ring-2
    // station changes the bytes and the load refuses the stored list.
    let k = 8; // station 8 of ring 2, chosen for target 8
    let mut bad = bytes.clone();
    for t in 0..400 {
        let at = n * 13 + (k * 400 + t) * 4;
        let v = f32::from_le_bytes(bad[at..at + 4].try_into().unwrap());
        let level = if t % 2 == 0 { 30.0 } else { -30.0 };
        bad[at..at + 4].copy_from_slice(&(v + level).to_le_bytes());
    }
    assert_ne!(fnv(&bad), fnv(&bytes));
    let err = Plate::parse(&header, &bad).unwrap_err();
    assert!(err.to_string().contains("stale"), "{err}");
    // Tiles never enter the key or the region: the drawn valid mask is the
    // region's alone, while ring-2 pixels still carry patch labels.
    let cam = wide();
    let v = draw(&p, &cam, &SurfaceModel::Flat, 2);
    let mut ring2_labelled = 0;
    for (i, label) in v.patch.iter().enumerate() {
        let ray = cam
            .pixel_ray(ImagePoint::new(
                (i % 1920) as f64 + 0.5,
                (i / 1920) as f64 + 0.5,
            ))
            .unwrap();
        let hit = SurfaceModel::Flat.intersect(&ray).unwrap();
        if v.valid[i] == 1 {
            assert!(inside(p.region.region, [hit.x, hit.y]));
        }
        if *label > 8 {
            assert_eq!(v.valid[i], 0);
            assert!((outside(hit.x, hit.y) - RING2_M).abs() <= 0.051);
            assert!((f64::from(v.y[i]) - truth(hit.x, hit.y)[0]).abs() < 1.5);
            ring2_labelled += 1;
        }
    }
    assert!(ring2_labelled > 8 * 16, "{ring2_labelled}");
    // Every patch, ring-1 corner station included, draws enough pixels.
    for label in 1..=16u8 {
        let px = v.patch.iter().filter(|l| **l == label).count();
        assert!(px >= 16, "patch {label}: {px} pixels");
    }
}

/// A frame of the wide shot under a lighting change, with a crowd standing
/// over the graphic out to `crowd_m` and over every ring-2 station except
/// the first `clear` targets.
fn crowd_frame(crowd_m: f64, clear: usize) -> [Vec<u16>; 3] {
    let gain = 1.06;
    let blocked: Vec<[f64; 2]> = (clear..PER_RING)
        .map(|j| ring_station(RING2_M, 8 * j))
        .collect();
    render(&wide(), 9, &|x, y| {
        let t = truth(x, y);
        // One gain about the family pivots plus chroma offsets (D-055).
        let lit = [
            64.0 + gain * (t[0] - 64.0),
            512.0 + gain * (t[1] - 512.0) + 6.0,
            512.0 + gain * (t[2] - 512.0) - 4.0,
        ];
        // Players: one pseudo-random kit or skin colour per 14 cm cell.
        let shirt = |x: f64, y: f64| {
            let cell = ((x * 7.0).floor() as i64, (y * 7.0).floor() as i64);
            let mut rng = SplitMix64::new((cell.0 as u64).wrapping_mul(0x9e37) ^ (cell.1 as u64));
            [
                rng.range(100.0, 940.0),
                rng.range(400.0, 620.0),
                rng.range(400.0, 620.0),
            ]
        };
        if outside(x, y) <= crowd_m
            || blocked
                .iter()
                .any(|c| (x - c[0]).abs() <= 0.12 && (y - c[1]).abs() <= 0.12)
        {
            shirt(x, y)
        } else {
            lit
        }
    })
}

#[test]
fn d063_crowd_over_graphic_and_ring_one_still_fits_from_ring_two() {
    let p = capture_with(&wide(), &|x, y| truth(x, y));
    let cam = wide();
    let view = draw(&p, &cam, &SurfaceModel::Flat, 2);
    let raw = vec![1.0; 1920 * 1080];
    // Every ring-1 (and D-060 ring) patch is under the crowd. The checked
    // fit (display authorization at the default preset) must apply.
    let params = DifferenceParams::default();
    let frame = crowd_frame(0.56, PER_RING);
    let (fit, d) =
        fit_correction_regions_checked_diagnostic(&fv(&frame, &cam), &[&view], &raw, &params)
            .unwrap();
    let used: Vec<usize> = d
        .patches
        .iter()
        .filter(|p| p.reason == "used")
        .map(|p| p.patch)
        .collect();
    eprintln!("crowd fit {fit:?}; used patches {used:?}");
    // Only ring-2 patches (labels 9..=16) carry the fit.
    assert!(used.iter().all(|p| *p > PER_RING), "{used:?}");
    let c = fit
        .correction
        .unwrap_or_else(|| panic!("no fit from ring 2: {fit:?}"));
    assert!((c.gain[0] - 1.06).abs() < 0.01, "{c:?}");
    assert!(fit.patches_used >= 4 && fit.patches_used <= 8, "{fit:?}");
    // Three clean patches across both rings: the fit holds (fail-closed).
    let frame = crowd_frame(0.56, 3);
    let fit = fit_correction_regions_checked(&fv(&frame, &cam), &[&view], &raw, &params).unwrap();
    assert!(fit.correction.is_none(), "{fit:?}");
    assert!(fit.no_fit_reason.starts_with("fewer_than_four"), "{fit:?}");
}
