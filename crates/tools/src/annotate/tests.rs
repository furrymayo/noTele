//! Tests of the annotation tool (card M2-02): the file format round trip,
//! the strict reader, validation against the sport, snapping on images with
//! known sub-pixel truth, the HTTP guard, and annotation of a rendered
//! synthetic frame against its ground truth (limit 0.5 px).

use super::check::{FieldIndex, SynthTruth, TRUTH_LIMIT_PX, crossing_xy, stats, validate};
use super::clip::{self, ClipSource};
use super::format::{
    self, Annotations, ClipRef, Feature, FrameAnn, OccluderMask, Placed, SportRef, Spot, Trace,
};
use super::snap::{self, Luma};
use super::{empty_annotations, field_index, load_sport, server, simulate};
use crate::synth::colour::{self, Planar};
use crate::synth::raster::{Scene, Shading, Window, render_frame};
use crate::synth::shot::{Motion, Options, SurfaceChoice, frame_time_s};
use crate::synth::{prepare, truth};
use notele_core::field::{MarkingClass, MarkingGeometry, SurfaceModel};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("notele-annotate-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ncaa() -> (notele_core::sport::SportDefinition, FieldIndex) {
    let (sport, _) = load_sport("ncaa").unwrap();
    let idx = field_index(&sport);
    (sport, idx)
}

/// Card M2-11: the court names load the built-in basketball file with a
/// preset and are recorded as given; the bare file name without a preset
/// is refused by the loader (it has presets), as is an unknown court.
#[test]
fn court_names_load_the_basketball_presets() {
    for (name, length_m) in [
        ("bb-ncaa", 94.0 * 0.3048),
        ("bb-nba", 94.0 * 0.3048),
        ("bb-nfhs", 84.0 * 0.3048),
    ] {
        let (sport, recorded) = load_sport(name).unwrap();
        assert_eq!(recorded, name);
        let field = sport.field_model(SurfaceModel::Flat, 0);
        let ends: Vec<f64> = field
            .markings
            .iter()
            .filter(|m| m.id.starts_with("end_line#"))
            .filter_map(|m| match &m.geometry {
                MarkingGeometry::Stripe { a, .. } => Some(a.x),
                _ => None,
            })
            .collect();
        assert_eq!(ends.len(), 2, "{name}");
        // The 2 in lines lie outside the court: centre lines 1 in beyond
        // each end of the inside dimension.
        let span = (ends[0] - ends[1]).abs() - 0.0508;
        assert!((span - length_m).abs() < 1e-9, "{name}: {span}");
        let idx = field_index(&sport);
        assert!(idx.markings.len() > 10, "{name}");
    }
    assert!(load_sport("basketball").is_err());
    assert!(load_sport("bb-").is_err());
    assert!(load_sport("bb-nowhere").is_err());
}

/// Two line markings that cross (the first line, and the first one not
/// parallel to it), and a short mark.
fn some_ids(idx: &FieldIndex) -> (String, String, String) {
    let lines: Vec<_> = idx
        .markings
        .iter()
        .filter(|m| m.class == MarkingClass::Line)
        .collect();
    let a = lines[0];
    let b = lines
        .iter()
        .find(|m| crossing_xy(&a.stripe.unwrap(), &m.stripe.unwrap()).is_some())
        .unwrap();
    let short = idx
        .markings
        .iter()
        .find(|m| m.class == MarkingClass::ShortMark)
        .unwrap();
    (a.id.clone(), b.id.clone(), short.id.clone())
}

fn sample_annotations(idx: &FieldIndex) -> Annotations {
    let (a, b, short) = some_ids(idx);
    let mut frames = BTreeMap::new();
    frames.insert(
        12,
        FrameAnn {
            spots: vec![
                Spot {
                    feature: Feature::Crossing {
                        a: a.clone(),
                        b: b.clone(),
                    },
                    at: Placed {
                        u: 960.123_456_789_012_3,
                        v: 540.000_000_000_000_1,
                        click_u: 961.5,
                        click_v: 538.25,
                        snapped: true,
                    },
                },
                Spot {
                    feature: Feature::Centre {
                        marking: short.clone(),
                    },
                    at: Placed::at(0.1 + 0.2, 1_079.999_999_999_999_9),
                },
            ],
            traces: vec![Trace {
                marking: a.clone(),
                samples: vec![Placed::at(10.5, 20.25), Placed::at(1e-300, 1.0 / 3.0)],
            }],
            occluders: vec![OccluderMask {
                label: "player".into(),
                vertices: vec![(100.0, 100.0), (140.5, 100.0), (120.0, 180.75)],
            }],
            note: "a note with \"quotes\" and unicode ×".into(),
        },
    );
    frames.insert(
        0,
        FrameAnn {
            note: "gate off: crowd".into(),
            ..FrameAnn::default()
        },
    );
    Annotations {
        clip: ClipRef {
            path: "cam1/wide-001.mov".into(),
            frames: 600,
            width: 1920,
            height: 1080,
            rate_num: 60000,
            rate_den: 1001,
        },
        sport: SportRef {
            id: "football-ncaa".into(),
            preset: "ncaa".into(),
        },
        frames,
    }
}

