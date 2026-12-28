//! D-060: sensor patches are flat plate stations only, chosen at capture
//! from a 64-station ring and re-derived at load. D-063 moved the inner ring
//! to 0.45 m and halved its share to 8 (the fixture camera does not see
//! ring 2, so every patch here is ring 1). The oracle here (station
//! positions, texel sets, MAD) is written independently of `capture.rs`.
use super::*;

const STATIONS: usize = 64;
const TAU: f64 = 6.0;
/// D-063 (a): ring 1 offset; D-063 (c): 8 targets per ring.
const OFFSET: f64 = 0.45;
const PER_RING: usize = 8;

fn ring() -> [f64; 4] {
    let g = region().graphic;
    [g[0] - OFFSET, g[1] + OFFSET, g[2] - OFFSET, g[3] + OFFSET]
}
fn station(k: usize) -> [f64; 2] {
    let r = ring();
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
fn square(k: usize) -> SensorPatch {
    SensorPatch {
        centre: station(k),
        size_m: PATCH_M,
        ring: 1,
        station: k,
    }
}
/// Texel indices whose cell overlaps the square (the validity texel set).
fn texels(p: &Plate, s: &SensorPatch) -> Vec<usize> {
    let half = s.size_m / 2.0;
    let r = p.region.region;
    let lo = |c: f64, o: f64| ((c - half - o) / TEXEL_M).floor().max(0.0) as usize;
    let hi = |c: f64, o: f64, n: u32| ((c + half - o) / TEXEL_M).ceil().min(f64::from(n)) as usize;
    let (x0, x1) = (lo(s.centre[0], r[0]), hi(s.centre[0], r[0], p.width));
    let (y0, y1) = (lo(s.centre[1], r[2]), hi(s.centre[1], r[2], p.height));
    let mut out = Vec::new();
    for j in y0..y1 {
        for i in x0..x1 {
            out.push(j * p.width as usize + i);
        }
    }
    out
}
fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    }
}
fn mad(p: &Plate, s: &SensorPatch) -> [f64; 3] {
    let idx = texels(p, s);
    [&p.y, &p.cb, &p.cr].map(|plane| {
        let v: Vec<f64> = idx.iter().map(|i| f64::from(plane[*i])).collect();
        let m = median(v.clone());
        median(v.iter().map(|x| (x - m).abs()).collect())
    })
}
fn overlap(a: &SensorPatch, b: &SensorPatch) -> bool {
    (a.centre[0] - b.centre[0]).abs() < PATCH_M && (a.centre[1] - b.centre[1]).abs() < PATCH_M
}
/// The captured fixture with every valid texel set to one flat colour.
fn flat() -> Plate {
    let mut p = captured();
    for (plane, v) in [(&mut p.y, 600.0), (&mut p.cb, 500.0), (&mut p.cr, 520.0)] {
        plane.iter_mut().for_each(|x| *x = v);
    }
    p
}
/// Three-level Y texture of amplitude `a` on the texels of `s`: median
/// unchanged, MAD exactly `a` (thirds at -a, 0, +a).
fn texture(p: &mut Plate, s: &SensorPatch, a: f32) {
    let w = p.width as usize;
    for i in texels(p, s) {
        let level = ((i % w + i / w) % 3) as f32 - 1.0;
        p.y[i] += a * level;
    }
}
fn assert_close(chosen: &[SensorPatch], expected: &[SensorPatch]) {
    assert_eq!(chosen.len(), expected.len(), "{chosen:?}");
    for (c, e) in chosen.iter().zip(expected) {
        assert_eq!((c.ring, c.station, c.size_m), (e.ring, e.station, e.size_m));
        assert!(
            (c.centre[0] - e.centre[0]).abs() < 1e-9 && (c.centre[1] - e.centre[1]).abs() < 1e-9,
            "{c:?} vs {e:?}"
        );
    }
}

