//! Tests of the annotation tool (card M2-02): the file format round trip,
//! the strict reader, validation against the sport, snapping on images with
//! known sub-pixel truth, the HTTP guard, and annotation of a rendered
//! synthetic frame against its ground truth (limit 0.5 px).

use super::check::{
    CentreLine, FieldIndex, MIN_ARC_CROSSING_DEG, Stripe, SynthTruth, TRUTH_LIMIT_PX, crossing_xy,
    meetings, stats, validate,
};
use super::clip::{self, ClipSource};
use super::format::{
    self, Annotations, ClipRef, Feature, FrameAnn, OccluderMask, Placed, SportRef, Spot, Trace,
};
use super::snap::{self, Luma};
use super::{empty_annotations, field_index, load_sport, server, simulate, sport_ref};
use crate::synth::colour::{self, Planar};
use crate::synth::court::FloorKind;
use crate::synth::raster::{Scene, Shading, Window, render_frame};
use crate::synth::shot::{Motion, Options, ShotSpec, SurfaceChoice, frame_time_s};
use crate::synth::{prepare, truth};
use notele_core::field::{ArcBand, MarkingClass, MarkingGeometry, SurfaceModel};
use notele_core::geometry::SurfacePoint;
use notele_core::sport::SportDefinition;
use std::collections::BTreeMap;
use std::f64::consts::{FRAC_PI_2, PI, TAU};
use std::io::{Read, Write};
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("notele-annotate-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn simulate_shot_option_round_trips_on_every_frame() {
    let (_, idx) = ncaa();
    let dir = temp_dir("simulate-shot");
    for name in ["locked", "moving"] {
        let args = ["--shot", name].map(str::to_owned);
        let o = super::parse(&args).unwrap();
        let mut a = sample_annotations(&idx);
        let expected_frames = a.frames.len() + 1;
        a.frames.insert(13, FrameAnn::default());
        simulate::set_shot(&mut a, o.shot);
        let path = dir.join(format!("{name}.json"));
        format::write(&path, &a).unwrap();
        let back = format::read(&path).unwrap();
        assert_eq!(back, a);
        assert_eq!(back.frames.len(), expected_frames);
        assert!(
            back.frames
                .values()
                .all(|f| f.shot == format::Shot::parse(name))
        );
    }
    assert!(super::parse(&["--shot".into(), "unknown".into()]).is_err());
    assert!(super::parse(&["--shot".into()]).is_err());
    std::fs::remove_dir_all(dir).unwrap();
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
            curves: Vec::new(),
            spots: vec![
                Spot {
                    feature: Feature::Crossing {
                        a: a.clone(),
                        b: b.clone(),
                        which: None,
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
            reflections: vec![OccluderMask {
                label: "light".into(),
                vertices: vec![
                    (300.0, 300.0),
                    (340.5, 300.0),
                    (320.0, 380.75),
                    (301.0, 350.0),
                ],
            }],
            shot: Some(format::Shot::Locked),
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
        schema_version: format::SCHEMA_VERSION,
        clip: ClipRef {
            path: "cam1/wide-001.mov".into(),
            frames: 600,
            width: 1920,
            height: 1080,
            rate_num: 60000,
            rate_den: 1001,
            sha256: "a".repeat(64),
        },
        sport: SportRef {
            id: "football-ncaa".into(),
            preset: "ncaa".into(),
            params: BTreeMap::new(),
            field_digest: super::check::field_digest(
                &load_sport("ncaa")
                    .unwrap()
                    .0
                    .field_model(SurfaceModel::Flat, 0),
            ),
        },
        split: None,
        frames,
    }
}

#[test]
fn marking_bias_is_one_offset_per_marking_shared_by_every_frame() {
    let (_, idx) = ncaa();
    let base = sample_annotations(&idx);
    let mut a = base.clone();
    simulate::add_marking_bias(&mut a, 1.0, 7);
    let mut b = base.clone();
    simulate::add_marking_bias(&mut b, 1.0, 7);
    assert_eq!(a, b, "same bias seed, same file");
    let mut c = base.clone();
    simulate::add_marking_bias(&mut c, 1.0, 8);
    assert_ne!(a, c, "another bias seed, another bias");
    // Every sample of one trace moves by the same vector.
    let mut moved = Vec::new();
    for (n, fa) in &a.frames {
        for (t, t0) in fa.traces.iter().zip(&base.frames[n].traces) {
            for (p, p0) in t.samples.iter().zip(&t0.samples) {
                moved.push((t.marking.clone(), p.u - p0.u, p.v - p0.v));
            }
        }
    }
    assert!(!moved.is_empty());
    for (m, du, dv) in &moved {
        let first = moved.iter().find(|x| &x.0 == m).unwrap();
        assert!((du - first.1).abs() < 1e-9 && (dv - first.2).abs() < 1e-9);
        assert!(du.abs() + dv.abs() > 0.0);
    }
    let mut z = base.clone();
    simulate::add_marking_bias(&mut z, 0.0, 7);
    assert_eq!(z, base, "zero bias changes nothing");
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
        &good.replacen("\"schema_version\": 2", "\"schema_version\": 3", 1),
        "unsupported schema_version 3",
    );
    // Version 2 identity and the new keys are strict too.
    reject(
        &good.replacen("\"sha256\": \"aaaa", "\"sha256\": \"AAAA", 1),
        "annotations.clip.sha256: expected 64 lowercase hex digits",
    );
    reject(
        &good.replacen("\"params\": {}", "\"params\": {\"x\": \"1\"}", 1),
        "annotations.sport.params.x: expected a finite number",
    );
    reject(
        &good.replacen("\"shot\": \"locked\"", "\"shot\": \"still\"", 1),
        "shot: `still` is not locked or moving",
    );
    reject(
        &good.replacen(
            "\"schema_version\": 2",
            "\"schema_version\": 2, \"split\": \"test\"",
            1,
        ),
        "annotations.split: `test` is not tuning or held-out",
    );
    reject(
        &good.replacen("\"reflections\": [", "\"reflectionz\": [", 1),
        "missing key `reflections`",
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
            which: None,
        },
        at: Placed::at(1.0, 1.0),
    });
    // The same crossing again, with the markings swapped.
    f.spots.push(Spot {
        feature: Feature::Crossing {
            a: b_id.clone(),
            b: a_id.clone(),
            which: None,
        },
        at: Placed::at(2.0, 2.0),
    });
    // A line crossing itself.
    f.spots.push(Spot {
        feature: Feature::Crossing {
            a: a_id.clone(),
            b: a_id.clone(),
            which: None,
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
            which: None,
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
fn a_contiguous_run_of_frames_is_one_select_term() {
    let r = clip::select_runs(&[3, 4, 5, 6, 9, 11, 12]);
    let terms: Vec<&str> = r.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(
        terms,
        ["between(n\\,3\\,6)", "eq(n\\,9)", "between(n\\,11\\,12)"]
    );
    assert_eq!(r[0].1, vec![3, 4, 5, 6]);
    assert_eq!(r[2].1, vec![11, 12]);
    // A 1 200-frame hold is one term (FFmpeg refuses above about a hundred).
    let hold: Vec<u32> = (100..1300).collect();
    assert_eq!(clip::select_runs(&hold).len(), 1);
    assert!(clip::select_runs(&[]).is_empty());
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
        sha256: "0".repeat(64),
        notes: Vec::new(),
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
        let s =
            snap::snap_line(&img, click, None, false).unwrap_or_else(|e| panic!("{deg} deg: {e}"));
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
    let s = snap::snap_line(&img, click, Some(hint), false).unwrap();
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
        let s = snap::snap_crossing(&img, (x.0 + 2.5, x.1 - 2.0), false).unwrap();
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
    let e = snap::snap_line(&img, (100.0 + 8.0 * n.0, 80.0 + 8.0 * n.1), None, false).unwrap_err();
    assert!(e.contains("from the click"), "{e}");
    // ... and 3 px off, it snaps.
    assert!(snap::snap_line(&img, (100.0 + 3.0 * n.0, 80.0 + 3.0 * n.1), None, false).is_ok());
}

#[test]
fn snap_crossing_handles_a_t_junction() {
    // One line ends at the other (paint stops at the crossing).
    let x = (100.3, 70.8);
    let img = render(200, 160, 4.0, |u, v| {
        line_dist((u, v), x, 0.0) <= 2.0 || (line_dist((u, v), x, 90.0) <= 2.0 && v >= x.1)
    });
    let s = snap::snap_crossing(&img, (102.0, 74.0), false).unwrap();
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
        match snap::snap_line(&img, between, None, false) {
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
    let e = snap::snap_line(&img, (170.0, 83.0), Some(hint), false).unwrap_err();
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
        let s = snap::snap_line(&img, (p.0 + 3.0, p.1 + off), None, false).unwrap();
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
    let e = snap::snap_line(&img, (101.0, 80.0), None, false).unwrap_err();
    assert!(e.contains("smeared"), "{e}");
    // Unsmeared, both snap.
    let img = render(120, 80, 4.0, mark);
    assert!(snap::snap_centre(&img, (c.0 + 1.0, c.1 + 2.0)).is_ok());
    let img = render(200, 160, 4.0, line);
    assert!(snap::snap_line(&img, (101.0, 80.0), None, false).is_ok());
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
        match snap::snap_line(&img, (p.0 + click.0, p.1 + click.1), None, false) {
            Err(e) => println!("{deg} deg: refused: {e}"),
            Ok(s) => panic!(
                "{deg} deg, click {click:?}: placed {:.2} px from the line: {}",
                line_dist((s.u, s.v), p, 0.0),
                s.detail
            ),
        }
        // Clicked on the line well away from the other stripe, it snaps.
        let s = snap::snap_line(&img, (p.0 + 60.0, p.1 - 1.0), None, false)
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
    let e = snap::snap_line(&img, (190.0, 101.0), Some(first), false).unwrap_err();
    assert!(e.contains("off the direction"), "{e}");
    let s = snap::snap_line(&img, (190.0, 81.0), Some(first), false).unwrap();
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
        match snap::snap_line(&img, (150.8, 101.0), None, false) {
            Err(e) => println!("{deg} deg, stripe at {hy}: refused: {e}"),
            Ok(s) => panic!(
                "{deg} deg, stripe at {hy}: placed {:.2} px off the line: {}",
                line_dist((s.u, s.v), P3, deg),
                s.detail
            ),
        }
        // The same crisp stripe on its own, clicked: placed.
        let alone = render(560, 400, 4.0, |_, v| (v - hy).abs() <= hw);
        let s = snap::snap_line(&alone, (150.8, 101.0), None, false)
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
        let Ok(s1) = snap::snap_line(&img, (150.8, 101.0), None, false) else {
            continue;
        };
        let q = on_p3(deg, 320.0);
        let hint = snap::LineHint {
            a: (s1.u, s1.v),
            b: (s1.u, s1.v),
        };
        if let Ok(s2) = snap::snap_line(&img, (q.0 + 0.4, q.1 + 0.3), Some(hint), false) {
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
        match snap::snap_line(&img, (q.0 + 0.4, q.1 + 0.3), Some(hint), false) {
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
    let e = snap::snap_line(&img, (340.0, 76.8), Some(hint), false).unwrap_err();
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
    let e = snap::snap_line(&img, (340.0, 70.8), Some(off), false).unwrap_err();
    assert!(e.contains("off the centre"), "{e}");
    let s = snap::snap_line(&img, (340.0, 70.8), Some(hint), false).unwrap();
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
    let s = snap::snap_line(&img, (b.0, b.1 + 1.0), Some(hint), false)
        .unwrap_or_else(|e| panic!("curved line: {e}"));
    let err = (s.u - ctr.0).hypot(s.v - ctr.1) - rad;
    assert!(err.abs() < LINE_TOL_PX, "{err} {}", s.detail);
}

#[test]
fn snap_fails_cleanly_on_a_blank_frame() {
    let img = render(120, 80, 6.0, |_, _| false);
    assert!(snap::snap_line(&img, (60.0, 40.0), None, false).is_err());
    assert!(snap::snap_crossing(&img, (60.0, 40.0), false).is_err());
    assert!(snap::snap_centre(&img, (60.0, 40.0)).is_err());
    // A single line has no crossing.
    let one = render(120, 80, 0.0, |u, v| {
        line_dist((u, v), (60.0, 40.0), 30.0) <= 2.0
    });
    assert!(snap::snap_crossing(&one, (60.0, 40.0), false).is_err());
    // Clicks off the raster do not panic.
    assert!(snap::snap_line(&img, (-50.0, 900.0), None, false).is_err());
}

// ---------------------------------------------------------------------------
// Ground truth: a rendered synthetic frame
// ---------------------------------------------------------------------------

/// docs/PLAN.md M2-02: annotation of a synthetic frame reproduces ground
/// truth within 0.5 px. The frame is rendered in-process by the M1-04
/// generator (noise, shadows and blur on), annotated by simulated clicks
/// 3 px off the truth through snap and the file format, and every position
/// is measured against the true camera.
/// One frame of a synthetic shot rendered in-process by the generator
/// (noise, shadows and blur on): its ground truth, clip description and
/// luma, and the shot itself.
fn rendered_frame(
    sport: &SportDefinition,
    preset: &str,
    seed: u64,
    opts: &Options,
) -> (SynthTruth, ClipSource, Luma, ShotSpec) {
    let (spec, field) = prepare(sport, seed, 1, opts);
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
    let t = SynthTruth::from_parts(preset, spec.surface.clone(), vec![cam], vec![vis]);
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
        sha256: "0".repeat(64),
        notes: Vec::new(),
    };
    (t, c, clip::luma_of(&planar), spec)
}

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
        let (t, c, luma, _) = rendered_frame(&sport, "ncaa", seed, &opts);
        let base = empty_annotations(&c, sport_ref(&sport, "ncaa", &[]).unwrap(), None);
        let (a, counts) = simulate::simulate(&c, &t, &idx, base, &[0], &[luma], 3.0, seed, None);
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
        sha256: "0".repeat(64),
        notes: Vec::new(),
    };
    let ann = empty_annotations(&c, sport_ref(&sport, "ncaa", &[]).unwrap(), None);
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
                feature: Feature::Crossing {
                    a: a_id.clone(),
                    b: b_id.clone(),
                    which: None,
                },
                at: Placed::at(100.4, 80.6),
            }],
            ..FrameAnn::default()
        },
    );
    let r = post("/api/save", &format::to_json(&good).to_string());
    assert!(r.contains("\"ok\":true"), "{r}");
    assert_eq!(format::read(&out).unwrap(), good);

    // The crossing candidates route (card M2-13a): one place for two
    // stripes, an error for a marking crossing itself or an unknown one.
    let r = post(
        "/api/candidates",
        &format!("{{\"a\":\"{a_id}\",\"b\":\"{b_id}\"}}"),
    );
    let v: serde_json::Value = serde_json::from_str(r.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["candidates"].as_array().unwrap().len(), 1, "{v}");
    let r = post(
        "/api/candidates",
        &format!("{{\"a\":\"{a_id}\",\"b\":\"{a_id}\"}}"),
    );
    assert!(
        r.contains("\"ok\":false") && r.contains("two different markings"),
        "{r}"
    );
    let r = post("/api/candidates", "{\"a\":\"nope\",\"b\":\"nope2\"}");
    assert!(r.contains("unknown marking id"), "{r}");
    // A snap request carries `curved`; on a straight stripe it still snaps.
    let snapped = post(
        "/api/snap",
        r#"{"frame":1,"kind":"line","u":60.0,"v":81.0,"curved":true}"#,
    );
    let v: serde_json::Value =
        serde_json::from_str(snapped.split("\r\n\r\n").nth(1).unwrap()).unwrap();
    assert_eq!(v["ok"], true, "{v}");
    assert!((v["v"].as_f64().unwrap() - x.1).abs() < LINE_TOL_PX, "{v}");

    assert!(post("/api/quit", "{}").contains("\"ok\":true"));
    th.join().unwrap().unwrap();
    let _ = std::fs::remove_dir_all(dir);
}