#[test]
fn format_round_trips_bit_exact_and_deterministic() {
    let (_, idx) = ncaa();
    let a = sample_annotations(&idx);
    let text = format::to_text(&a);
    let back = format::from_text(&text).unwrap();
    assert_eq!(back, a);
    // Bit for bit, not just ==.
    let f = &back.frames[&12];
    assert_eq!(
        f.spots[0].at.u.to_bits(),
        960.123_456_789_012_3_f64.to_bits()
    );
    assert_eq!(f.traces[0].samples[1].u.to_bits(), 1e-300_f64.to_bits());
    assert_eq!(
        f.traces[0].samples[1].v.to_bits(),
        (1.0_f64 / 3.0).to_bits()
    );
    // Deterministic bytes, and a second trip is a fixed point.
    assert_eq!(format::to_text(&back), text);
    assert!(text.ends_with("}\n"));
    // Through a file, atomically.
    let dir = temp_dir("roundtrip");
    let path = dir.join("ann/cam1/wide-001.json");
    format::write(&path, &a).unwrap();
    assert_eq!(format::read(&path).unwrap(), a);
    assert!(!path.with_extension("json.tmp").exists());
    assert!(validate(&a, &idx).is_empty(), "{:?}", validate(&a, &idx));
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn empty_frames_are_not_written() {
    let (_, idx) = ncaa();
    let mut a = sample_annotations(&idx);
    a.frames.insert(5, FrameAnn::default());
    let back = format::from_text(&format::to_text(&a)).unwrap();
    assert!(!back.frames.contains_key(&5));
    assert_eq!(back.frames.len(), 2);
}

fn reject(text: &str, want: &str) {
    match format::from_text(text) {
        Ok(_) => panic!("accepted: {text}"),
        Err(e) => assert!(e.contains(want), "error `{e}` does not mention `{want}`"),
    }
}

#[test]
fn reader_is_strict_and_locates_errors() {
    let (_, idx) = ncaa();
    let good = format::to_text(&sample_annotations(&idx));
    assert!(format::from_text(&good).is_ok());
    reject(
        &good.replacen(
            "\"note\": \"gate off: crowd\"",
            "\"note\": \"gate off: crowd\", \"extra\": 1",
            1,
        ),
        "annotations.frames[0]: unknown key `extra`",
    );
    reject(
        &good.replacen("\"note\"", "\"nite\"", 1),
        "annotations.frames[0]: missing key `note`",
    );
    reject(
        &good.replacen("\"schema_version\": 1", "\"schema_version\": 2", 1),
        "unsupported schema_version 2",
    );
    reject(
        &good.replacen("notele-annotations", "something-else", 1),
        "is not `notele-annotations`",
    );
    reject(
        &good.replacen("\"snapped\": true", "\"snapped\": 1", 1),
        "snapped: expected true or false",
    );
    reject(
        &good.replacen("\"kind\": \"crossing\"", "\"kind\": \"corner\"", 1),
        "unknown point kind `corner`",
    );
    reject(
        &good.replacen("\"width\": 1920", "\"wide\": 1920", 1),
        "annotations.clip: missing key `width`",
    );
    reject(
        &good.replacen("\"frame\": 12", "\"frame\": -1", 1),
        "frame: expected a whole number",
    );
    reject(
        &good.replacen("\"frame\": 12", "\"frame\": 0", 1),
        "frame 0 appears more than once",
    );
    reject(
        &good.replacen("\"u\": 100.0", "\"u\": \"100\"", 1),
        "u: expected a finite number",
    );
    reject("{", "not JSON");
    reject("[]", "annotations: expected an object");
}

#[test]
fn validation_finds_bad_ids_frames_and_bounds() {
    let (_, idx) = ncaa();
    let (a_id, b_id, short) = some_ids(&idx);
    let mut a = sample_annotations(&idx);
    let f = a.frames.get_mut(&12).unwrap();
    f.spots.push(Spot {
        feature: Feature::Crossing {
            a: "no-such-line".into(),
            b: a_id.clone(),
        },
        at: Placed::at(1.0, 1.0),
    });
    // The same crossing again, with the markings swapped.
    f.spots.push(Spot {
        feature: Feature::Crossing {
            a: b_id.clone(),
            b: a_id.clone(),
        },
        at: Placed::at(2.0, 2.0),
    });
    // A line crossing itself.
    f.spots.push(Spot {
        feature: Feature::Crossing {
            a: a_id.clone(),
            b: a_id.clone(),
        },
        at: Placed::at(3.0, 3.0),
    });
    f.traces.push(Trace {
        marking: short.clone(),
        samples: vec![Placed::at(1921.0, 5.0)],
    });
    f.occluders.push(OccluderMask {
        label: "x".into(),
        vertices: vec![(0.0, 0.0), (1.0, 1.0)],
    });
    a.frames.insert(
        600,
        FrameAnn {
            note: "past the end".into(),
            ..FrameAnn::default()
        },
    );
    a.sport.id = "football-nfl".into();
    let p = validate(&a, &idx).join("\n");
    for want in [
        "sport.id `football-nfl` is not the loaded sport",
        "unknown marking id `no-such-line`",
        "annotated more than once on this frame",
        "needs two different markings",
        "is outside the 1920 x 1080 raster",
        "a polygon needs at least 3 vertices",
        "frame 600: the clip has 600 frames",
        "1 sample(s); a line needs at least two samples",
    ] {
        assert!(p.contains(want), "missing `{want}` in:\n{p}");
    }
    // Every stripe crossing with a parallel one has no crossing.
    let lines: Vec<_> = idx
        .markings
        .iter()
        .filter(|m| m.class == MarkingClass::Line)
        .collect();
    let a0 = lines[0];
    let par = lines[1..]
        .iter()
        .find(|m| crossing_xy(&a0.stripe.unwrap(), &m.stripe.unwrap()).is_none())
        .expect("a layout with a line parallel to the first");
    let e = idx
        .feature_xy(&Feature::Crossing {
            a: a0.id.clone(),
            b: par.id.clone(),
        })
        .unwrap_err();
    assert!(e.contains("parallel"), "{e}");
}

#[test]
fn crossings_lie_on_both_centre_lines() {
    let (_, idx) = ncaa();
    let stripes: Vec<_> = idx.markings.iter().filter_map(|m| m.stripe).collect();
    let mut n = 0;
    for (i, s) in stripes.iter().enumerate() {
        for t in &stripes[i + 1..] {
            let Some(x) = crossing_xy(s, t) else { continue };
            for l in [s, t] {
                let d = (l.b.0 - l.a.0, l.b.1 - l.a.1);
                let cross = (x.0 - l.a.0) * d.1 - (x.1 - l.a.1) * d.0;
                assert!(cross.abs() / d.0.hypot(d.1) < 1e-9, "{x:?} is off a line");
            }
            n += 1;
        }
    }
    assert!(n > 100, "only {n} crossings");
}

#[test]
fn frame_lists_parse_and_are_checked() {
    assert_eq!(
        clip::choose_frames(Some("0,30,60-90:15, 30"), 100).unwrap(),
        vec![0, 30, 60, 75, 90]
    );
    assert_eq!(
        clip::choose_frames(None, 600).unwrap(),
        vec![0, 86, 171, 257, 342, 428, 513, 599]
    );
    assert_eq!(clip::choose_frames(None, 3).unwrap(), vec![0, 1, 2]);
    assert!(
        clip::choose_frames(Some("100"), 100)
            .unwrap_err()
            .contains("past the end")
    );
    assert!(clip::choose_frames(Some("9-3"), 100).is_err());
    assert!(clip::choose_frames(Some("1-5:0"), 100).is_err());
    assert!(clip::choose_frames(Some("x"), 100).is_err());
    assert_eq!(clip::select_filter(&[0, 30]), "select=eq(n\\,0)+eq(n\\,30)");
}

#[test]
fn annotation_files_go_next_to_the_manifest() {
    let dir = temp_dir("root");
    let real = dir.join("real");
    std::fs::create_dir_all(real.join("cam1")).unwrap();
    std::fs::write(real.join("MANIFEST.md"), "# manifest\n").unwrap();
    assert_eq!(
        clip::find_root(&real.join("cam1")).as_deref(),
        Some(real.as_path())
    );
    assert_eq!(clip::find_root(&dir), None);
    let c = ClipSource {
        video: real.join("cam1/wide-001.mov"),
        synth_dir: None,
        root: real.clone(),
        rel: "cam1/wide-001.mov".into(),
        width: 1920,
        height: 1080,
        frames: 10,
        rate_num: 60000,
        rate_den: 1001,
    };
    assert_eq!(c.default_out("ann"), real.join("ann/cam1/wide-001.json"));
    let s = ClipSource {
        synth_dir: Some(real.join("SYN-STATIC/clip-a")),
        rel: "SYN-STATIC/clip-a".into(),
        ..c
    };
    assert_eq!(
        s.default_out("ann"),
        real.join("ann/SYN-STATIC/clip-a.json")
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn planar_bytes_and_display_bitmap() {
    let (w, h) = (4u32, 2u32);
    let p = Planar {
        width: w,
        height: h,
        y: vec![64, 940, 64, 940, 502, 502, 502, 502],
        cb: vec![512; 4],
        cr: vec![512; 4],
    };
    let mut bytes = Vec::new();
    for plane in [&p.y, &p.cb, &p.cr] {
        for v in plane.iter() {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
    }
    assert_eq!(clip::planar_from_bytes(&bytes, w, h).unwrap(), p);
    assert!(clip::planar_from_bytes(&bytes[1..], w, h).is_err());
    let bmp = clip::display_bmp(&p);
    let row = 12; // 3 * 4 bytes, already a multiple of 4
    assert_eq!(bmp.len(), 54 + row * 2);
    assert_eq!(&bmp[..2], b"BM");
    // Bottom-up: the first stored row is image row 1 (mid grey), the
    // second is row 0 (black, white, black, white).
    let top = &bmp[54 + row..54 + 2 * row];
    assert_eq!(&top[..6], &[0, 0, 0, 255, 255, 255]);
    let grey = bmp[54];
    assert!((100..140).contains(&grey), "grey {grey}");
    let l = clip::luma_of(&p);
    assert_eq!(l.y[1], 940.0);
}

// ---------------------------------------------------------------------------
// Snapping on images with exact sub-pixel truth
// ---------------------------------------------------------------------------

const BG: f64 = 200.0;
const PAINT: f64 = 800.0;

/// A luma image of an anti-aliased shape: each pixel is the background
/// plus the paint's coverage, by 16 x 16 supersampling, plus deterministic
/// noise of `noise` codes (uniform, zero mean).
fn render(w: usize, h: usize, noise: f64, inside: impl Fn(f64, f64) -> bool) -> Luma {
    render_with(w, h, noise, |u, v| if inside(u, v) { PAINT } else { BG })
}

/// As `render`, for any luma `value` at a point (16 x 16 supersampled).
fn render_with(w: usize, h: usize, noise: f64, value: impl Fn(f64, f64) -> f64) -> Luma {
    let mut y = Vec::with_capacity(w * h);
    let mut state = 0x1234_5678_u64;
    for j in 0..h {
        for i in 0..w {
            let mut c = 0.0;
            for a in 0..16 {
                for b in 0..16 {
                    let u = i as f64 + (f64::from(a) + 0.5) / 16.0;
                    let v = j as f64 + (f64::from(b) + 0.5) / 16.0;
                    c += value(u, v);
                }
            }
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let r = ((state >> 33) as f64 / f64::from(1u32 << 31)) - 0.5;
            y.push((c / 256.0 + noise * 2.0 * r) as f32);
        }
    }
    Luma::new(w, h, y)
}

/// Paint `inside` smeared by a box blur of `len` pixels along `dir`
/// (camera motion during the shutter), centred on the true position.
fn smeared(
    inside: impl Fn(f64, f64) -> bool,
    dir: (f64, f64),
    len: f64,
) -> impl Fn(f64, f64) -> f64 {
    move |u, v| {
        let n = 24;
        let hits = (0..n)
            .filter(|&k| {
                let s = len * ((f64::from(k) + 0.5) / f64::from(n) - 0.5);
                inside(u - s * dir.0, v - s * dir.1)
            })
            .count();
        BG + (PAINT - BG) * hits as f64 / f64::from(n)
    }
}

/// How far a line snap may land from a rendered sharp stripe: the
/// half-maximum pixel-phase bias (largest for stripes along a pixel axis,
/// as several of these are) plus 0.02 px for the noise.
const LINE_TOL_PX: f64 = snap::PHASE_BIAS_PX + 0.02;

/// The same for a crossing of stripes at `d1` and `d2` degrees: each
/// line may be LINE_TOL_PX off, which moves their intersection by up to
/// the sum over the sine of the angle between them.
fn crossing_tol_px(d1: f64, d2: f64) -> f64 {
    2.0 * LINE_TOL_PX / (d1 - d2).to_radians().sin().abs()
}

/// Distance from `q` to the line through `p` with direction angle `deg`.
fn line_dist(q: (f64, f64), p: (f64, f64), deg: f64) -> f64 {
    let (s, c) = deg.to_radians().sin_cos();
    ((q.0 - p.0) * -s + (q.1 - p.1) * c).abs()
}

#[test]
fn snap_line_finds_the_centre_line() {
    let mut worst: f64 = 0.0;
    for (deg, width, centre, click_off) in [
        (0.0, 3.0, (100.3, 80.7), (5.0, 2.5)),
        (90.0, 5.5, (101.45, 80.0), (-3.0, 7.0)),
        (17.0, 2.2, (99.81, 79.13), (4.0, -1.5)),
        (63.5, 8.0, (100.5, 80.5), (-4.0, 2.0)),
        (141.0, 4.0, (100.27, 81.66), (1.5, 2.5)),
        (178.0, 1.6, (100.0, 79.9), (0.0, -2.0)),
    ] {
        let img = render(200, 160, 6.0, |u, v| {
            line_dist((u, v), centre, deg) <= width / 2.0
        });
        let click = (centre.0 + click_off.0, centre.1 + click_off.1);
        let s = snap::snap_line(&img, click, None).unwrap_or_else(|e| panic!("{deg} deg: {e}"));
        let d = line_dist((s.u, s.v), centre, deg);
        worst = worst.max(d);
        assert!(
            d < LINE_TOL_PX,
            "{deg} deg width {width}: {d} px off ({})",
            s.detail
        );
    }
    println!("snap_line worst {worst:.4} px");
}

#[test]
fn snap_line_hint_keeps_the_traced_line_at_a_junction() {
    // A thin line crossing a much brighter-scoring thick one: with the
    // traced direction as hint, the thin one is kept.
    let thin = |u: f64, v: f64| line_dist((u, v), (100.0, 80.0), 10.0) <= 1.5;
    let thick = |u: f64, v: f64| line_dist((u, v), (100.0, 80.0), 95.0) <= 6.0;
    let img = render(200, 160, 0.0, |u, v| thin(u, v) || thick(u, v));
    let click = (130.0, 86.0);
    // Two earlier samples on the thin line, 40 px either side.
    let (c, s) = (10f64.to_radians().cos(), 10f64.to_radians().sin());
    let hint = snap::LineHint {
        a: (100.0 - 40.0 * c, 80.0 - 40.0 * s),
        b: (100.0 + 40.0 * c, 80.0 + 40.0 * s),
    };
    let s = snap::snap_line(&img, click, Some(hint)).unwrap();
    assert!(
        line_dist((s.u, s.v), (100.0, 80.0), 10.0) < LINE_TOL_PX,
        "{}",
        s.detail
    );
}

#[test]
fn snap_crossing_finds_the_intersection() {
    for (d1, d2, w1, w2, x) in [
        (0.0, 90.0, 4.0, 4.0, (100.4, 80.6)),
        (8.0, 71.0, 2.5, 6.0, (99.7, 80.2)),
        (165.0, 30.0, 3.0, 3.0, (100.1, 79.35)),
    ] {
        let img = render(200, 160, 6.0, |u, v| {
            line_dist((u, v), x, d1) <= w1 / 2.0 || line_dist((u, v), x, d2) <= w2 / 2.0
        });
        let s = snap::snap_crossing(&img, (x.0 + 2.5, x.1 - 2.0)).unwrap();
        let e = (s.u - x.0).hypot(s.v - x.1);
        let tol = crossing_tol_px(d1, d2);
        assert!(
            e < tol,
            "{d1}/{d2}: {e} px off, over {tol:.3} ({})",
            s.detail
        );
    }
}

#[test]
fn snap_refuses_a_click_off_the_paint() {
    // A click 8 px from a 3 px line (beyond MAX_MOVE_PX) is refused, not
    // dragged onto whatever paint is nearest.
    let img = render(200, 160, 6.0, |u, v| {
        line_dist((u, v), (100.0, 80.0), 30.0) <= 1.5
    });
    let n = (-(30f64.to_radians().sin()), 30f64.to_radians().cos());
    let e = snap::snap_line(&img, (100.0 + 8.0 * n.0, 80.0 + 8.0 * n.1), None).unwrap_err();
    assert!(e.contains("from the click"), "{e}");
    // ... and 3 px off, it snaps.
    assert!(snap::snap_line(&img, (100.0 + 3.0 * n.0, 80.0 + 3.0 * n.1), None).is_ok());
}

#[test]
fn snap_crossing_handles_a_t_junction() {
    // One line ends at the other (paint stops at the crossing).
    let x = (100.3, 70.8);
    let img = render(200, 160, 4.0, |u, v| {
        line_dist((u, v), x, 0.0) <= 2.0 || (line_dist((u, v), x, 90.0) <= 2.0 && v >= x.1)
    });
    let s = snap::snap_crossing(&img, (102.0, 74.0)).unwrap();
    let e = (s.u - x.0).hypot(s.v - x.1);
    assert!(e < crossing_tol_px(0.0, 90.0), "{e} px off ({})", s.detail);
}

#[test]
fn snap_centre_finds_a_short_mark() {
    for (c, len, wid, deg) in [
        ((60.37, 40.81), 14.0, 3.0, 0.0),
        ((61.0, 39.5), 9.0, 2.0, 70.0),
    ] {
        let (s, k) = f64::to_radians(deg).sin_cos();
        let img = render(120, 80, 5.0, |u, v| {
            let (x, y) = (u - c.0, v - c.1);
            (x * k + y * s).abs() <= len / 2.0 && (-x * s + y * k).abs() <= wid / 2.0
        });
        let r = snap::snap_centre(&img, (c.0 + 2.0, c.1 + 1.0)).unwrap();
        let e = (r.u - c.0).hypot(r.v - c.1);
        assert!(e < 0.05, "{e} px off ({})", r.detail);
    }
}

// Review round 1 of PR #15 (7f76fa5 placed all of these, 0.5-4 px off):
// a snap must refuse rather than place a point it cannot trust.

#[test]
fn snap_line_refuses_a_click_between_near_parallel_stripes() {
    // A 1.4 px line with a 3.4 px stripe (a numeral or region outline)
    // 3 px beside it, parallel or 10 degrees off: a click between them
    // could mean either, so it is refused (7f76fa5 took the nearer
    // stripe). Clicked on the line, away from the other stripe, it snaps.
    let p = (100.3, 80.6);
    for off_deg in [0.0, 10.0] {
        let gap = 0.7 + 3.0 + 1.7; // centre to centre at p
        let q = (p.0, p.1 + gap);
        let img = render(200, 160, 4.0, |u, v| {
            line_dist((u, v), p, 0.0) <= 0.7 || line_dist((u, v), q, off_deg) <= 1.7
        });
        let between = (p.0, p.1 + 2.8);
        match snap::snap_line(&img, between, None) {
            Err(e) => assert!(e.contains("beside"), "{off_deg} deg: {e}"),
            Ok(s) => panic!(
                "{off_deg} deg: placed at ({:.2},{:.2}): {}",
                s.u, s.v, s.detail
            ),
        }
    }
}

#[test]
fn snap_line_refuses_a_stripe_of_the_wrong_width_for_the_trace() {
    // Two samples of a 1.4 px line are placed; a third click lands on a
    // 3.4 px stripe running alongside farther on: refused for its width.
    let img = render(240, 160, 4.0, |u, v| {
        line_dist((u, v), (60.0, 80.0), 0.0) <= 0.7 && u < 120.0
            || line_dist((u, v), (170.0, 84.0), 0.0) <= 1.7 && u > 125.0
    });
    let hint = snap::LineHint {
        a: (40.0, 80.0),
        b: (100.0, 80.0),
    };
    let e = snap::snap_line(&img, (170.0, 83.0), Some(hint)).unwrap_err();
    assert!(e.contains("wide"), "{e}");
}

#[test]
fn snap_line_is_not_pulled_by_a_shade_step_beside_it() {
    // A goal line with end-zone ground of another shade starting at its
    // edge (7f76fa5: 0.5-0.7 px towards the brighter side).
    let p = (100.0, 80.35);
    let deg = 12.0;
    let img = render_with(200, 160, 4.0, |u, v| {
        let (s, c) = f64::to_radians(deg).sin_cos();
        let t = (u - p.0) * -s + (v - p.1) * c;
        if t.abs() <= 0.75 {
            PAINT
        } else if t > 0.75 {
            BG + 120.0
        } else {
            BG
        }
    });
    for off in [-1.5, 1.0] {
        let s = snap::snap_line(&img, (p.0 + 3.0, p.1 + off), None).unwrap();
        let d = line_dist((s.u, s.v), p, deg);
        assert!(d < 0.1, "{off}: {d:.3} px off ({})", s.detail);
    }
}

#[test]
fn snap_refuses_smeared_paint() {
    // Motion blur of 8 px across a 3 x 14 px mark, and of 4 px across a
    // 5 px line: the edges rise over several pixels, and the snap refuses
    // (7f76fa5 placed both). A stripe smeared by more than its own width
    // looks like a wider sharp stripe and is not refused; its centre stays
    // the centre of the motion (docs/DECISIONS.md D-028).
    let c = (60.4, 40.7);
    let mark = move |u: f64, v: f64| (u - c.0).abs() <= 1.5 && (v - c.1).abs() <= 7.0;
    let img = render_with(120, 80, 4.0, smeared(mark, (1.0, 0.0), 8.0));
    let e = snap::snap_centre(&img, (c.0 + 1.0, c.1 + 2.0)).unwrap_err();
    assert!(e.contains("soft"), "{e}");
    let line = |u: f64, v: f64| line_dist((u, v), (100.0, 80.0), 80.0) <= 2.5;
    let img = render_with(200, 160, 4.0, smeared(line, (1.0, 0.0), 4.0));
    let e = snap::snap_line(&img, (101.0, 80.0), None).unwrap_err();
    assert!(e.contains("smeared"), "{e}");
    // Unsmeared, both snap.
    let img = render(120, 80, 4.0, mark);
    assert!(snap::snap_centre(&img, (c.0 + 1.0, c.1 + 2.0)).is_ok());
    let img = render(200, 160, 4.0, line);
    assert!(snap::snap_line(&img, (101.0, 80.0), None).is_ok());
}

#[test]
fn snap_centre_refuses_a_click_off_the_mark() {
    // A click 3.5 px beside a mark's edge (on bare ground) is refused, not
    // moved onto it (7f76fa5 had no reach limit for centres and took any
    // mark within 4 px).
    let c = (60.4, 40.7);
    let img = render(120, 80, 4.0, |u, v| {
        (u - c.0).abs() <= 1.5 && (v - c.1).abs() <= 6.0
    });
    let e = snap::snap_centre(&img, (c.0 + 5.0, c.1)).unwrap_err();
    assert!(e.contains("from the click"), "{e}");
    assert!(snap::snap_centre(&img, (c.0 + 2.5, c.1)).is_ok());
}

#[test]
fn snap_centre_refuses_a_mark_on_uneven_ground() {
    // A hash whose upper part lies on a brighter band (a border stripe
    // wider than the search window): the centroid would be pulled, so it
    // is refused (7f76fa5: 0.52 px off on nfl-static-crown-s103).
    let c = (60.3, 40.6);
    let img = render_with(120, 80, 4.0, |u, v| {
        if (u - c.0).abs() <= 1.5 && (v - c.1).abs() <= 6.0 {
            PAINT
        } else if v < c.1 + 1.0 {
            BG + 0.75 * (PAINT - BG)
        } else {
            BG
        }
    });
    let e = snap::snap_centre(&img, (c.0 + 1.0, c.1 + 2.0)).unwrap_err();
    assert!(e.contains("not even"), "{e}");
}

#[test]
fn snap_centre_refuses_a_tiny_mark() {
    // A far tick 2 x 2 px: too few pixels to centre to a fraction of a
    // pixel (7f76fa5: about 1 px off on such ticks).
    let c = (60.3, 40.6);
    let img = render(120, 80, 4.0, |u, v| {
        (u - c.0).abs() <= 1.0 && (v - c.1).abs() <= 1.0
    });
    let e = snap::snap_centre(&img, (c.0 + 0.5, c.1)).unwrap_err();
    assert!(e.contains("too small"), "{e}");
}

// Review round 2 of PR #15 (4dfc682 placed these, 1.7-21 px off, on frames
// the 8-frame acceptance did not sample).

#[test]
fn snap_centre_refuses_a_mark_joined_to_other_paint() {
    // A 14 x 3 px hash touching a large bright blob at one end, and one
    // crossed off-centre by a long painted line (s303 hash_far#5: the
    // centroid of hash plus paint was 10-22 px from the hash). A click
    // 0.5 px from the hash centre must be refused, whatever the blob's size.
    let c = (150.3, 120.6);
    let hash = move |u: f64, v: f64| (u - c.0).abs() <= 7.0 && (v - c.1).abs() <= 1.5;
    let blob =
        move |u: f64, v: f64| (u - (c.0 + 7.0 + 20.0)).abs() <= 20.0 && (v - c.1).abs() <= 15.0;
    let line = move |u: f64, v: f64| line_dist((u, v), (c.0 + 4.0, c.1), 60.0) <= 1.0;
    let click = (c.0 + 0.3, c.1 + 0.4);
    for (name, img) in [
        (
            "blob",
            render(300, 240, 4.0, move |u, v| hash(u, v) || blob(u, v)),
        ),
        (
            "line",
            render(300, 240, 4.0, move |u, v| hash(u, v) || line(u, v)),
        ),
    ] {
        match snap::snap_centre(&img, click) {
            Err(e) => println!("{name}: refused: {e}"),
            Ok(s) => panic!(
                "{name}: placed {:.2} px from the hash centre: {}",
                (s.u - c.0).hypot(s.v - c.1),
                s.detail
            ),
        }
    }
    // The hash alone still snaps to its centre.
    let img = render(300, 240, 4.0, hash);
    let s = snap::snap_centre(&img, click).unwrap();
    assert!((s.u - c.0).hypot(s.v - c.1) < 0.05, "{}", s.detail);
}

#[test]
fn snap_line_refuses_a_hintless_click_beside_a_thicker_stripe() {
    // The first click on a line (no hint) lands where a thicker stripe
    // runs beside it at a shallow angle, edges touching (s204
    // yard_line#17: a 1.3 px yard line and a 3.4 px outline converging;
    // 4dfc682 fitted the outline and placed the sample 1.7-2.3 px off).
    // Both stripes are within reach of the click, so it could mean either
    // and must be refused. Where the thicker stripe overlaps the line at
    // the click there is one stripe there and nothing local to tell; the
    // trace's second sample catches that (`snap_line_needs_two_samples_
    // that_agree`).
    let p = (100.3, 80.6);
    for (deg, xoff, click) in [
        (10.0, -12.0, (0.0, 1.5)),
        (10.0, -12.0, (0.0, -1.5)),
        (14.0, -6.0, (3.0, 2.0)),
    ] {
        // The thicker stripe crosses the line xoff px from the click.
        let x = (p.0 + xoff, p.1);
        let img = render(200, 160, 4.0, |u, v| {
            line_dist((u, v), p, 0.0) <= 0.7 || line_dist((u, v), x, deg) <= 1.7
        });
        match snap::snap_line(&img, (p.0 + click.0, p.1 + click.1), None) {
            Err(e) => println!("{deg} deg: refused: {e}"),
            Ok(s) => panic!(
                "{deg} deg, click {click:?}: placed {:.2} px from the line: {}",
                line_dist((s.u, s.v), p, 0.0),
                s.detail
            ),
        }
        // Clicked on the line well away from the other stripe, it snaps.
        let s = snap::snap_line(&img, (p.0 + 60.0, p.1 - 1.0), None)
            .unwrap_or_else(|e| panic!("{deg} deg, on the line: {e}"));
        assert!(line_dist((s.u, s.v), p, 0.0) < LINE_TOL_PX, "{}", s.detail);
    }
}

#[test]
fn snap_line_needs_two_samples_that_agree() {
    // A first sample on one of two parallel stripes of the same width,
    // 20 px apart: a second click on the other stripe 160 px on runs
    // 7.1 deg off the chord from the first, and is refused; on the same
    // stripe it snaps. A trace of one sample is not a valid line (D-028).
    let img = render(240, 160, 4.0, |u, v| {
        line_dist((u, v), (100.0, 80.4), 0.0) <= 1.5
            || line_dist((u, v), (100.0, 100.4), 0.0) <= 1.5
    });
    let first = snap::LineHint {
        a: (30.0, 80.4),
        b: (30.0, 80.4),
    };
    let e = snap::snap_line(&img, (190.0, 101.0), Some(first)).unwrap_err();
    assert!(e.contains("off the direction"), "{e}");
    let s = snap::snap_line(&img, (190.0, 81.0), Some(first)).unwrap();
    assert!(
        line_dist((s.u, s.v), (100.0, 80.4), 0.0) < LINE_TOL_PX,
        "{}",
        s.detail
    );
}

/// Review round 3 geometry (nfhs-whip-flat-s203 frames 49-75): an
/// intended 4 px line at `deg` through `P3`, smeared `blur` px
/// horizontally above `split` (camera motion) and sharp below, and a
/// crisp horizontal stripe `2 hw` px wide at `v = hy` crossing it just
/// below the first click (horizontal blur leaves it sharp).
const P3: (f64, f64) = (150.3, 100.4);
fn whip_crossing(deg: f64, hy: f64, hw: f64, blur: f64, split: f64) -> Luma {
    let steep = move |u: f64, v: f64| line_dist((u, v), P3, deg) <= 2.0;
    let sm = smeared(steep, (1.0, 0.0), blur);
    render_with(560, 400, 4.0, move |u, v| {
        let s = if v < split {
            sm(u, v)
        } else if steep(u, v) {
            PAINT
        } else {
            BG
        };
        let h = if (v - hy).abs() <= hw { PAINT } else { BG };
        s.max(h)
    })
}
/// The point of the line at `deg` through `P3` at image row `v`.
fn on_p3(deg: f64, v: f64) -> (f64, f64) {
    (P3.0 + (v - P3.1) / deg.to_radians().tan(), v)
}
const WHIP_CASES: [(f64, f64, f64, f64, f64); 5] = [
    // (deg, hy, half width, blur, split)
    (40.0, 103.4, 1.3, 40.0, 200.0),
    (40.0, 102.4, 1.3, 40.0, 200.0),
    (40.0, 103.4, 1.3, 30.0, 180.0),
    (40.0, 104.4, 1.3, 40.0, 200.0),
    (70.0, 103.4, 2.5, 40.0, 200.0),
];

#[test]
fn snap_line_refuses_a_crisp_stripe_across_a_smeared_line() {
    // R1: a hintless click on a smeared line where a crisp stripe at
    // another angle crosses it. e85596a placed the crisp stripe's centre
    // (1.2 to 2.8 px off the line, every gate passing): the smeared line
    // is too weak for the junction check. The smeared paint raises the
    // ground beside the crisp stripe at the click, so it is refused.
    for (deg, hy, hw, blur, split) in WHIP_CASES {
        let img = whip_crossing(deg, hy, hw, blur, split);
        match snap::snap_line(&img, (150.8, 101.0), None) {
            Err(e) => println!("{deg} deg, stripe at {hy}: refused: {e}"),
            Ok(s) => panic!(
                "{deg} deg, stripe at {hy}: placed {:.2} px off the line: {}",
                line_dist((s.u, s.v), P3, deg),
                s.detail
            ),
        }
        // The same crisp stripe on its own, clicked: placed.
        let alone = render(560, 400, 4.0, |_, v| (v - hy).abs() <= hw);
        let s = snap::snap_line(&alone, (150.8, 101.0), None)
            .unwrap_or_else(|e| panic!("{deg} deg, stripe alone: {e}"));
        assert!((s.v - hy).abs() < LINE_TOL_PX, "{}", s.detail);
    }
}

#[test]
fn a_trace_on_a_smeared_line_keeps_no_sample_off_it() {
    // R2, as the page does it: a first (hintless) click on the smeared
    // part beside the crisp crossing stripe, then a second click on the
    // sharp part 220 px on, hinted by the first. e85596a placed both and
    // kept the trace with its first sample 1.2 to 2.8 px off the line.
    // Whatever is refused, a trace of two samples must not be kept with
    // a sample over 0.5 px off.
    for (deg, hy, hw, blur, split) in WHIP_CASES {
        let img = whip_crossing(deg, hy, hw, blur, split);
        let Ok(s1) = snap::snap_line(&img, (150.8, 101.0), None) else {
            continue;
        };
        let q = on_p3(deg, 320.0);
        let hint = snap::LineHint {
            a: (s1.u, s1.v),
            b: (s1.u, s1.v),
        };
        if let Ok(s2) = snap::snap_line(&img, (q.0 + 0.4, q.1 + 0.3), Some(hint)) {
            for s in [&s1, &s2] {
                let e = line_dist((s.u, s.v), P3, deg);
                assert!(
                    e <= 0.5,
                    "{deg} deg, stripe at {hy}: trace kept with a sample {e:.2} px off: {} / {}",
                    s1.detail,
                    s2.detail
                );
            }
        }
    }
}

#[test]
fn snap_line_checks_an_earlier_sample_both_ways() {
    // R2 without R1: the earlier sample is given where e85596a placed it
    // (on the crisp crossing stripe, off the smeared line), and a second
    // click on the sharp part of the line must be refused. e85596a
    // compared only the new stripe's direction with the chord (4 deg),
    // which a sample 1-3 px off at the end of a 260 px chord passes.
    for (deg, hy, hw, blur, split) in WHIP_CASES {
        let img = whip_crossing(deg, hy, hw, blur, split);
        // Where a hintless snap at (150.8, 101.0) lands on the crisp stripe.
        let e = (150.8, hy);
        let off = line_dist(e, P3, deg);
        assert!(off > 0.5, "{off}");
        let hint = snap::LineHint { a: e, b: e };
        let q = on_p3(deg, 320.0);
        match snap::snap_line(&img, (q.0 + 0.4, q.1 + 0.3), Some(hint)) {
            Err(m) => println!("{deg} deg, earlier sample {off:.2} px off: refused: {m}"),
            Ok(s) => panic!(
                "{deg} deg: earlier sample {off:.2} px off the line, second placed: {}",
                s.detail
            ),
        }
    }
    // A stripe that steps 6 px sideways in a 20 px gap (two pieces of
    // paint, as a sample on a neighbouring parallel stripe gives): an
    // earlier sample on one piece and a new one on the other 300 px on
    // are 1.1 deg off the chord, inside the direction tolerance, but the
    // stripe cannot be followed from one to the other.
    let img = render(400, 160, 4.0, |u, v| {
        line_dist((u, v), (100.0, 70.4), 0.0) <= 1.5 && u < 180.0
            || line_dist((u, v), (300.0, 76.4), 0.0) <= 1.5 && u > 200.0
    });
    let hint = snap::LineHint {
        a: (40.0, 70.4),
        b: (40.0, 70.4),
    };
    let e = snap::snap_line(&img, (340.0, 76.8), Some(hint)).unwrap_err();
    assert!(e.contains("cannot be followed"), "{e}");
    // An earlier sample 0.6 px off the centre of an otherwise clean
    // stripe: the new sample on it is refused (sub-pixel, both ways).
    let img = render(400, 160, 4.0, |u, v| {
        line_dist((u, v), (200.0, 70.4), 0.0) <= 1.5
    });
    let off = snap::LineHint {
        a: (40.0, 71.0),
        b: (40.0, 71.0),
    };
    let e = snap::snap_line(&img, (340.0, 70.8), Some(off)).unwrap_err();
    assert!(e.contains("off the centre"), "{e}");
    let s = snap::snap_line(&img, (340.0, 70.8), Some(hint)).unwrap();
    assert!((s.v - 70.4).abs() < LINE_TOL_PX, "{}", s.detail);
    // A gently curved line (constant curvature, 2.4 px of sagitta over
    // the 300 px chord) is not refused for its bend.
    let rad = 4700.0;
    let ctr = (200.0, 70.4 + rad);
    let img = render(400, 160, 4.0, |u, v| {
        ((u - ctr.0).hypot(v - ctr.1) - rad).abs() <= 1.5
    });
    let on_arc = |u: f64| (u, ctr.1 - (rad * rad - (u - ctr.0).powi(2)).sqrt());
    let a = on_arc(50.0);
    let hint = snap::LineHint { a, b: a };
    let b = on_arc(350.0);
    let s = snap::snap_line(&img, (b.0, b.1 + 1.0), Some(hint))
        .unwrap_or_else(|e| panic!("curved line: {e}"));
    let err = (s.u - ctr.0).hypot(s.v - ctr.1) - rad;
    assert!(err.abs() < LINE_TOL_PX, "{err} {}", s.detail);
}

#[test]
fn snap_fails_cleanly_on_a_blank_frame() {
    let img = render(120, 80, 6.0, |_, _| false);
    assert!(snap::snap_line(&img, (60.0, 40.0), None).is_err());
    assert!(snap::snap_crossing(&img, (60.0, 40.0)).is_err());
    assert!(snap::snap_centre(&img, (60.0, 40.0)).is_err());
    // A single line has no crossing.
    let one = render(120, 80, 0.0, |u, v| {
        line_dist((u, v), (60.0, 40.0), 30.0) <= 2.0
    });
    assert!(snap::snap_crossing(&one, (60.0, 40.0)).is_err());
    // Clicks off the raster do not panic.
    assert!(snap::snap_line(&img, (-50.0, 900.0), None).is_err());
}

// ---------------------------------------------------------------------------
// Ground truth: a rendered synthetic frame
// ---------------------------------------------------------------------------

/// docs/PLAN.md M2-02: annotation of a synthetic frame reproduces ground
/// truth within 0.5 px. The frame is rendered in-process by the M1-04
/// generator (noise, shadows and blur on), annotated by simulated clicks
/// 3 px off the truth through snap and the file format, and every position
/// is measured against the true camera.
#[test]
fn synthetic_frame_annotation_reproduces_ground_truth() {
    let (sport, idx) = ncaa();
    let mut all = Vec::new();
    let mut bad = Vec::new();
    for (seed, surface) in [
        (11u64, SurfaceChoice::Flat),
        (12, SurfaceChoice::Crown(None)),
    ] {
        let opts = Options {
            motion: Motion::Static,
            occluders: 0,
            surface,
            ..Options::default()
        };
        let (spec, field) = prepare(&sport, seed, 1, &opts);
        let scene = Scene::new(&spec, &field);
        let window = Window::full(spec.raster);
        let full = render_frame(&scene, 0, Shading::Full, window, 0).unwrap();
        let clean = render_frame(&scene, 0, Shading::Clean, window, 0).unwrap();
        let planar = colour::to_planar(
            &full.rgb,
            spec.raster.width,
            spec.raster.height,
            Some((spec.seed, 0, &spec.noise)),
        );
        let vis: BTreeMap<String, f64> = truth::visibility(&scene, &clean, &full.matte)
            .into_iter()
            .map(|v| {
                (
                    v.id,
                    if v.coverage_px > 0.0 {
                        v.visible_px / v.coverage_px
                    } else {
                        0.0
                    },
                )
            })
            .collect();
        let cam = spec.camera_at(frame_time_s(0));
        let t = SynthTruth::from_parts("ncaa", spec.surface.clone(), vec![cam], vec![vis]);
        let c = ClipSource {
            video: PathBuf::from("clip.mov"),
            synth_dir: None,
            root: PathBuf::from("."),
            rel: format!("seed-{seed}"),
            width: spec.raster.width,
            height: spec.raster.height,
            frames: 1,
            rate_num: 60000,
            rate_den: 1001,
        };
        let base = empty_annotations(&c, &sport, "ncaa");
        let (a, counts) = simulate::simulate(
            &c,
            &t,
            &idx,
            base,
            &[0],
            &[clip::luma_of(&planar)],
            3.0,
            seed,
        );
        let refused = counts.snap_failures.len();
        println!(
            "seed {seed}: {} features, {refused} refused: {:?}",
            counts.features, counts.snap_failures
        );
        assert!(
            refused as f64 <= super::MAX_REFUSED_FRACTION * counts.features as f64,
            "seed {seed}: {refused} of {} refused",
            counts.features
        );
        assert!(
            counts.features - refused >= 10,
            "seed {seed}: only {} placed",
            counts.features - refused
        );
        assert!(validate(&a, &idx).is_empty());
        let back = format::from_text(&format::to_text(&a)).unwrap();
        let (misses, errors) = t.compare(&back, &idx);
        assert!(errors.is_empty(), "{errors:?}");
        for m in &misses {
            if m.error_px > 0.3 {
                println!(
                    "seed {seed} frame {}: {} is {:.3} px off",
                    m.frame, m.what, m.error_px
                );
            }
            if m.error_px > TRUTH_LIMIT_PX {
                bad.push(format!(
                    "seed {seed} frame {}: {} is {:.3} px off",
                    m.frame, m.what, m.error_px
                ));
            }
        }
        all.extend(misses.iter().map(|m| m.error_px));
    }
    let s = stats(&all);
    println!(
        "ground truth: {} positions, max {:.3} px, rms {:.3} px, p95 {:.3} px",
        s.count, s.max, s.rms, s.p95
    );
    assert!(
        bad.is_empty(),
        "over {TRUTH_LIMIT_PX} px:\n{}",
        bad.join("\n")
    );
}

// ---------------------------------------------------------------------------
// The local server
// ---------------------------------------------------------------------------

fn http(port: u16, req: &str) -> String {
    let mut s = std::net::TcpStream::connect((std::net::Ipv4Addr::LOCALHOST, port)).unwrap();
    s.write_all(req.as_bytes()).unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn server_serves_the_page_and_refuses_foreign_requests() {
    let (sport, idx) = ncaa();
    let dir = temp_dir("server");
    let (a_id, b_id, _) = some_ids(&idx);
    let c = ClipSource {
        video: dir.join("clip.mov"),
        synth_dir: None,
        root: dir.clone(),
        rel: "clip.mov".into(),
        width: 200,
        height: 160,
        frames: 3,
        rate_num: 60000,
        rate_den: 1001,
    };
    let ann = empty_annotations(&c, &sport, "ncaa");
    let x = (100.4, 80.6);
    let img = render(200, 160, 0.0, |u, v| {
        line_dist((u, v), x, 0.0) <= 2.0 || line_dist((u, v), x, 90.0) <= 2.0
    });
    let out = dir.join("ann/clip.json");
    let session = server::Session {
        clip: c,
        idx,
        out: out.clone(),
        frames: vec![1],
        luma: BTreeMap::from([(1, img)]),
        bmp: BTreeMap::from([(1, b"BMfake".to_vec())]),
        ann: ann.clone(),
    };
    let listener = server::bind(0).unwrap();
    let port = listener.local_addr().unwrap().port();
    let th = std::thread::spawn(move || server::serve(session, listener));
    let host = format!("Host: localhost:{port}\r\n");

    let page = http(port, &format!("GET / HTTP/1.1\r\n{host}\r\n"));
    assert!(page.starts_with("HTTP/1.1 200") && page.contains("noTele annotate"));
    let evil = http(
        port,
        "GET /api/session HTTP/1.1\r\nHost: attacker.example:80\r\n\r\n",
    );
    assert!(evil.starts_with("HTTP/1.1 403"), "{evil}");
    let form = http(
        port,
        &format!(
            "POST /api/quit HTTP/1.1\r\n{host}Content-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}"
        ),
    );
    assert!(form.starts_with("HTTP/1.1 415"), "{form}");
    let bmp = http(port, &format!("GET /frame/1.bmp HTTP/1.1\r\n{host}\r\n"));
    assert!(bmp.contains("image/bmp") && bmp.ends_with("BMfake"));
    assert!(
        http(port, &format!("GET /frame/2.bmp HTTP/1.1\r\n{host}\r\n")).starts_with("HTTP/1.1 404")
    );

    let post = |path: &str, body: &str| {
        http(
            port,
            &format!(
                "POST {path} HTTP/1.1\r\n{host}Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            ),
        )
    };
    let snapped = post(
        "/api/snap",
        r#"{"frame":1,"kind":"crossing","u":102.0,"v":79.0}"#,
    );
    let v: serde_json::Value =
        serde_json::from_str(snapped.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    let e = (v["u"].as_f64().unwrap() - x.0).hypot(v["v"].as_f64().unwrap() - x.1);
    assert!(e < crossing_tol_px(0.0, 90.0), "{e} px off");

    // An invalid save is refused and writes nothing; a valid one is written.
    let mut bad = ann.clone();
    bad.frames.insert(
        1,
        FrameAnn {
            spots: vec![Spot {
                feature: Feature::Centre {
                    marking: "no-such".into(),
                },
                at: Placed::at(1.0, 1.0),
            }],
            ..FrameAnn::default()
        },
    );
    let r = post("/api/save", &format::to_json(&bad).to_string());
    assert!(
        r.contains("\"ok\":false") && r.contains("unknown marking id"),
        "{r}"
    );
    assert!(!out.exists());
    let mut good = ann.clone();
    good.frames.insert(
        1,
        FrameAnn {
            spots: vec![Spot {
                feature: Feature::Crossing { a: a_id, b: b_id },
                at: Placed::at(100.4, 80.6),
            }],
            ..FrameAnn::default()
        },
    );
    let r = post("/api/save", &format::to_json(&good).to_string());
    assert!(r.contains("\"ok\":true"), "{r}");
    assert_eq!(format::read(&out).unwrap(), good);

    assert!(post("/api/quit", "{}").contains("\"ok\":true"));
    th.join().unwrap().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}