#[test]
fn d060_textured_stations_are_not_lighting_evidence() {
    // Base fixture (smooth gradient) with a 20-code texture on the whole
    // bottom edge of the ring: no chosen patch may sit there.
    let mut p = captured();
    let r = ring();
    let w = p.width as usize;
    for i in 0..p.y.len() {
        let xy = p.region.centre((i % w) as u32, (i / w) as u32);
        if xy[1] < r[2] + 0.1 {
            p.y[i] += 20.0 * (((i % w + i / w) % 3) as f32 - 1.0);
        }
    }
    let chosen = choose_patches(&p);
    assert_eq!(chosen.len(), PER_RING, "{chosen:?}");
    for s in &chosen {
        let m = mad(&p, s);
        assert!(
            m.iter().all(|v| *v <= TAU),
            "patch {:?} texture {m:?}",
            s.centre
        );
    }
    for (i, a) in chosen.iter().enumerate() {
        for b in &chosen[i + 1..] {
            assert!(!overlap(a, b), "{a:?} overlaps {b:?}");
        }
    }
}

#[test]
fn d060_texture_threshold_is_six_codes_inclusive() {
    for (a, admitted) in [(6.0f32, true), (6.01, false)] {
        let mut p = flat();
        texture(&mut p, &square(0), a);
        let m = mad(&p, &square(0));
        assert!((m[0] - f64::from(a)).abs() < 1e-3, "{m:?}");
        let chosen = choose_patches(&p);
        assert_eq!(
            chosen.iter().any(|s| s.ring == 1 && s.station == 0),
            admitted,
            "amplitude {a}: {chosen:?}"
        );
    }
}

#[test]
fn d060_stations_are_a_dense_ring_nearest_to_the_targets() {
    let p = flat();
    let expected: Vec<_> = (0..PER_RING).map(|j| square(8 * j)).collect();
    assert_close(&choose_patches(&p), &expected);
    // Station 0 textured: target 0 moves to its nearest flat station
    // (1 and 63 tie at one step; the lower index wins), the rest stay.
    let mut p = flat();
    texture(&mut p, &square(0), 20.0);
    let mut expected: Vec<_> = (1..PER_RING).map(|j| square(8 * j)).collect();
    expected.insert(0, square(1));
    let chosen = choose_patches(&p);
    assert_close(&chosen, &expected);
    for (i, a) in chosen.iter().enumerate() {
        for b in &chosen[i + 1..] {
            assert!(!overlap(a, b), "{a:?} overlaps {b:?}");
        }
    }
}

#[test]
fn d060_load_refuses_a_stale_patch_selection() {
    // One stored patch removed.
    let p = captured();
    let bytes = p.data_bytes();
    let hash = "c".repeat(64);
    let header = p.header_toml("floor.bin", &hash).unwrap();
    let cut = header.rfind("\n[[patch]]\n").unwrap();
    let err = Plate::parse(&header[..cut + 1], &bytes).unwrap_err();
    assert!(
        err.to_string().contains("patch") && err.to_string().contains("stale"),
        "{err}"
    );
    // A plate stored with fixed stations over a textured one.
    let mut p = flat();
    texture(&mut p, &square(0), 20.0);
    p.patches = (0..PER_RING).map(|j| square(8 * j)).collect();
    let header = p.header_toml("floor.bin", &hash).unwrap();
    let err = Plate::parse(&header, &p.data_bytes()).unwrap_err();
    assert!(err.to_string().contains("stale"), "{err}");
}

#[test]
fn d060_station_report_counts_invalid_textured_and_admitted() {
    let p = flat();
    let [r, outer] = p.station_report();
    assert_eq!(
        (r.ring, r.stations, r.textured, r.max_textured_mad),
        (1, STATIONS, 0, 0.0)
    );
    assert_eq!(r.invalid + r.admitted, STATIONS);
    // The fixture camera never sees ring 2: all 64 tiles invalid.
    assert_eq!(
        (outer.ring, outer.invalid, outer.admitted),
        (2, STATIONS, 0)
    );
    let mut q = flat();
    texture(&mut q, &square(0), 20.0);
    texture(&mut q, &square(32), 9.0);
    let [s, _] = q.station_report();
    // Stations 0 and 32 are textured; their neighbours (0.10 m away, so
    // abutting, D-063 (a)) see at most one shared texel column and stay flat.
    assert_eq!(s.textured, 2, "{s:?}");
    assert_eq!(s.max_textured_mad, 20.0);
    assert_eq!(s.admitted, r.admitted - 2);
    assert_eq!(s.invalid, r.invalid);
}