// ---------------------------------------------------------------------------
// Card M2-13a: arcs, `which`, dark paint
// ---------------------------------------------------------------------------

fn stripe(a: (f64, f64), b: (f64, f64), width_m: f64) -> CentreLine {
    CentreLine::Stripe(Stripe { a, b, width_m })
}

fn arc(centre: (f64, f64), r: f64, start: f64, sweep: f64, width_m: f64) -> CentreLine {
    CentreLine::Arc(
        ArcBand::new(
            SurfacePoint::new(centre.0, centre.1),
            r,
            start,
            sweep,
            width_m,
        )
        .unwrap(),
    )
}

fn bb(name: &str) -> (SportDefinition, FieldIndex) {
    let (sport, _) = load_sport(name).unwrap();
    let idx = field_index(&sport);
    (sport, idx)
}

/// Candidates of a crossing with an arc: the meetings inside both painted
/// extents at `MIN_ARC_CROSSING_DEG` or more, ordered along the first
/// arc's sweep from its start (`which` indexes them).
#[test]
fn arc_crossings_have_ordered_candidates() {
    let w = 0.05;
    // A full ring of radius 2 about the origin, started at angle 0, and a
    // vertical line at x = 1: it meets the ring at angles +-60 deg, so the
    // candidate at +60 deg (above) comes first, the one at 300 deg second.
    let ring = arc((0.0, 0.0), 2.0, 0.0, TAU, w);
    let vertical = stripe((1.0, -5.0), (1.0, 5.0), w);
    let m = meetings(&ring, &vertical);
    assert_eq!(m.len(), 2, "{m:?}");
    assert!(
        m.iter()
            .all(|x| x.painted && (x.angle_deg - 60.0).abs() < 1e-9)
    );
    assert!((m[0].xy.1 - 3f64.sqrt()).abs() < 1e-9 && (m[1].xy.1 + 3f64.sqrt()).abs() < 1e-9);
    // The same two from the line's side: the first arc of (a, b) is still
    // the ring, so the order is the same.
    let m2 = meetings(&vertical, &ring);
    assert_eq!(
        m2.iter().map(|x| x.xy).collect::<Vec<_>>(),
        m.iter().map(|x| x.xy).collect::<Vec<_>>()
    );
    // A ring started at 90 deg puts the lower crossing first (300 - 90 =
    // 210 deg along the sweep, against 60 + 360 - 90 = 330 for the upper).
    let ring90 = arc((0.0, 0.0), 2.0, FRAC_PI_2, TAU, w);
    let m = meetings(&ring90, &vertical);
    assert!(m[0].xy.1 < 0.0 && m[1].xy.1 > 0.0, "{m:?}");
    // A half ring (the right half, -90 to 90 deg) crossed by the same line:
    // both meetings are inside the sweep; a half ring on the left has
    // neither painted.
    let right = arc((0.0, 0.0), 2.0, -FRAC_PI_2, PI, w);
    assert_eq!(
        meetings(&right, &vertical)
            .iter()
            .filter(|x| x.painted)
            .count(),
        2
    );
    let left = arc((0.0, 0.0), 2.0, FRAC_PI_2, PI, w);
    assert_eq!(
        meetings(&left, &vertical)
            .iter()
            .filter(|x| x.painted)
            .count(),
        0
    );
    // A quarter ring (0 to 90 deg): one of the two is inside the sweep,
    // and a crossing just beyond its end (within the slack) still counts.
    let quarter = arc((0.0, 0.0), 2.0, 0.0, FRAC_PI_2, w);
    let m = meetings(&quarter, &vertical);
    assert_eq!(m.iter().filter(|x| x.painted).count(), 1);
    let horizontal = stripe((-5.0, 0.0), (5.0, 0.0), w);
    let m = meetings(&quarter, &horizontal);
    // The line y = 0 meets the ring at angles 0 (the start, painted) and
    // 180 (not painted).
    assert_eq!(m.iter().filter(|x| x.painted).count(), 1, "{m:?}");
    // A line stopping short of the ring by more than the slack is not a
    // painted meeting; one stopping within it is.
    let short = stripe((1.0, -5.0), (1.0, -3f64.sqrt() - 0.2), w);
    assert_eq!(
        meetings(&ring, &short).iter().filter(|x| x.painted).count(),
        0
    );
    let near = stripe((1.0, -5.0), (1.0, -3f64.sqrt() - 0.05), w);
    assert_eq!(
        meetings(&ring, &near).iter().filter(|x| x.painted).count(),
        1
    );
    // A tangent line: one meeting at 0 degrees; a line at 20 degrees to
    // the ring (x = 2 cos 20) is under the minimum.
    let tangent = stripe((2.0, -5.0), (2.0, 5.0), w);
    let m = meetings(&ring, &tangent);
    assert_eq!(m.len(), 1);
    assert!(m[0].angle_deg < 1e-6, "{m:?}");
    let shallow = stripe(
        (2.0 * 20f64.to_radians().cos(), -5.0),
        (2.0 * 20f64.to_radians().cos(), 5.0),
        w,
    );
    let m = meetings(&ring, &shallow);
    assert!(m.iter().all(|x| (x.angle_deg - 20.0).abs() < 1e-9), "{m:?}");
    // Two circles: radius 2 about the origin and about (2, 0) meet at
    // (1, +-sqrt 3) at 60 degrees; ordered along the first one's sweep.
    let other = arc((2.0, 0.0), 2.0, 0.0, TAU, w);
    let m = meetings(&ring, &other);
    assert_eq!(m.len(), 2);
    assert!(
        m.iter()
            .all(|x| (x.angle_deg - 60.0).abs() < 1e-9 && x.painted)
    );
    assert!(m[0].xy.1 > 0.0 && m[1].xy.1 < 0.0);
    // From the other circle's side the order follows its own sweep: its
    // crossings are at 120 and 240 degrees, so the upper one is first
    // again; a start at 180 degrees puts the lower one first.
    let m = meetings(&other, &ring);
    assert!(m[0].xy.1 > 0.0);
    let other180 = arc((2.0, 0.0), 2.0, PI, TAU, w);
    let m = meetings(&other180, &ring);
    assert!(m[0].xy.1 < 0.0);
    // Concentric circles, and circles apart, do not meet.
    assert!(meetings(&ring, &arc((0.0, 0.0), 1.0, 0.0, TAU, w)).is_empty());
    assert!(meetings(&ring, &arc((5.0, 0.0), 2.0, 0.0, TAU, w)).is_empty());
    // Two stripes keep D-028's one extended crossing, with no key.
    let m = meetings(&vertical, &horizontal);
    assert_eq!(m.len(), 1);
    assert_eq!(m[0].key, 0.0);
    assert!((m[0].angle_deg - 90.0).abs() < 1e-9);
}

