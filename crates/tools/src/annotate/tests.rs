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
use notele_core::field::MarkingClass;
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
    let mut y = Vec::with_capacity(w * h);
    let mut state = 0x1234_5678_u64;
    for j in 0..h {
        for i in 0..w {
            let mut c = 0u32;
            for a in 0..16 {
                for b in 0..16 {
                    let u = i as f64 + (f64::from(a) + 0.5) / 16.0;
                    let v = j as f64 + (f64::from(b) + 0.5) / 16.0;
                    c += u32::from(inside(u, v));
                }
            }
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            let r = ((state >> 33) as f64 / f64::from(1u32 << 31)) - 0.5;
            y.push((BG + (PAINT - BG) * f64::from(c) / 256.0 + noise * 2.0 * r) as f32);
        }
    }
    Luma::new(w, h, y)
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
            d < 0.05,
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
    let s = snap::snap_line(
        &img,
        click,
        Some((10f64.to_radians().cos(), 10f64.to_radians().sin())),
    )
    .unwrap();
    assert!(
        line_dist((s.u, s.v), (100.0, 80.0), 10.0) < 0.05,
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
        assert!(e < 0.08, "{d1}/{d2}: {e} px off ({})", s.detail);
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
    assert!((s.u - x.0).hypot(s.v - x.1) < 0.1, "{}", s.detail);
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
    assert!((v["u"].as_f64().unwrap() - x.0).abs() < 0.05);
    assert!((v["v"].as_f64().unwrap() - x.1).abs() < 0.05);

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