/// On the real court: the centre circle and the free-throw circles cross
/// their lines twice, the tangent junctions are not crossings, and
/// `feature_xy` demands `which` exactly when there are two.
#[test]
fn court_crossings_need_which_where_there_are_two() {
    let (_, idx) = bb("bb-ncaa");
    let two = idx
        .crossing_candidates("centre_circle", "division_line")
        .unwrap();
    assert_eq!(two.len(), 2);
    // Ordered along the circle's sweep from its start (angle 0): 90 deg
    // (y > 0) then 270 deg.
    assert!(two[0].1 > 0.0 && two[1].1 < 0.0, "{two:?}");
    assert!(two.iter().all(|p| p.0.abs() < 1e-9));
    // The free-throw circle meets its line where a lane line is tangent to
    // the circle (three markings at one point): no crossing to annotate.
    let e = idx
        .crossing_candidates("free_throw_circle#0", "free_throw_line#0")
        .unwrap_err();
    assert!(
        e.contains("three markings") && e.contains("lane_line#0"),
        "{e}"
    );
    let e = idx
        .crossing_candidates("lane_line#0.0", "free_throw_line#0")
        .unwrap_err();
    assert!(
        e.contains("three markings") && e.contains("free_throw_circle#0"),
        "{e}"
    );
    // Where only two meet (a lane line and the end line), a crossing.
    assert_eq!(
        idx.crossing_candidates("lane_line#0.0", "end_line#0")
            .unwrap()
            .len(),
        1
    );
    // Tangent junctions are refused with a reason.
    for (a, b) in [
        ("free_throw_circle#0", "lane_line#0.0"),
        ("three_point_arc#0", "three_point_straight#0.0"),
        ("restricted_area_arc#0", "restricted_area_straight#0.0"),
    ] {
        let e = idx.crossing_candidates(a, b).unwrap_err();
        assert!(
            e.contains("tangent") && e.contains(&format!("{MIN_ARC_CROSSING_DEG:.0}")),
            "{a} x {b}: {e}"
        );
    }
    // Markings that do not meet.
    let e = idx
        .crossing_candidates("centre_circle", "free_throw_line#0")
        .unwrap_err();
    assert!(e.contains("no crossing"), "{e}");
    // `which`: needed for two, forbidden for one, in range.
    let cross = |a: &str, b: &str, which: Option<u32>| {
        idx.feature_xy(&Feature::Crossing {
            a: a.into(),
            b: b.into(),
            which,
        })
    };
    let e = cross("centre_circle", "division_line", None).unwrap_err();
    assert!(e.contains("cross 2 times") && e.contains("`which`"), "{e}");
    assert_eq!(
        cross("centre_circle", "division_line", Some(1)).unwrap(),
        two[1]
    );
    assert_eq!(
        cross("division_line", "centre_circle", Some(0)).unwrap(),
        two[0]
    );
    let e = cross("centre_circle", "division_line", Some(2)).unwrap_err();
    assert!(e.contains("`which` is 2") && e.contains("0 to 1"), "{e}");
    let one = cross("sideline#0", "division_line", None).unwrap();
    assert!(one.0.abs() < 1e-9);
    let e = cross("sideline#0", "division_line", Some(0)).unwrap_err();
    assert!(e.contains("must not be given"), "{e}");
    // The centre of a curved short mark is not a feature (D6): the NBA
    // free-throw dashes are arcs.
    let (_, nba) = bb("bb-nba");
    let dash = nba
        .markings
        .iter()
        .find(|m| m.class == MarkingClass::ShortMark && m.arc.is_some())
        .expect("an arc short mark on the NBA court");
    let e = nba
        .feature_xy(&Feature::Centre {
            marking: dash.id.clone(),
        })
        .unwrap_err();
    assert!(e.contains("curved mark"), "{e}");
    // Arcs can be traced; validation says so for a polygon.
    assert!(idx.centre_line("three_point_arc#1").unwrap().is_curved());
    assert!(!idx.centre_line("sideline#0").unwrap().is_curved());
    let (_, nfhs) = bb("bb-nfhs");
    if let Some(m) = nfhs.markings.iter().find(|m| m.centre_line().is_none()) {
        let e = nfhs.centre_line(&m.id).unwrap_err();
        assert!(e.contains("no centre line"), "{e}");
    }
    let e = idx.centre_line("no-such").unwrap_err();
    assert!(e.contains("unknown marking id"), "{e}");
}

/// The file carries `which` on a crossing exactly when given, reads it
/// back bit for bit, refuses a `which` that is not a whole number, and
/// validation locates a missing, forbidden or out-of-range one.
#[test]
fn which_round_trips_and_is_checked() {
    let (sport, idx) = bb("bb-ncaa");
    let c = ClipSource {
        video: PathBuf::from("clip.mov"),
        synth_dir: None,
        root: PathBuf::from("."),
        rel: "court.mov".into(),
        width: 1920,
        height: 1080,
        frames: 10,
        rate_num: 60000,
        rate_den: 1001,
        sha256: "0".repeat(64),
        notes: Vec::new(),
    };
    let mut a = empty_annotations(&c, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
    let spot = |a: &str, b: &str, which: Option<u32>, u: f64| Spot {
        feature: Feature::Crossing {
            a: a.into(),
            b: b.into(),
            which,
        },
        at: Placed::at(u, 500.0),
    };
    a.frames.insert(
        3,
        FrameAnn {
            spots: vec![
                spot("centre_circle", "division_line", Some(0), 100.0),
                spot("centre_circle", "division_line", Some(1), 200.0),
                spot("sideline#0", "division_line", None, 300.0),
            ],
            traces: vec![Trace {
                marking: "three_point_arc#0".into(),
                samples: vec![Placed::at(10.0, 20.0), Placed::at(30.0, 40.0)],
            }],
            ..FrameAnn::default()
        },
    );
    assert!(validate(&a, &idx).is_empty(), "{:?}", validate(&a, &idx));
    let text = format::to_text(&a);
    assert_eq!(text.matches("\"which\"").count(), 2, "{text}");
    let back = format::from_text(&text).unwrap();
    assert_eq!(back, a);
    assert_eq!(format::to_text(&back), text);
    // The reader: a whole number from 0 up, or an error with its place.
    for (bad, want) in [
        ("\"which\": -1", "which: expected a whole number"),
        ("\"which\": 1.5", "which: expected a whole number"),
        ("\"which\": \"0\"", "which: expected a whole number"),
    ] {
        reject(&text.replacen("\"which\": 0", bad, 1), want);
    }
    assert!(
        format::from_text(&text.replacen("\"which\": 0", "\"which\": 4294967296", 1))
            .unwrap_err()
            .contains("which: expected a whole number")
    );
    // Validation: missing where there are two, forbidden where there is
    // one, out of range, and the same crossing twice (by `which`, and the
    // same position named from the other side).
    let mut b = a.clone();
    let f = b.frames.get_mut(&3).unwrap();
    f.spots.push(spot(
        "free_throw_circle#1",
        "free_throw_line#1",
        Some(0),
        400.0,
    ));
    f.spots
        .push(spot("sideline#0", "end_line#0", Some(0), 500.0));
    f.spots
        .push(spot("centre_circle", "division_line", Some(2), 600.0));
    f.spots
        .push(spot("division_line", "centre_circle", Some(1), 700.0));
    f.spots
        .push(spot("free_throw_circle#0", "lane_line#0.0", Some(0), 800.0));
    let p = validate(&b, &idx);
    let joined = p.join("\n");
    for want in [
        "frame 3 point 3 (crossing free_throw_circle#1 x free_throw_line#1 #0): `free_throw_circle#1` and `free_throw_line#1` meet where `lane_line#1",
        "frame 3 point 4 (crossing sideline#0 x end_line#0 #0): `sideline#0` and `end_line#0` cross once, so `which` must not be given",
        "frame 3 point 5 (crossing centre_circle x division_line #2): `which` is 2 but `centre_circle` and `division_line` cross 2 times (0 to 1)",
        "frame 3 point 6 (crossing division_line x centre_circle #1): annotated more than once on this frame",
        "frame 3 point 7 (crossing free_throw_circle#0 x lane_line#0.0 #0): `free_throw_circle#0` and `lane_line#0.0` meet at under 30 degrees",
    ] {
        assert!(joined.contains(want), "missing `{want}` in:\n{joined}");
    }
    assert_eq!(p.len(), 5, "{joined}");
    // An old file (schema 1, no `which` anywhere) still reads.
    let (_, ncaa_idx) = ncaa();
    let old = format::to_text(&sample_annotations(&ncaa_idx));
    assert!(!old.contains("\"which\""));
    assert!(validate(&format::from_text(&old).unwrap(), &ncaa_idx).is_empty());
}

/// Dark paint: a stripe darker than the ground is snapped like a lighter
/// one, within the same pixel-phase bound, in every tool; the detail
/// names the polarity.
#[test]
fn snap_reads_dark_paint_like_light_paint() {
    let dark = |inside: &dyn Fn(f64, f64) -> bool| {
        render_with(200, 160, 6.0, |u, v| if inside(u, v) { BG } else { PAINT })
    };
    let mut worst: f64 = 0.0;
    for (deg, width, centre, click_off) in [
        (0.0, 3.0, (100.3, 80.7), (5.0, 2.5)),
        (90.0, 5.5, (101.45, 80.0), (-3.0, 7.0)),
        (17.0, 2.2, (99.81, 79.13), (4.0, -1.5)),
        (141.0, 4.0, (100.27, 81.66), (1.5, 2.5)),
    ] {
        let img = dark(&|u, v| line_dist((u, v), centre, deg) <= width / 2.0);
        let click = (centre.0 + click_off.0, centre.1 + click_off.1);
        let s =
            snap::snap_line(&img, click, None, false).unwrap_or_else(|e| panic!("{deg} deg: {e}"));
        assert!(s.detail.contains("dark paint"), "{}", s.detail);
        let d = line_dist((s.u, s.v), centre, deg);
        worst = worst.max(d);
        assert!(d < LINE_TOL_PX, "{deg} deg: {d} px off ({})", s.detail);
    }
    println!("dark snap_line worst {worst:.4} px");
    // A crossing of two dark stripes, and of a dark one with a light one
    // (a dark boundary line crossed by a light lane line).
    let x = (100.4, 80.6);
    let img = dark(&|u, v| line_dist((u, v), x, 0.0) <= 2.0 || line_dist((u, v), x, 90.0) <= 2.0);
    let s = snap::snap_crossing(&img, (x.0 + 2.5, x.1 - 2.0), false).unwrap();
    assert!(s.detail.contains("dark and dark"), "{}", s.detail);
    let e = (s.u - x.0).hypot(s.v - x.1);
    assert!(e < crossing_tol_px(0.0, 90.0), "{e} ({})", s.detail);
    let mid = 0.5 * (BG + PAINT);
    let mixed = render_with(200, 160, 6.0, |u, v| {
        if line_dist((u, v), x, 0.0) <= 2.0 {
            BG
        } else if line_dist((u, v), x, 90.0) <= 2.0 {
            PAINT
        } else {
            mid
        }
    });
    let s = snap::snap_crossing(&mixed, (x.0 - 2.0, x.1 + 2.5), false).unwrap();
    assert!(
        s.detail.contains("light and dark") || s.detail.contains("dark and light"),
        "{}",
        s.detail
    );
    let e = (s.u - x.0).hypot(s.v - x.1);
    assert!(e < crossing_tol_px(0.0, 90.0), "{e} ({})", s.detail);
    // A T-junction of a light stripe ending on a dark one.
    let tee = render_with(200, 160, 4.0, |u, v| {
        if line_dist((u, v), x, 0.0) <= 2.0 {
            BG
        } else if line_dist((u, v), x, 90.0) <= 2.0 && v >= x.1 {
            PAINT
        } else {
            mid
        }
    });
    let s = snap::snap_crossing(&tee, (x.0 + 2.0, x.1 + 3.0), false).unwrap();
    let e = (s.u - x.0).hypot(s.v - x.1);
    assert!(e < crossing_tol_px(0.0, 90.0), "{e} ({})", s.detail);
    // A dark short mark.
    let c = (60.37, 40.81);
    let img = render_with(120, 80, 5.0, |u, v| {
        if (u - c.0).abs() <= 7.0 && (v - c.1).abs() <= 1.5 {
            BG
        } else {
            PAINT
        }
    });
    let r = snap::snap_centre(&img, (c.0 + 2.0, c.1 + 1.0)).unwrap();
    assert!(r.detail.contains("dark paint"), "{}", r.detail);
    assert!((r.u - c.0).hypot(r.v - c.1) < 0.05, "{}", r.detail);
}

/// Polarity is decided from the image, and refused when unclear: a band
/// lighter than one side and darker than the other is no paint; a light
/// line with a dark line within reach of the click could be either; a
/// dark line farther off is ignored. Light paint beside a shade step
/// (D-028) still snaps as before.
#[test]
fn snap_refuses_mixed_sign_and_unclear_polarity() {
    // A 3 px band at mid level between ground at BG on one side and at
    // PAINT on the other: a step, not a band.
    let p = (100.0, 80.4);
    let step = render_with(200, 160, 4.0, |_, v| {
        let t = v - p.1;
        if t.abs() <= 1.5 {
            0.5 * (BG + PAINT)
        } else if t > 0.0 {
            PAINT
        } else {
            BG
        }
    });
    let e = snap::snap_line(&step, (p.0, p.1 + 0.5), None, false).unwrap_err();
    assert!(e.contains("no stripe found"), "{e}");
    // A light line with a dark line 5 px away (within reach): refused;
    // the same dark line 12 px away: the light line is placed.
    let mid = 0.5 * (BG + PAINT);
    for (gap, ok) in [(5.0, false), (12.0, true)] {
        let img = render_with(200, 160, 4.0, |u, v| {
            if line_dist((u, v), p, 0.0) <= 1.0 {
                PAINT
            } else if line_dist((u, v), (p.0, p.1 + gap), 0.0) <= 1.0 {
                BG
            } else {
                mid
            }
        });
        let click = (p.0 + 3.0, p.1 + 1.0);
        match (snap::snap_line(&img, click, None, false), ok) {
            (Ok(s), true) => assert!(line_dist((s.u, s.v), p, 0.0) < LINE_TOL_PX, "{}", s.detail),
            (Err(e), false) => assert!(e.contains("lighter and darker"), "{e}"),
            (r, _) => panic!("gap {gap}: {r:?}"),
        }
        // A click on the dark line at 12 px: the dark one is placed.
        if ok {
            let s = snap::snap_line(&img, (p.0 + 3.0, p.1 + gap - 1.0), None, false).unwrap();
            assert!(s.detail.contains("dark paint"), "{}", s.detail);
            assert!(
                line_dist((s.u, s.v), (p.0, p.1 + gap), 0.0) < LINE_TOL_PX,
                "{}",
                s.detail
            );
        }
    }
    // A light mark beside a dark mark of its own size: refused.
    let c = (60.4, 40.7);
    let img = render_with(140, 80, 4.0, |u, v| {
        if (u - c.0).abs() <= 7.0 && (v - c.1).abs() <= 1.5 {
            PAINT
        } else if (u - c.0).abs() <= 7.0 && (v - c.1 - 5.0).abs() <= 1.5 {
            BG
        } else {
            mid
        }
    });
    // (The light polarity refuses it for its uneven ground before the
    // polarity question arises; either way nothing is placed.)
    let e = snap::snap_centre(&img, (c.0 + 1.0, c.1 + 1.0)).unwrap_err();
    assert!(
        e.contains("lighter and darker") || e.contains("not even"),
        "{e}"
    );
    // The shade step beside a light line (D-028's end-zone case) is still
    // snapped to within 0.1 px: a step is not a dark band.
    let q = (100.0, 80.35);
    let img = render_with(200, 160, 4.0, |u, v| {
        let t = (u - q.0) * -12f64.to_radians().sin() + (v - q.1) * 12f64.to_radians().cos();
        if t.abs() <= 0.75 {
            PAINT
        } else if t > 0.75 {
            BG + 120.0
        } else {
            BG
        }
    });
    let s = snap::snap_line(&img, (q.0 + 3.0, q.1 - 1.5), None, false).unwrap();
    assert!(line_dist((s.u, s.v), q, 12.0) < 0.1, "{}", s.detail);
}

/// A curved marking: the local fit is a quadratic, so a circle's stripe
/// is snapped to its centre line within the pixel-phase bound where a
/// straight fit would be refused; a trace around it is checked by
/// following; and a curved snap on a straight stripe places and refuses
/// as the straight one does.
#[test]
fn snap_line_follows_a_curved_marking() {
    // Circles whose top is at (200, 150.4) in a 400 x 560 image (the
    // smaller two whole, the largest only its top).
    for (rad, width, second_deg) in [(60.0, 3.0, 50.0), (120.0, 2.0, 50.0), (400.0, 4.0, 70.0)] {
        let ctr = (200.0, 150.4 + rad);
        let img = render(400, 560, 4.0, |u, v| {
            ((u - ctr.0).hypot(v - ctr.1) - rad).abs() <= width / 2.0
        });
        let on = |deg: f64| {
            let (s, c) = deg.to_radians().sin_cos();
            (ctr.0 + rad * c, ctr.1 - rad * s)
        };
        // The top of the circle and a point some way round it.
        let q = on(90.0);
        let s = snap::snap_line(&img, (q.0 + 1.5, q.1 + 1.0), None, true)
            .unwrap_or_else(|e| panic!("radius {rad}: {e}"));
        let err = ((s.u - ctr.0).hypot(s.v - ctr.1) - rad).abs();
        assert!(
            err < LINE_TOL_PX,
            "radius {rad}: {err} px off ({})",
            s.detail
        );
        assert!(s.detail.contains("curvature radius"), "{}", s.detail);
        // A second sample along the circle, hinted by the first: followed.
        let e = on(second_deg);
        let hint = snap::LineHint {
            a: (s.u, s.v),
            b: (s.u, s.v),
        };
        let s2 = snap::snap_line(&img, (e.0 - 1.0, e.1 + 1.2), Some(hint), true)
            .unwrap_or_else(|e| panic!("radius {rad}, second sample: {e}"));
        let err = ((s2.u - ctr.0).hypot(s2.v - ctr.1) - rad).abs();
        assert!(
            err < LINE_TOL_PX,
            "radius {rad}: {err} px off ({})",
            s2.detail
        );
        // An earlier sample 0.8 px off the circle is refused (both ways).
        let off = snap::LineHint {
            a: (q.0, q.1 - 0.8),
            b: (q.0, q.1 - 0.8),
        };
        let e = snap::snap_line(&img, (e.0 - 1.0, e.1 + 1.2), Some(off), true).unwrap_err();
        assert!(e.contains("off"), "{e}");
        // Samples 120 degrees apart round the smaller circles (as three
        // samples spread round a ring are), hinted by the first and then
        // by the first and the second together.
        if rad <= 120.0 {
            let far = on(90.0 - 120.0);
            let s3 = snap::snap_line(&img, (far.0 + 0.8, far.1 - 1.1), Some(hint), true)
                .unwrap_or_else(|e| panic!("radius {rad}, sample 120 deg round: {e}"));
            let err = ((s3.u - ctr.0).hypot(s3.v - ctr.1) - rad).abs();
            assert!(
                err < LINE_TOL_PX,
                "radius {rad}: {err} px off ({})",
                s3.detail
            );
            let both = snap::LineHint {
                a: (s.u, s.v),
                b: (s3.u, s3.v),
            };
            let back = on(90.0 + 120.0);
            let s4 = snap::snap_line(&img, (back.0 - 0.9, back.1 - 0.7), Some(both), true)
                .unwrap_or_else(|e| panic!("radius {rad}, sample 240 deg round: {e}"));
            let err = ((s4.u - ctr.0).hypot(s4.v - ctr.1) - rad).abs();
            assert!(
                err < LINE_TOL_PX,
                "radius {rad}: {err} px off ({})",
                s4.detail
            );
        }
    }
    // The 60 px circle's stripe is refused by the straight fit (it is not
    // straight over the window), so the curved fit is what makes it
    // annotatable; it does not loosen the straight checks: on a straight
    // stripe the curved snap places within the bound, and a click
    // between near-parallel stripes is still refused.
    let ctr = (200.0, 210.4);
    let img = render(400, 300, 4.0, |u, v| {
        ((u - ctr.0).hypot(v - ctr.1) - 60.0).abs() <= 1.5
    });
    assert!(snap::snap_line(&img, (ctr.0 + 1.5, ctr.1 - 59.0), None, false).is_err());
    let p = (100.3, 80.6);
    let img = render(200, 160, 4.0, |u, v| line_dist((u, v), p, 20.0) <= 1.5);
    let s = snap::snap_line(&img, (p.0 + 2.0, p.1 + 1.0), None, true).unwrap();
    assert!(line_dist((s.u, s.v), p, 20.0) < LINE_TOL_PX, "{}", s.detail);
    let q = (p.0, p.1 + 0.7 + 3.0 + 1.7);
    let img = render(200, 160, 4.0, |u, v| {
        line_dist((u, v), p, 0.0) <= 0.7 || line_dist((u, v), q, 0.0) <= 1.7
    });
    let e = snap::snap_line(&img, (p.0, p.1 + 2.8), None, true).unwrap_err();
    assert!(e.contains("beside"), "{e}");
}

/// D6 evidence: the centroid of a short arc is not its mid-sweep point.
/// A 30 degree arc of radius 150 px, 4 px wide: the centroid lies
/// `r (1 - sin(a) / a)` inside the chord, 1.7 px for this arc, so the
/// centre snap cannot place a curved mark within the limit and arc short
/// marks are not offered as centre features.
#[test]
fn a_short_arc_centroid_is_not_its_mid_sweep_point() {
    let ctr = (150.0, 200.0);
    let rad = 150.0;
    let half = 15f64.to_radians();
    let img = render(300, 120, 4.0, |u, v| {
        let (x, y) = (u - ctr.0, ctr.1 - v);
        let r = x.hypot(y);
        let t = y.atan2(x);
        (r - rad).abs() <= 2.0 && (t - FRAC_PI_2).abs() <= half
    });
    let mid = (ctr.0, ctr.1 - rad);
    let expected_bias = rad * (1.0 - half.sin() / half);
    match snap::snap_centre(&img, (mid.0 + 0.5, mid.1 + 0.5)) {
        Ok(s) => {
            let off = (s.u - mid.0).hypot(s.v - mid.1);
            println!(
                "short arc centroid {off:.3} px from the mid-sweep point (expected {expected_bias:.3})"
            );
            assert!(off > TRUTH_LIMIT_PX, "{off} ({})", s.detail);
            assert!(
                (off - expected_bias).abs() < 0.2,
                "{off} vs {expected_bias}"
            );
        }
        Err(e) => println!("short arc centre refused: {e}"),
    }
}

/// Card M2-13a P1: two rendered bb-ncaa court frames, one with light
/// boundary lines and one with dark ones (the paint colours are drawn
/// from the seed; the test checks which it got), annotated by simulated
/// clicks 5 px off through the snap and the file format; every position
/// is measured against the true camera, and stripe crossings, arc
/// crossings and arc samples are each placed at least once.
#[test]
fn court_frame_annotation_reproduces_ground_truth() {
    let (sport, idx) = bb("bb-ncaa");
    let mut all = Vec::new();
    let mut bad = Vec::new();
    let mut by_kind: BTreeMap<&str, usize> = BTreeMap::new();
    // Seeds 2 and 7 (static, no occluders): seed 2 draws light boundary
    // lines and light arcs, seed 7 dark boundary lines (0.08 R'G'B' on
    // hardwood) and light arcs; seed 2 with no gloss, seed 7 with the
    // court's default gloss.
    for (seed, gloss, want_dark) in [(2u64, Some(0.0), false), (7, None, true)] {
        let opts = Options {
            motion: Motion::Static,
            occluders: 0,
            surface: SurfaceChoice::Flat,
            floor: FloorKind::Hardwood,
            gloss,
            ..Options::default()
        };
        let (t, c, luma, spec) = rendered_frame(&sport, "bb-ncaa", seed, &opts);
        let paint = &spec.court.as_ref().expect("a court").paint;
        let dark = paint.boundary_rgb.iter().all(|&x| x < 0.2);
        assert_eq!(
            dark, want_dark,
            "seed {seed}: boundary {:?}",
            paint.boundary_rgb
        );
        let base = empty_annotations(&c, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
        let (a, counts) = simulate::simulate(&c, &t, &idx, base, &[0], &[luma], 5.0, seed, None);
        let refused = counts.snap_failures.len();
        println!(
            "seed {seed} (boundary {:?}, arcs {:?}): {} features, {refused} refused",
            paint.boundary_rgb, paint.arc_rgb, counts.features
        );
        for f in &counts.snap_failures {
            println!("  refused: {f}");
        }
        assert!(
            counts.features - refused >= 10,
            "seed {seed}: only {} placed",
            counts.features - refused
        );
        assert!(validate(&a, &idx).is_empty(), "{:?}", validate(&a, &idx));
        let back = format::from_text(&format::to_text(&a)).unwrap();
        assert_eq!(back, a);
        let (misses, errors) = t.compare(&back, &idx);
        assert!(errors.is_empty(), "{errors:?}");
        for m in &misses {
            *by_kind.entry(m.kind).or_default() += 1;
            if m.error_px > 0.3 {
                println!(
                    "seed {seed}: {} ({}) is {:.3} px off",
                    m.what, m.kind, m.error_px
                );
            }
            if m.error_px > TRUTH_LIMIT_PX {
                bad.push(format!(
                    "seed {seed}: {} is {:.3} px off",
                    m.what, m.error_px
                ));
            }
        }
        all.extend(misses.iter().map(|m| m.error_px));
    }
    let s = stats(&all);
    println!(
        "court ground truth: {} positions, max {:.3} px, rms {:.3} px, p95 {:.3} px; by kind {by_kind:?}",
        s.count, s.max, s.rms, s.p95
    );
    assert!(
        bad.is_empty(),
        "over {TRUTH_LIMIT_PX} px:\n{}",
        bad.join("\n")
    );
    for kind in ["crossing", "arc crossing", "arc sample"] {
        assert!(
            by_kind.get(kind).copied().unwrap_or(0) >= 1,
            "no {kind} placed: {by_kind:?}"
        );
    }
}

// ---------------------------------------------------------------------------
// D-043 (card M2-13a, audit A10): the file is bound to what it annotates
// ---------------------------------------------------------------------------

fn court_clip_source(dir: &std::path::Path, sha: &str) -> ClipSource {
    ClipSource {
        video: dir.join("clip.mov"),
        synth_dir: None,
        root: dir.to_path_buf(),
        rel: "clip.mov".into(),
        width: 1920,
        height: 1080,
        frames: 100,
        rate_num: 60000,
        rate_den: 1001,
        sha256: sha.to_owned(),
        notes: Vec::new(),
    }
}

fn one_spot(a: &mut Annotations) {
    a.frames.insert(
        3,
        FrameAnn {
            spots: vec![Spot {
                feature: Feature::Crossing {
                    a: "sideline#0".into(),
                    b: "division_line".into(),
                    which: None,
                },
                at: Placed::at(400.0, 500.0),
            }],
            ..FrameAnn::default()
        },
    );
}

/// A saved file is continued only for the same clip bytes, preset,
/// parameters and field geometry; each mismatch is refused with its
/// name. (On main, `start_from` compared `sport.id` only, and every court
/// preset is `basketball`.)
#[test]
fn reopening_refuses_another_preset_clip_params_or_geometry() {
    let (sport, idx) = bb("bb-ncaa");
    let dir = temp_dir("identity");
    let sha = "1".repeat(64);
    let c = court_clip_source(&dir, &sha);
    let mut saved = empty_annotations(&c, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
    one_spot(&mut saved);
    let out = dir.join("ann/clip.json");
    format::write(&out, &saved).unwrap();
    // The same identity continues.
    let base = empty_annotations(&c, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
    assert_eq!(
        super::start_from(&out, base.clone(), &idx, None).unwrap(),
        saved
    );
    // Another preset of the same sport file: refused by preset and
    // geometry.
    let (nba, nba_idx) = bb("bb-nba");
    let base_nba = empty_annotations(&c, sport_ref(&nba, "bb-nba", &[]).unwrap(), None);
    let e = super::start_from(&out, base_nba, &nba_idx, None).unwrap_err();
    assert!(
        e.contains("preset `bb-ncaa` vs `bb-nba`") && e.contains("field geometry digest"),
        "{e}"
    );
    // Different bytes at the same path.
    let c2 = court_clip_source(&dir, &"2".repeat(64));
    let base2 = empty_annotations(&c2, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
    let e = super::start_from(&out, base2, &idx, None).unwrap_err();
    assert!(
        e.contains("clip digest") && e.contains("different bytes"),
        "{e}"
    );
    // A parameter override: refused by the parameters and the geometry.
    let params = vec![("court_length".to_owned(), "90 ft".to_owned())];
    let (short, _) = super::load_sport_with("bb-ncaa", &params).unwrap();
    let sref = sport_ref(&short, "bb-ncaa", &params).unwrap();
    assert!(
        (sref.params["court_length"] - 90.0 * 0.3048).abs() < 1e-9,
        "{:?}",
        sref.params
    );
    let base3 = empty_annotations(&c, sref, None);
    let e = super::start_from(&out, base3, &idx, None).unwrap_err();
    assert!(
        e.contains("parameters")
            && e.contains("court_length")
            && e.contains("field geometry digest"),
        "{e}"
    );
    // The geometry alone (the same names, another digest).
    let mut base4 = base.clone();
    base4.sport.field_digest = "4".repeat(64);
    let e = super::start_from(&out, base4, &idx, None).unwrap_err();
    assert!(
        e.contains("field geometry digest") && !e.contains("preset"),
        "{e}"
    );
    // The field digest is stable and geometry-only: the same preset
    // loaded twice, and the field text names every marking.
    let again = sport_ref(&sport, "bb-ncaa", &[]).unwrap();
    assert_eq!(again.field_digest, base.sport.field_digest);
    let text = notele_core::field::digest::field_text(&sport.field_model(SurfaceModel::Flat, 0));
    assert!(text.starts_with("sport basketball\nextent "));
    assert!(text.contains("marking centre_circle line centre_circle - arc "));
    assert_ne!(
        again.field_digest,
        sport_ref(&nba, "bb-nba", &[]).unwrap().field_digest
    );
    // An enumeration cannot be recorded as a number.
    let p = vec![("restricted_area".to_owned(), "false".to_owned())];
    let (s2, _) = super::load_sport_with("bb-ncaa", &p).unwrap();
    let r = sport_ref(&s2, "bb-ncaa", &p);
    assert!(r.is_ok() || r.unwrap_err().contains("enumeration"));
    let _ = std::fs::remove_dir_all(dir);
}

/// A schema_version 1 file is read and checked, but not continued: it
/// has no identity. (On main every file was version 1 and continued.)
#[test]
fn a_version_one_file_is_checked_but_not_continued() {
    let (sport, idx) = bb("bb-ncaa");
    let dir = temp_dir("v1");
    let c = court_clip_source(&dir, &"1".repeat(64));
    let mut a = empty_annotations(&c, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
    one_spot(&mut a);
    // What M2-02 wrote: no digests, parameters, split, reflections or shot.
    let mut v = format::to_json(&a);
    v["schema_version"] = serde_json::json!(1);
    v["clip"].as_object_mut().unwrap().remove("sha256");
    v["sport"].as_object_mut().unwrap().remove("params");
    v["sport"].as_object_mut().unwrap().remove("field_digest");
    for f in v["frames"].as_array_mut().unwrap() {
        f.as_object_mut().unwrap().remove("reflections");
        f.as_object_mut().unwrap().remove("shot");
    }
    let v1 = serde_json::to_string_pretty(&v).unwrap();
    let old = format::from_text(&v1).unwrap();
    assert_eq!(old.schema_version, 1);
    assert!(old.clip.sha256.is_empty() && old.sport.field_digest.is_empty());
    assert_eq!(old.frames, a.frames);
    assert!(validate(&old, &idx).is_empty());
    let out = dir.join("ann/clip.json");
    std::fs::create_dir_all(out.parent().unwrap()).unwrap();
    std::fs::write(&out, &v1).unwrap();
    let e = super::start_from(&out, a.clone(), &idx, None).unwrap_err();
    assert!(e.contains(super::NO_IDENTITY), "{e}");
    // `annotate check` still reads it (and says it has no digests).
    let ok = super::main(&["check".into(), out.display().to_string()]).unwrap();
    assert!(ok);
    // Written again it becomes version 2 with the identity it was given.
    assert!(format::to_text(&old).contains("\"schema_version\": 2"));
    let _ = std::fs::remove_dir_all(dir);
}

/// The split is fixed once saved; `--require-split` fails a file without
/// one. Reflections and the shot round-trip with the frame.
#[test]
fn split_is_fixed_and_required_on_demand() {
    let (sport, idx) = bb("bb-ncaa");
    let dir = temp_dir("split");
    let c = court_clip_source(&dir, &"1".repeat(64));
    let base = empty_annotations(&c, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
    let out = dir.join("ann/clip.json");
    let mut a = base.clone();
    one_spot(&mut a);
    a.frames
        .get_mut(&3)
        .unwrap()
        .reflections
        .push(OccluderMask {
            label: "light".into(),
            vertices: vec![(10.0, 10.0), (20.0, 10.0), (15.0, 30.0)],
        });
    a.frames.get_mut(&3).unwrap().shot = Some(format::Shot::Moving);
    format::write(&out, &a).unwrap();
    // No split saved: --require-split fails, plain check passes, and
    // --split sets it on reopen.
    let path = out.display().to_string();
    assert!(super::main(&["check".into(), path.clone()]).unwrap());
    assert!(!super::main(&["check".into(), path.clone(), "--require-split".into()]).unwrap());
    let got = super::start_from(&out, base.clone(), &idx, Some(format::Split::Tuning)).unwrap();
    assert_eq!(got.split, Some(format::Split::Tuning));
    assert_eq!(got.frames[&3].reflections.len(), 1);
    assert_eq!(got.frames[&3].shot, Some(format::Shot::Moving));
    format::write(&out, &got).unwrap();
    assert!(super::main(&["check".into(), path.clone(), "--require-split".into()]).unwrap());
    // Saved as tuning: held-out is refused, none keeps tuning.
    let e = super::start_from(&out, base.clone(), &idx, Some(format::Split::HeldOut)).unwrap_err();
    assert!(
        e.contains("tuning set, which is fixed") && e.contains("held-out is refused"),
        "{e}"
    );
    let kept = super::start_from(&out, base.clone(), &idx, None).unwrap();
    assert_eq!(kept.split, Some(format::Split::Tuning));
    // A reflection with two vertices is a located problem, like an
    // occluder's.
    let mut bad = got.clone();
    bad.frames.get_mut(&3).unwrap().reflections[0]
        .vertices
        .pop();
    let p = validate(&bad, &idx).join("\n");
    assert!(
        p.contains("frame 3 reflection 0: a polygon needs at least 3 vertices"),
        "{p}"
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// `annotate check --clip` refuses a file whose digests are not the synth
/// clip's: a tiny clip is generated in-process, annotated with the right
/// identity (accepted) and with the wrong clip digest, preset and
/// parameters (refused, each named). Needs ffprobe (the clip is opened as
/// a user would); without it the test says so and stops.
#[test]
fn check_against_a_clip_refuses_another_identity() {
    if std::process::Command::new("ffprobe")
        .arg("-version")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_err()
    {
        println!("ffprobe not found: the clip part of this test did not run");
        return;
    }
    let dir = temp_dir("checkclip");
    let clip_dir = dir.join("court");
    let (sport, _) = bb("bb-ncaa");
    let args = crate::synth::Args {
        out: clip_dir.clone(),
        preset: "bb-ncaa".into(),
        params: Vec::new(),
        seed: 3,
        frames: 2,
        options: Options {
            motion: Motion::Static,
            occluders: 0,
            surface: SurfaceChoice::Flat,
            floor: FloorKind::Hardwood,
            gloss: Some(0.0),
            blur: false,
            ..Options::default()
        },
        threads: 0,
        contact_sheet: None,
    };
    let (spec, field) = prepare(&sport, args.seed, args.frames, &args.options);
    let mut log = Vec::new();
    crate::synth::run_spec(&args, "bb-ncaa", &sport, &spec, &field, false, &mut log).unwrap();
    let c = clip::open(&clip_dir).unwrap();
    assert_eq!(c.sha256.len(), 64);
    let sref = sport_ref(&sport, "bb-ncaa", &[]).unwrap();
    let mut good = empty_annotations(&c, sref.clone(), None);
    // One crossing placed by hand exactly where the truth projects it on
    // frame 1 (so the ground-truth comparison has something to pass).
    let truth = SynthTruth::open(&clip_dir).unwrap().unwrap();
    let idx = field_index(&sport);
    let mut placed = None;
    'outer: for a in &idx.markings {
        for b in &idx.markings {
            let f = Feature::Crossing {
                a: a.id.clone(),
                b: b.id.clone(),
                which: None,
            };
            if let Ok(xy) = idx.feature_xy(&f)
                && let Some(p) = truth.project_xy(1, xy)
                && super::check::inside(p, 1920.0, 1080.0, 10.0)
            {
                placed = Some((f, p));
                break 'outer;
            }
        }
    }
    let (f, p) = placed.expect("a crossing in view on frame 1");
    good.frames.insert(
        1,
        FrameAnn {
            spots: vec![Spot {
                feature: f,
                at: Placed::at(p.u, p.v),
            }],
            ..FrameAnn::default()
        },
    );
    let out = dir.join("good.json");
    format::write(&out, &good).unwrap();
    let check = |p: &std::path::Path| {
        super::main(&[
            "check".into(),
            p.display().to_string(),
            "--clip".into(),
            clip_dir.display().to_string(),
        ])
        .unwrap()
    };
    // The right identity passes (nothing to measure is fine for check).
    assert!(check(&out), "the matching file failed");
    // Another clip's bytes, another preset, other parameters: refused.
    let mut wrong = good.clone();
    wrong.clip.sha256 = "9".repeat(64);
    let w = dir.join("wrong-clip.json");
    format::write(&w, &wrong).unwrap();
    assert!(!check(&w));
    let (nba, _) = bb("bb-nba");
    let mut wrong = good.clone();
    wrong.sport = sport_ref(&nba, "bb-nba", &[]).unwrap();
    let w = dir.join("wrong-preset.json");
    format::write(&w, &wrong).unwrap();
    assert!(!check(&w));
    let params = vec![("court_length".to_owned(), "90 ft".to_owned())];
    let (short, _) = super::load_sport_with("bb-ncaa", &params).unwrap();
    let mut wrong = good.clone();
    wrong.sport = sport_ref(&short, "bb-ncaa", &params).unwrap();
    let w = dir.join("wrong-params.json");
    format::write(&w, &wrong).unwrap();
    assert!(!check(&w));
    // `--sport` on the command line must agree with the file.
    assert!(
        !super::main(&[
            "check".into(),
            out.display().to_string(),
            "--sport".into(),
            "bb-nba".into(),
        ])
        .unwrap()
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Audit A2 (card M2-13a round 1): on main, `annotate simulate` on the
/// bb-ncaa clip of seed 1 (120 frames, mixed motion, 6 occluders, gloss
/// 0.3, frames 0, 30, 60, 90 and 119 at the default 3 px click error)
/// placed sample 0 of `restricted_area_straight#0.1` on frame 90 0.721 px
/// off. The sample was planned 1.3 px from the straight's tangent junction
/// with the restricted-area arc; the click error carried the click 0.65 px
/// past the straight's end onto the arc, whose paint continues the
/// straight to within 0.1 px, and the snap placed it on that paint 0.11 px
/// from the true line but 0.72 px beyond the marking's painted extent. The
/// same five frames are rendered here (with their mattes, as the file
/// path has them) and annotated by the same simulated clicks: nothing may
/// be placed over the limit.
#[test]
fn a2_a_sample_at_a_tangent_junction_is_not_misplaced() {
    let (sport, idx) = bb("bb-ncaa");
    let opts = Options {
        motion: Motion::Mixed,
        occluders: 6,
        surface: SurfaceChoice::Flat,
        floor: FloorKind::Hardwood,
        gloss: Some(0.3),
        ..Options::default()
    };
    let frames = [0u32, 30, 60, 90, 119];
    let (spec, field) = prepare(&sport, 1, 120, &opts);
    let scene = Scene::new(&spec, &field);
    let window = Window::full(spec.raster);
    let dir = temp_dir("a2");
    std::fs::create_dir_all(dir.join("matte")).unwrap();
    let mut cams = vec![None; 120];
    let mut vis = vec![BTreeMap::new(); 120];
    let mut lumas = Vec::new();
    for &n in &frames {
        let full = render_frame(&scene, n, Shading::Full, window, 0).unwrap();
        let clean = render_frame(&scene, n, Shading::Clean, window, 0).unwrap();
        let planar = colour::to_planar(
            &full.rgb,
            spec.raster.width,
            spec.raster.height,
            Some((spec.seed, n, &spec.noise)),
        );
        crate::synth::write_matte_pgm(
            &dir.join(format!("matte/{n:06}.pgm")),
            &full.matte,
            spec.raster.width,
            spec.raster.height,
        )
        .unwrap();
        vis[n as usize] = truth::visibility(&scene, &clean, &full.matte)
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
        cams[n as usize] = spec.camera_at(frame_time_s(n));
        lumas.push(clip::luma_of(&planar));
    }
    let t = SynthTruth::from_parts("bb-ncaa", spec.surface.clone(), cams, vis);
    let c = ClipSource {
        video: dir.join("clip.mov"),
        synth_dir: Some(dir.clone()),
        root: dir.clone(),
        rel: "audit-s1".into(),
        width: spec.raster.width,
        height: spec.raster.height,
        frames: 120,
        rate_num: 60000,
        rate_den: 1001,
        sha256: "0".repeat(64),
        notes: Vec::new(),
    };
    let base = empty_annotations(&c, sport_ref(&sport, "bb-ncaa", &[]).unwrap(), None);
    let (a, counts) = simulate::simulate(&c, &t, &idx, base, &frames, &lumas, 3.0, 1, None);
    println!(
        "{} features, {} refused, {} frames annotated",
        counts.features,
        counts.snap_failures.len(),
        a.frames.len()
    );
    assert!(counts.features - counts.snap_failures.len() >= 10);
    let (misses, errors) = t.compare(&a, &idx);
    assert!(errors.is_empty(), "{errors:?}");
    let s = stats(&misses.iter().map(|m| m.error_px).collect::<Vec<_>>());
    println!(
        "{} positions, max {:.3} px, rms {:.3} px, p95 {:.3} px",
        s.count, s.max, s.rms, s.p95
    );
    let over: Vec<String> = misses
        .iter()
        .filter(|m| m.error_px > TRUTH_LIMIT_PX)
        .map(|m| format!("frame {} {}: {:.3} px", m.frame, m.what, m.error_px))
        .collect();
    assert!(
        over.is_empty(),
        "over {TRUTH_LIMIT_PX} px:\n{}",
        over.join("\n")
    );
    let _ = std::fs::remove_dir_all(dir);
}

/// Card M2-13a round 1: a crossing under 45 degrees is refused when the
/// ground steps strongly across one of its stripes, or the stripes are of
/// opposite polarity; the same stripes nearer a right angle are placed.
#[test]
fn snap_crossing_refuses_shallow_stepped_or_mixed_crossings() {
    let x = (100.4, 80.6);
    for (deg, ok) in [(40.0f64, false), (75.0, true)] {
        // A lane corner: a light line along the pixel row crossed by a
        // light line at `deg`, with a dark fill in the quadrant between
        // them (the ground steps by far more than the line's contrast over
        // the lighter side, along one side of each line).
        let (sn, cs) = deg.to_radians().sin_cos();
        let img = render_with(200, 160, 4.0, |u, v| {
            if line_dist((u, v), x, 0.0) <= 2.0 || line_dist((u, v), x, deg) <= 2.0 {
                700.0
            } else if v > x.1 && (u - x.0) * sn - (v - x.1) * cs < 0.0 {
                150.0
            } else {
                500.0
            }
        });
        let r = snap::snap_crossing(&img, (x.0 + 2.5, x.1 - 2.0), false);
        println!("{deg} deg stepped: {r:?}");
        match (r, ok) {
            (Err(e), false) => assert!(e.contains("ground steps strongly"), "{e}"),
            (Ok(s), true) => {
                let e = (s.u - x.0).hypot(s.v - x.1);
                assert!(e < 0.3, "{deg} deg: {e} px off ({})", s.detail);
            }
            (r, _) => panic!("{deg} deg: {r:?}"),
        }
        // A dark line crossed by a light one.
        let mid = 0.5 * (BG + PAINT);
        let img = render_with(200, 160, 4.0, |u, v| {
            if line_dist((u, v), x, 0.0) <= 2.0 {
                BG
            } else if line_dist((u, v), x, deg) <= 2.0 {
                PAINT
            } else {
                mid
            }
        });
        let r = snap::snap_crossing(&img, (x.0 + 2.5, x.1 - 2.0), false);
        println!("{deg} deg mixed: {r:?}");
        match (r, ok) {
            (Err(e), false) => assert!(e.contains("opposite polarity"), "{e}"),
            (Ok(s), true) => {
                let e = (s.u - x.0).hypot(s.v - x.1);
                assert!(
                    e < crossing_tol_px(0.0, deg),
                    "{deg} deg: {e} px off ({})",
                    s.detail
                );
            }
            (r, _) => panic!("{deg} deg mixed: {r:?}"),
        }
    }
}

// ---------------------------------------------------------------------------
// Card t_6f054248: snap on court paint seen from fresh seeds (the D-061
// tuning rows of card M2-15)
// ---------------------------------------------------------------------------

/// A lane fill seen end-on is a wide dark band; the free-throw line at its
/// edge can be far thinner than a pixel. A click at the band's edge is
/// refused, not moved to the band's middle (main moved such clicks 14 to
/// 20 px on seeds 61106 and 63003); a click in the band's middle still
/// snaps, and so does an outer-quarter click on a line on plain ground.
#[test]
fn snap_line_refuses_a_click_at_the_edge_of_a_wide_band() {
    let (top, bottom) = (181.3, 215.7);
    let mid = 0.5 * (top + bottom);
    let img = render_with(400, 400, 4.0, |_, v| {
        if v < top {
            560.0
        } else if v <= bottom {
            160.0
        } else {
            620.0
        }
    });
    for click_v in [bottom + 0.6, bottom - 0.8, top + 1.0] {
        let r = snap::snap_line(&img, (200.0, click_v), None, false);
        match r {
            Err(e) => assert!(e.contains("nearer its edge than its middle"), "{e}"),
            Ok(s) => panic!(
                "click at v {click_v}: moved {:.1} px to v {:.2} ({})",
                (s.v - click_v).abs(),
                s.v,
                s.detail
            ),
        }
    }
    for click_v in [mid + 0.4, mid - 6.0] {
        let s = snap::snap_line(&img, (200.0, click_v), None, false)
            .unwrap_or_else(|e| panic!("click at v {click_v}: {e}"));
        assert!((s.v - mid).abs() < 0.2, "{} ({})", s.v, s.detail);
    }
    // On plain ground a line keeps the M2-03 reach: an 8 px line snaps from
    // a click in its outer quarter, a 3 px line from one 3 px off centre.
    let img = render(200, 160, 4.0, |_, v| (v - 80.3).abs() <= 4.0);
    for click_v in [82.1, 82.9, 84.9] {
        let s = snap::snap_line(&img, (100.0, click_v), None, false).unwrap();
        assert!((s.v - 80.3).abs() < LINE_TOL_PX, "{} ({})", s.v, s.detail);
    }
    let img = render(200, 160, 4.0, |_, v| (v - 80.3).abs() <= 1.5);
    let s = snap::snap_line(&img, (100.0, 83.3), None, false).unwrap();
    assert!((s.v - 80.3).abs() < LINE_TOL_PX, "{} ({})", s.v, s.detail);
}

/// Frame `frame` of the shot `synth <args>` renders, as a one-frame clip
/// with its truth (frame 0 of the clip is `frame` of the shot).
fn rendered_shot_frame(
    sport: &SportDefinition,
    preset: &str,
    args: &str,
    frame: u32,
    dir: &std::path::Path,
) -> (SynthTruth, ClipSource, Luma) {
    let mut raw: Vec<String> = args.split_whitespace().map(str::to_owned).collect();
    raw.extend(["--out".to_owned(), dir.display().to_string()]);
    let (a, edits) = crate::synth::parse_calibration(&raw).unwrap();
    let (mut spec, field) = prepare(sport, a.seed, a.frames, &a.options);
    spec.apply_calibration(&edits).unwrap();
    let scene = Scene::new(&spec, &field);
    let window = Window::full(spec.raster);
    let full = render_frame(&scene, frame, Shading::Full, window, 0).unwrap();
    let clean = render_frame(&scene, frame, Shading::Clean, window, 0).unwrap();
    let planar = colour::to_planar(
        &full.rgb,
        spec.raster.width,
        spec.raster.height,
        Some((spec.seed, frame, &spec.noise)),
    );
    std::fs::create_dir_all(dir.join("matte")).unwrap();
    crate::synth::write_matte_pgm(
        &dir.join("matte/000000.pgm"),
        &full.matte,
        spec.raster.width,
        spec.raster.height,
    )
    .unwrap();
    let vis: BTreeMap<String, f64> = truth::visibility(&scene, &clean, &full.matte)
        .into_iter()
        .map(|v| {
            let f = if v.coverage_px > 0.0 {
                v.visible_px / v.coverage_px
            } else {
                0.0
            };
            (v.id, f)
        })
        .collect();
    let cam = spec.camera_at(frame_time_s(frame));
    let t = SynthTruth::from_parts(preset, spec.surface.clone(), vec![cam], vec![vis]);
    let c = ClipSource {
        video: dir.join("clip.mov"),
        synth_dir: Some(dir.to_path_buf()),
        root: dir.to_path_buf(),
        rel: format!("{preset}-s{}-f{frame}", a.seed),
        width: spec.raster.width,
        height: spec.raster.height,
        frames: 1,
        rate_num: 60000,
        rate_den: 1001,
        sha256: "0".repeat(64),
        notes: Vec::new(),
    };
    (t, c, clip::luma_of(&planar))
}

/// Frames of the M2-15 D-061 tuning seeds (card t_55b72da9 round 21) where
/// the snap placed paint other than the one clicked, with the shots'
/// `synth` arguments from `scripts/calib-synth-proof.sh`: an inner centre
/// circle on the centre-disc fill crossed at 62 and 76 degrees (63005,
/// 63104: 1.6 and 2.5 px), a lane fill's edge taken for its middle (61106:
/// the free-throw line moved 18 to 20 px), the apron strip behind a far end
/// line taken for the line (61101: 3.0 px). Simulated clicks at the default
/// click error (one draw, each shot in its own thread): every position placed is within the
/// truth limit (a refusal is allowed; a wrong snap is not).
///
/// The free-throw circle and the restricted-area arc on 61106, and the
/// restricted-area arc on 61005's pan, are team colour on the team-colour
/// lane fill: invisible there, so clicks on them land on the fill's 33 to
/// 37 px band. The snap took the band (1.7 to 6.2 px off) until card
/// t_6f054248 round 2 made it refuse a wide stepped band
/// (`PAINTED_AREA_PX`); now they refuse like the rest.
#[test]
fn fresh_court_seeds_snap_within_truth_or_refuse() {
    const SHOTS: [(&str, &str); 5] = [
        (
            "bb-nba",
            "--preset bb-nba --seed 63104 --motion pan --focal 2500 --frames 60 --occluders 0",
        ),
        (
            "bb-nba",
            "--preset bb-nba --seed 63005 --motion pan --focal 2500 --frames 60 --occluders 0",
        ),
        (
            "bb-ncaa",
            "--preset bb-ncaa --seed 61106 --motion static --focal 2800 --aim -11.43,0 --frames 48 --occluders 4",
        ),
        (
            "bb-ncaa",
            "--preset bb-ncaa --seed 61101 --motion static --focal 1800 --aim 0,0 --frames 30 --occluders 4",
        ),
        (
            "bb-ncaa",
            "--preset bb-ncaa --seed 61005 --motion pan --focal 2500 --frames 60 --occluders 0",
        ),
    ];
    let bad = each_shot(&SHOTS, |i, &(preset, args)| {
        let mut bad = Vec::new();
        let frame = 0;
        let (sport, idx) = bb(preset);
        let dir = temp_dir(&format!("t6f-{i}"));
        let (t, c, luma) = rendered_shot_frame(&sport, preset, args, frame, &dir);
        // One draw: every defect this pins failed on draw 1 (main, e8eb201).
        for draw in 1..=1u64 {
            let base = empty_annotations(&c, sport_ref(&sport, preset, &[]).unwrap(), None);
            let (a, counts) = simulate::simulate(
                &c,
                &t,
                &idx,
                base,
                &[0],
                std::slice::from_ref(&luma),
                3.0,
                draw,
                None,
            );
            let (misses, errors) = t.compare(&a, &idx);
            assert!(errors.is_empty(), "{errors:?}");
            println!(
                "{} draw {draw}: {} features, {} refused, {} positions, max {:.3} px",
                c.rel,
                counts.features,
                counts.snap_failures.len(),
                misses.len(),
                misses.iter().map(|m| m.error_px).fold(0.0, f64::max)
            );
            for m in misses.iter().filter(|m| m.error_px > TRUTH_LIMIT_PX) {
                bad.push(format!(
                    "{} draw {draw}: {} is {:.3} px off",
                    c.rel, m.what, m.error_px
                ));
            }
        }
        let _ = std::fs::remove_dir_all(dir);
        bad
    });
    assert!(
        bad.is_empty(),
        "over {TRUTH_LIMIT_PX} px:\n{}",
        bad.join("\n")
    );
}

/// An end line crossing a lane line beside the lane fill (seed 63003, the
/// pan's frame 20; card t_6f054248 round 2): the lane line and the fill
/// edge beside it read as one 10 px band, and a click 2.9 px from the
/// crossing, 5.8 px from the band's middle, was placed 6.95 px off at the
/// band's crossing with the end line. That snap must refuse (or land
/// within the limit), and so must clicks 2 px from the crossing.
#[test]
fn crossing_click_at_the_edge_of_a_wide_band_refuses() {
    let shot: ClickShot = (
        "bb-nba",
        "--preset bb-nba --seed 63003 --motion pan --focal 2500 --frames 60 --occluders 0",
        20,
        vec![((994.02, 450.89), "end_line#1", "lane_line#1.0")],
    );
    let bad = crossing_clicks_within_truth(&shot);
    assert!(bad.is_empty(), "{bad:?}");
}

/// Crossings where e8eb201 placed the point 0.5 to 0.9 px off (card
/// t_6f054248 review round 1): the free-throw line and the free-throw
/// circle on seed 83003, at 61 to 64 degrees, with the lane fill beyond the
/// line (the out-of-sample sweep's three misses, at the clicks it drew),
/// and the free-throw line and a lane line on seed 63001 at 45 degrees
/// (0.548 px). Each line's cross-sections nearest the crossing took their
/// background from the far side of the other stripe, so they read a step
/// from the lane fill that is not under them and sat 0.2 to 0.4 px off.
/// Each click either refuses or lands within the truth limit, and so do
/// clicks 2 px from each crossing.
#[test]
fn crossings_beside_a_lane_fill_snap_within_truth_or_refuse() {
    const WIDE: &str = "--preset bb-nba --seed 83003 --motion static --focal 1900 --aim 0,0 --frames 30 --occluders 4";
    const SWEEP: &str = "--preset bb-nba --seed 83003 --motion sweep --steps 5 --focal-range 1800:6000 --aim -8.535,0 --frames 102 --occluders 0";
    const MEDIUM: &str = "--preset bb-nba --seed 63001 --motion static --focal 2800 --aim -11.43,0 --frames 48 --occluders 4";
    let shots: [ClickShot; 4] = [
        (
            "bb-nba",
            WIDE,
            0,
            vec![((219.71, 502.71), "free_throw_line#0", "free_throw_circle#0")],
        ),
        (
            "bb-nba",
            WIDE,
            5,
            vec![((219.62, 506.45), "free_throw_line#0", "free_throw_circle#0")],
        ),
        (
            "bb-nba",
            SWEEP,
            3,
            vec![((912.09, 601.43), "free_throw_line#0", "free_throw_circle#0")],
        ),
        (
            "bb-nba",
            MEDIUM,
            15,
            vec![
                ((1469.55, 563.99), "free_throw_line#0", "lane_line#0.1"),
                ((993.38, 787.09), "free_throw_line#0", "lane_line#0.0"),
            ],
        ),
    ];
    let bad = each_shot(&shots, |_, shot| crossing_clicks_within_truth(shot));
    assert!(
        bad.is_empty(),
        "over {TRUTH_LIMIT_PX} px:\n{}",
        bad.join("\n")
    );
}

/// The division line crossing the centre circle where the circle, seen low
/// or obliquely, is a flat ellipse whose tip lies on the line (card
/// t_6f054248 review round 2: placed 4.11 px off on seed 54001's pan frame
/// 59, 3.68 px on 56003's sweep frame 39, and 2.73 px on 91002's tight
/// frame 10, at the clicks the sweeps drew). The circle's cross-sections
/// nearest the line are lost to it, and its fits, extended over the tip,
/// met the line (or each other: the circle's two halves in a V) off the
/// crossing. Each click refuses or lands within the truth limit, and so do
/// clicks 2 px from each crossing.
#[test]
fn centre_circle_tip_on_the_division_line_refuses() {
    let shots: [ClickShot; 3] = [
        (
            "bb-ncaa",
            "--preset bb-ncaa --seed 54001 --motion pan --focal 2500 --frames 60 --occluders 0",
            59,
            vec![((605.575, 644.650), "division_line", "centre_circle")],
        ),
        (
            "bb-nba",
            "--preset bb-nba --seed 56003 --motion sweep --steps 5 --focal-range 1800:6000 --aim -8.535,0 --frames 102 --occluders 0",
            39,
            vec![((685.182, 750.230), "division_line", "centre_circle")],
        ),
        (
            "bb-ncaa",
            "--preset bb-ncaa --seed 91002 --motion static --focal 4200 --aim 8.535,0 --frames 30 --occluders 4",
            10,
            vec![((540.89, 290.12), "division_line", "centre_circle")],
        ),
    ];
    let bad = each_shot(&shots, |_, shot| crossing_clicks_within_truth(shot));
    assert!(
        bad.is_empty(),
        "over {TRUTH_LIMIT_PX} px:\n{}",
        bad.join("\n")
    );
}

/// A crossing click: (click, marking, marking).
type Click = ((f64, f64), &'static str, &'static str);
/// A rendered shot frame with crossing clicks on it: (preset, `synth`
/// arguments, frame, clicks).
type ClickShot = (&'static str, &'static str, u32, Vec<Click>);

/// `check` run on every shot, each in its own thread, and the failures it
/// returns.
fn each_shot<S: Sync>(shots: &[S], check: impl Fn(usize, &S) -> Vec<String> + Sync) -> Vec<String> {
    std::thread::scope(|sc| {
        let check = &check;
        let threads: Vec<_> = shots
            .iter()
            .enumerate()
            .map(|(i, s)| sc.spawn(move || check(i, s)))
            .collect();
        threads
            .into_iter()
            .flat_map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e)))
            .collect()
    })
}

/// Margin rendered around each click, pixels. The snap reads within about
/// this of a click (its widest window, `RADII`, is 128 px); at 160 and at
/// 288 px every snap of the tests below reads the same as on the full
/// frame (card t_6f054248 round 3).
const CLICK_RENDER_MARGIN_PX: u32 = 160;

/// Frame `frame` of the shot `synth <args>`, its full shading only, and
/// only within `CLICK_RENDER_MARGIN_PX` of each of `around` (black
/// elsewhere): enough to snap those clicks, a few times cheaper than the
/// whole frame. A window renders the same pixels as the full frame
/// (synth's `rendering_is_deterministic_across_reruns_and_threads`), and the
/// sensor noise is keyed on the absolute pixel, so the snapped pixels are
/// those of the full render. With its camera.
fn rendered_shot_luma(
    sport: &SportDefinition,
    preset: &str,
    args: &str,
    frame: u32,
    around: &[(f64, f64)],
) -> (SynthTruth, Luma) {
    let mut raw: Vec<String> = args.split_whitespace().map(str::to_owned).collect();
    raw.extend(["--out".to_owned(), "unused".to_owned()]);
    let (a, edits) = crate::synth::parse_calibration(&raw).unwrap();
    let (mut spec, field) = prepare(sport, a.seed, a.frames, &a.options);
    spec.apply_calibration(&edits).unwrap();
    let scene = Scene::new(&spec, &field);
    let (w, h) = (spec.raster.width, spec.raster.height);
    let mut rgb = vec![[0.0; 3]; w as usize * h as usize];
    for &(u, v) in around {
        let span = |c: f64, n: u32| {
            let lo = (c.floor().max(0.0) as u32).saturating_sub(CLICK_RENDER_MARGIN_PX);
            let hi = (c.ceil().max(0.0) as u32 + CLICK_RENDER_MARGIN_PX).min(n);
            (lo, hi - lo)
        };
        let ((x0, width), (y0, height)) = (span(u, w), span(v, h));
        let win = Window {
            x0,
            y0,
            width,
            height,
        };
        let out = render_frame(&scene, frame, Shading::Full, win, 0).unwrap();
        for (j, row) in out.rgb.chunks(width as usize).enumerate() {
            let at = (y0 as usize + j) * w as usize + x0 as usize;
            rgb[at..at + width as usize].copy_from_slice(row);
        }
    }
    let planar = colour::to_planar(&rgb, w, h, Some((spec.seed, frame, &spec.noise)));
    let cam = spec.camera_at(frame_time_s(frame));
    let t = SynthTruth::from_parts(
        preset,
        spec.surface.clone(),
        vec![cam],
        vec![BTreeMap::new()],
    );
    (t, clip::luma_of(&planar))
}

/// Renders the shot frame and snaps each click as a crossing, and four
/// more 2 px from the crossing (left, right, above, below): every one
/// placed must be within the truth limit (a refusal is allowed). The
/// failures, one line each. Clicks only: a simulated annotation of the
/// whole frame costs about a minute in the debug build, and with one per
/// frame the CI job ran past its timeout (card t_6f054248 review round 2).
fn crossing_clicks_within_truth(shot: &ClickShot) -> Vec<String> {
    let (preset, args, frame, clicks) = shot;
    let (sport, idx) = bb(preset);
    let around: Vec<(f64, f64)> = clicks.iter().map(|c| c.0).collect();
    let (t, luma) = rendered_shot_luma(&sport, preset, args, *frame, &around);
    let rel = format!("{preset} {args} frame {frame}");
    let mut bad = Vec::new();
    for &(click, a, b) in clicks {
        let curved = [a, b]
            .iter()
            .any(|id| idx.get(id).is_some_and(|m| m.arc.is_some()));
        let truth: Vec<(f64, f64)> = idx
            .crossing_candidates(a, b)
            .unwrap()
            .iter()
            .filter_map(|xy| t.project_xy(0, *xy))
            .map(|p| (p.u, p.v))
            .collect();
        let off = |u: f64, v: f64| {
            truth
                .iter()
                .map(|p| (p.0 - u).hypot(p.1 - v))
                .fold(f64::INFINITY, f64::min)
        };
        let near = truth
            .iter()
            .copied()
            .min_by(|p, q| {
                (p.0 - click.0)
                    .hypot(p.1 - click.1)
                    .total_cmp(&(q.0 - click.0).hypot(q.1 - click.1))
            })
            .unwrap();
        assert!(
            off(click.0, click.1) < 3.0,
            "{rel}: {click:?} is not on {a} x {b}"
        );
        let around = [(-2.0, 0.0), (2.0, 0.0), (0.0, -2.0), (0.0, 2.0)]
            .map(|(du, dv)| (near.0 + du, near.1 + dv));
        for k in std::iter::once(click).chain(around) {
            match snap::snap_crossing(&luma, k, curved) {
                Ok(s) => {
                    let e = off(s.u, s.v);
                    println!("{rel}: {a} x {b} at {k:?}: {e:.3} px ({})", s.detail);
                    if e > TRUTH_LIMIT_PX {
                        bad.push(format!("{rel}: {a} x {b} at {k:?} is {e:.3} px off"));
                    }
                }
                Err(e) => println!("{rel}: {a} x {b} at {k:?}: refused ({e})"),
            }
        }
    }
    bad
}

// ---------------------------------------------------------------------------
// Audit A8 (annotation side, card M2-13a round 2): a video file is judged
// by the camera-file classifier before it opens
// ---------------------------------------------------------------------------

/// A few frames of `testsrc2` at 1920x1080 encoded with `codec_args` (as
/// the ingest tests build their fixtures).
fn a8_lavfi(out: &std::path::Path, size_rate: &str, codec_args: &[&str]) {
    let st = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2={size_rate}"))
        .args(["-frames:v", "4"])
        .args(codec_args)
        .arg(out)
        .stdin(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "ffmpeg could not write {}", out.display());
}

const A8_HD5994: &str = "size=1920x1080:rate=60000/1001";
const A8_BT709: [&str; 8] = [
    "-color_range",
    "tv",
    "-color_primaries",
    "bt709",
    "-color_trc",
    "bt709",
    "-colorspace",
    "bt709",
];

/// NOT RUN without the FFmpeg tools, unless CI requires them.
fn a8_tools_or_not_run() -> bool {
    if crate::synth::fileio::tools_present() {
        return true;
    }
    assert!(
        std::env::var_os("NOTELE_REQUIRE_FFMPEG").is_none(),
        "{}",
        crate::synth::fileio::NOT_RUN_REASON
    );
    println!("NOT RUN: {}", crate::synth::fileio::NOT_RUN_REASON);
    false
}

/// Fixtures built with ffmpeg (judged by what ffprobe reports of them, as
/// the audit did): interlaced, 29.97 progressive, full-range v210,
/// PQ-tagged v210 and high-bitrate H.264 are refused by `clip::open`;
/// tagged ProRes 422 HQ and untagged v210 open, the untagged one with the
/// classifier's assumption note. On main every one of them opened a
/// session.
#[test]
fn a8_a_video_file_is_judged_before_it_opens() {
    if !a8_tools_or_not_run() {
        return;
    }
    let d = temp_dir("a8");
    fn prores(extra: &[&'static str]) -> Vec<&'static str> {
        let mut v = vec![
            "-pix_fmt",
            "yuv422p10le",
            "-c:v",
            "prores_ks",
            "-profile:v",
            "3",
        ];
        v.extend_from_slice(&A8_BT709);
        v.extend_from_slice(extra);
        v
    }
    // Opens: ProRes 422 HQ tagged BT.709 limited.
    let good = d.join("prores-hq.mov");
    a8_lavfi(&good, A8_HD5994, &prores(&[]));
    let c = clip::open(&good).unwrap_or_else(|e| panic!("ProRes HQ refused: {e}"));
    assert_eq!((c.width, c.height, c.frames), (1920, 1080, 4));
    // ProRes keeps only the tags its encoder writes: the note is there
    // exactly when ffprobe reports something untagged.
    let pv = crate::ingest::probe::probe(&good).unwrap().video.unwrap();
    let tagged = !pv.color_range.is_empty()
        && !pv.color_primaries.is_empty()
        && !pv.color_transfer.is_empty()
        && !pv.color_space.is_empty();
    let noted = c
        .notes
        .iter()
        .any(|n| n.starts_with(crate::ingest::classify::UNTAGGED_NOTE));
    assert_eq!(noted, !tagged, "tags {pv:?}, notes {:?}", c.notes);
    println!(
        "ProRes HQ opened; ffprobe tags complete: {tagged}; notes {:?}",
        c.notes
    );
    // Opens with the assumption note: v210 with no colour tags (judged by
    // what ffprobe reports: this ffmpeg may tag it anyway).
    let untagged = d.join("untagged-v210.mov");
    a8_lavfi(
        &untagged,
        A8_HD5994,
        &["-pix_fmt", "yuv422p10le", "-c:v", "v210"],
    );
    let p = crate::ingest::probe::probe(&untagged).unwrap();
    let v = p.video.clone().unwrap();
    let c = clip::open(&untagged).unwrap_or_else(|e| panic!("untagged v210 refused: {e}"));
    if v.color_range.is_empty() || v.color_primaries.is_empty() {
        assert!(
            c.notes
                .iter()
                .any(|n| n.starts_with(crate::ingest::classify::UNTAGGED_NOTE)),
            "{:?}",
            c.notes
        );
        println!("untagged v210 opened with: {:?}", c.notes);
    } else {
        println!(
            "note: this ffmpeg tagged the v210 file ({}, {}); the assumption line was not exercised",
            v.color_range, v.color_primaries
        );
    }
    // Refused, with the classifier's reasons.
    let refuse = |name: &str, args: &[&str], want: &str, judged: Option<(&str, &str)>| {
        let f = d.join(name);
        a8_lavfi(&f, A8_HD5994, args);
        if let Some((field, value)) = judged {
            let p = crate::ingest::probe::probe(&f).unwrap();
            let v = p.video.clone().unwrap();
            let got = match field {
                "color_range" => v.color_range.clone(),
                "color_transfer" => v.color_transfer.clone(),
                "color_space" => v.color_space.clone(),
                "field_order" => v.field_order.clone(),
                _ => String::new(),
            };
            let ok = if field == "field_order" {
                matches!(got.as_str(), "tt" | "bb" | "tb" | "bt")
            } else {
                got == value
            };
            if !ok {
                println!(
                    "note: ffprobe reports {field} {got:?} for {name}, not {value:?}: not exercised"
                );
                return;
            }
        }
        match clip::open(&f) {
            Err(e) => assert!(e.contains(want), "{name}: {e}"),
            Ok(_) => panic!("{name} opened"),
        }
    };
    refuse(
        "interlaced.mov",
        &prores(&[
            "-vf",
            "tinterlace=interleave_top,setfield=tff",
            "-flags",
            "+ildct+ilme",
        ]),
        "interlaced",
        Some(("field_order", "tt")),
    );
    let mut p2997 = prores(&[]);
    p2997.splice(0..0, ["-r", "30000/1001"]);
    refuse("p2997.mov", &p2997, "set the camera to 59.94 fps", None);
    // A camera format the ingest accepts: refused until ingested; and the
    // full-range case (this FFmpeg writes no range tag for v210 or ProRes
    // in QuickTime, so the file ffprobe reports as `pc` is an H.264 one;
    // the classifier's range rule runs before the format rule).
    let x264 = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdin(std::process::Stdio::null())
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).contains(" libx264 "))
        .unwrap_or(false);
    if x264 {
        refuse(
            "camera.mp4",
            &["-pix_fmt", "yuv420p", "-c:v", "libx264", "-qp", "1"],
            clip::INGEST_FIRST,
            None,
        );
        refuse(
            "fullrange.mp4",
            &[
                "-pix_fmt",
                "yuv420p",
                "-c:v",
                "libx264",
                "-qp",
                "1",
                "-color_range",
                "pc",
            ],
            "full range",
            Some(("color_range", "pc")),
        );
    } else {
        println!(
            "note: ffmpeg has no libx264 encoder; the ingest-first and full-range cases were not exercised"
        );
    }
    // HDR tags: ProRes keeps the matrix tag; the transfer tag given to
    // ffmpeg does not survive encoding here, so the refusal is judged on
    // what ffprobe reports (the BT.2020 matrix).
    refuse(
        "pq.mov",
        &prores(&[
            "-color_primaries",
            "bt2020",
            "-color_trc",
            "smpte2084",
            "-colorspace",
            "bt2020nc",
        ]),
        "BT.2020",
        Some(("color_space", "bt2020nc")),
    );
    let _ = std::fs::remove_dir_all(d);
}

/// The footage-day check (RUNBOOK step 10): `annotate check --clip` takes a
/// video file too, binds the annotation file to its bytes, length, raster
/// and rate, and refuses another clip's file. Before this a video file was
/// an error (`not a synth clip directory`), so a real clip's identity could
/// not be checked from the command line.
#[test]
fn check_against_a_video_file_binds_its_identity() {
    if !a8_tools_or_not_run() {
        return;
    }
    let d = temp_dir("checkvideo");
    let mut args = vec![
        "-pix_fmt",
        "yuv422p10le",
        "-c:v",
        "prores_ks",
        "-profile:v",
        "3",
    ];
    args.extend_from_slice(&A8_BT709);
    let mov = d.join("cam1-wide-001.mov");
    a8_lavfi(&mov, A8_HD5994, &args);
    let other = d.join("cam1-wide-002.mov");
    let mut moved = args.clone();
    moved.extend_from_slice(&["-vf", "hflip"]);
    a8_lavfi(&other, A8_HD5994, &moved);
    let c = clip::open(&mov).unwrap();
    let (sport, _) = bb("bb-ncaa");
    let sref = sport_ref(&sport, "bb-ncaa", &[]).unwrap();
    let ann = empty_annotations(&c, sref, None);
    let file = d.join("cam1-wide-001.json");
    format::write(&file, &ann).unwrap();
    let check = |clip: &std::path::Path| {
        super::main(&[
            "check".into(),
            file.display().to_string(),
            "--sport".into(),
            "bb-ncaa".into(),
            "--clip".into(),
            clip.display().to_string(),
        ])
        .unwrap()
    };
    assert!(check(&mov), "the clip's own file failed");
    assert!(!check(&other), "another clip's bytes passed");
    let mut short = ann.clone();
    short.clip.frames = 3;
    format::write(&file, &short).unwrap();
    assert!(!check(&mov), "a wrong clip length passed");
    let _ = std::fs::remove_dir_all(d);
}

/// A video file needs `--sport`: no football default (audit A8). A synth
/// clip still defaults to its own preset.
#[test]
fn a8_a_video_file_needs_a_sport() {
    let e = super::sport_for(None, &[], None).unwrap_err();
    assert!(
        e.contains("choose the court preset") && e.contains("bb-ncaa"),
        "{e}"
    );
    let (sport, r) = super::sport_for(Some("bb-nfhs"), &[], None).unwrap();
    assert_eq!((sport.id(), r.preset.as_str()), ("basketball", "bb-nfhs"));
}

/// Card MB-03a: annotate's `--sport` takes the baseball names of the shared
/// prefix table (the built-in baseball file with that preset, recorded as
/// given); a bare prefix or an unknown preset is refused with a message
/// naming it, and the court names behave as before.
#[test]
fn baseball_names_load_through_the_prefix_table() {
    for p in ["ncaa", "nfhs", "mlb"] {
        let name = format!("bsb-{p}");
        let (sport, recorded) = load_sport(&name).unwrap();
        assert_eq!(sport.id(), "baseball", "{name}");
        assert_eq!(recorded, name);
        let (synth_name, r) = crate::synth::resolve_preset_with(&name, &[]).unwrap();
        assert_eq!(synth_name, name);
        let from_file = crate::synth::load_sport(&r).unwrap();
        assert_eq!(
            sport.field_model(SurfaceModel::Flat, 0).markings.len(),
            from_file.field_model(SurfaceModel::Flat, 0).markings.len(),
            "{name}: annotate and synth load the same preset"
        );
    }
    let e = load_sport("bsb-").unwrap_err();
    assert!(e.contains("'bsb-'") && e.contains("baseball.toml"), "{e}");
    let e = load_sport("bsb-xyz").unwrap_err();
    assert!(e.contains("baseball") && e.contains("xyz"), "{e}");
    assert!(load_sport("bb-ncaa").is_ok_and(|(s, r)| s.id() == "basketball" && r == "bb-ncaa"));
}
