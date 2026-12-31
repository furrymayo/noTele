//! Tests of `synth motion` (card MB-06a): the model file against
//! docs/ACCEPTANCE.md §11.1, overrides, sweep arithmetic, the stand-in, the
//! track's timeline and draws, the head geometry, the shimmer field's
//! statistics, and determinism over seeds and thread counts on a tiny
//! raster.

use super::model::{LEVELS, OpcamModel};
use super::shimmer::Shimmer;
use super::track::{Phase, Track, draw_stream};
use super::*;
use notele_core::camera::Projection;
use notele_core::geometry::{FieldPoint, ImageSize};

fn model() -> OpcamModel {
    OpcamModel::default_model().unwrap()
}

/// The `SYN-BSB-OPCAM` table of docs/ACCEPTANCE.md §11.1, restated here:
/// the committed model file must carry exactly these ranges.
const ACCEPTANCE_TABLE: [(&str, f64, f64); 19] = [
    ("reframe.pan_offset_ft", 0.0, 8.0),
    ("reframe.tilt_offset_ft", 0.0, 2.0),
    ("zoom.frame_width_ft", 12.0, 35.0),
    ("zoom.step", 1.0, 2.0),
    ("return.spread_pan_tilt_fw", 0.0, 5.0),
    ("return.spread_zoom", 0.0, 5.0),
    ("corrections.drift_px", 0.0, 30.0),
    ("corrections.delivery_s", 1.0, 2.0),
    ("corrections.rate_px_s", 0.0, 40.0),
    ("corrections.zoom_creep", 0.0, 1.0),
    ("shake.amplitude_px", 0.0, 3.0),
    ("shake.frequency_hz", 1.0, 15.0),
    ("shimmer.displacement_px", 0.0, 1.5),
    ("shimmer.correlation_px", 20.0, 200.0),
    ("shimmer.frequency_hz", 0.5, 5.0),
    ("lighting.time_since_references_h", 0.0, 3.5),
    ("lighting.dusk_min", 20.0, 60.0),
    ("lighting.cloud_step_stops", 0.0, 2.0),
    ("lighting.cloud_step_s", 0.5, 5.0),
];

#[test]
fn model_file_ranges_equal_the_acceptance_table() {
    let m = model();
    assert_eq!(m.name, "cf-operated");
    assert_eq!(m.params.len(), ACCEPTANCE_TABLE.len());
    for (key, lo, hi) in ACCEPTANCE_TABLE {
        let p = m.param(key).unwrap_or_else(|| panic!("{key} missing"));
        assert_eq!((p.lo, p.hi), (lo, hi), "{key}");
        assert_eq!(p.mid, 0.5 * (lo + hi), "{key}: mid");
        assert_eq!(p.value, p.mid, "{key}: default value is mid");
        assert!(!p.unit.is_empty() && !p.row.is_empty() && !p.definition.is_empty());
    }
    // Lighting is MB-03a's: ranged for the report, not rendered or swept.
    for p in &m.params {
        assert_eq!(
            p.group == "lighting",
            p.rendered_by.as_deref() == Some("MB-03a")
        );
    }
    assert!(!m.param("corrections.delivery_s").unwrap().judged);
    assert_eq!(m.choice("model.label").unwrap(), "synthetic");
}

#[test]
fn overrides_change_values_and_choices_and_are_recorded() {
    let mut m = model();
    m.apply_override("shake.amplitude_px", "2.25").unwrap();
    m.apply_override("timeline.batters", "L,R,L").unwrap();
    m.apply_override("timeline.lead_in_s", "0.1").unwrap();
    m.apply_override("events.whip.enabled", "true").unwrap();
    assert_eq!(m.value("shake.amplitude_px"), 2.25);
    assert_eq!(m.batters(), ["L", "R", "L"]);
    assert_eq!(m.num("timeline.lead_in_s"), 0.1);
    assert!(m.flag("events.whip.enabled"));
    assert_eq!(m.overrides.len(), 4);
    assert_eq!(m.values_json()["shake.amplitude_px"], 2.25);
    for bad in [
        ("nope.x", "1"),
        ("model.label", "real"),
        ("shake.amplitude_px", "abc"),
        ("timeline.batters", "L,X"),
        ("events.whip.enabled", "maybe"),
        ("timeline.reframe_s", "-1"),
    ] {
        assert!(m.clone().apply_override(bad.0, bad.1).is_err(), "{bad:?}");
    }
    // The manifest's record rebuilds the same model.
    let back = OpcamModel::from_json(&m.to_json()).unwrap();
    assert_eq!(back, m);
    // The label is fixed.
    let relabel = super::model::DEFAULT_MODEL.replace("label = \"synthetic\"", "label = \"real\"");
    assert!(OpcamModel::parse(&relabel, "t").is_err());
}

#[test]
fn sweep_levels_joint_worst_and_seeds() {
    let m = model();
    let p = m.param("shimmer.correlation_px").unwrap();
    let levels: Vec<f64> = (0..LEVELS).map(|k| p.level(k)).collect();
    assert_eq!(levels, [20.0, 65.0, 110.0, 155.0, 200.0]);
    let plans = sweep_plans(
        &m,
        &["shake".to_owned(), "joint-worst".to_owned()],
        &[0, 1, 2, 3, 4],
        7,
    )
    .unwrap();
    assert_eq!(plans.len(), 6);
    let shake = plans.iter().find(|p| p.path == "shake/L1").unwrap();
    assert_eq!(shake.model.value("shake.amplitude_px"), 0.75);
    assert_eq!(shake.model.value("shake.frequency_hz"), 4.5);
    assert_eq!(shake.model.value("zoom.step"), 1.5, "other groups at mid");
    assert_eq!(shake.seed, clip_seed(7, "shake/L1"));
    assert_eq!(
        clip_seed(7, "shake/L1"),
        crate::synth::hash::fnv1a64(b"7/shake/L1")
    );
    let worst = plans.iter().find(|p| p.axis == "joint-worst").unwrap();
    for q in &worst.model.params {
        if q.rendered() {
            assert_eq!(q.value, q.worst(), "{}", q.key());
        } else {
            assert_eq!(q.value, q.mid, "{}", q.key());
        }
    }
    assert_eq!(worst.model.value("shimmer.correlation_px"), 20.0);
    assert_eq!(worst.model.value("corrections.delivery_s"), 1.0);
    // One parameter as its own axis; others at mid; --param values kept.
    let mut short = m.clone();
    short
        .apply_override("timeline.pitches_per_batter", "1")
        .unwrap();
    short.apply_override("zoom.step", "1.25").unwrap();
    let one = sweep_plans(&short, &["shake.amplitude_px".to_owned()], &[0, 2, 4], 1).unwrap();
    assert_eq!(one.len(), 3);
    assert_eq!(one[2].model.value("shake.amplitude_px"), 3.0);
    assert_eq!(one[2].model.value("shake.frequency_hz"), 8.0);
    assert_eq!(one[2].model.value("zoom.step"), 1.25);
    assert_eq!(one[2].model.num("timeline.pitches_per_batter"), 1.0);
    assert!(sweep_plans(&m, &["lighting".to_owned()], &[0], 1).is_err());
    assert!(sweep_plans(&m, &["shake".to_owned(), "shake".to_owned()], &[0], 1).is_err());
}

#[test]
fn stand_in_has_one_clip_inside_and_one_outside_exactly_the_shake_range() {
    let plans = stand_in_plans(&model(), 1).unwrap();
    assert_eq!(plans.len(), 2);
    let (inside, outside) = (&plans[0], &plans[1]);
    assert_eq!(
        (inside.path.as_str(), outside.path.as_str()),
        ("inside", "outside-shake")
    );
    assert_eq!(inside.seed, outside.seed);
    assert!(ranges_left(&inside.model).is_empty());
    assert_eq!(inside.model.batters(), ["L", "R", "L"]);
    assert_eq!(inside.model.num("timeline.pitches_per_batter"), 3.0);
    let left = ranges_left(&outside.model);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].0, "shake.amplitude_px");
    assert_eq!((left[0].1, left[0].4), (4.5, 1.5));
    // Identical except the shake.
    let mut same = outside.model.clone();
    same.set_value("shake.amplitude_px", 1.5).unwrap();
    assert_eq!(same, inside.model);
}

#[test]
fn track_timeline_framings_corrections_and_returns() {
    let m = model();
    let t = Track::build(&m, 3, ImageSize::HD_1080).unwrap();
    // 0.3 + 4 x 1.5 + 2 x (0.4 + 0.3 + 0.4) + 0.6 s.
    assert!((t.duration_s - 9.1).abs() < 1e-9, "{}", t.duration_s);
    assert_eq!(t.frames(), 546);
    let (r, l) = (t.nominal[0], t.nominal[1]);
    assert!((r.width_ft - 23.5 * 1.5f64.sqrt()).abs() < 1e-12);
    assert!((l.width_ft - 23.5 / 1.5f64.sqrt()).abs() < 1e-12);
    assert!(((l.h_ft - r.h_ft) - 4.0).abs() < 1e-12 && ((l.v_ft - r.v_ft) - 1.0).abs() < 1e-12);
    let deliveries: Vec<_> = t
        .segs
        .iter()
        .filter(|s| s.phase == Phase::Delivery)
        .collect();
    assert_eq!(deliveries.len(), 4);
    for d in &deliveries {
        let c = d.correction.unwrap();
        assert_eq!(c.drift_px, 15.0);
        // pi 15 / (2 * 20) = 1.178 s fits a 1.5 s delivery: rate as given.
        assert!((c.peak_px_s - 20.0).abs() < 1e-9);
        assert!(c.move_t0 >= d.t0 && c.move_t0 + c.move_s <= d.t1 + 1e-12);
        assert!((c.creep.abs() - 0.005).abs() < 1e-15);
    }
    assert_eq!(t.returns.len(), 2, "batters x (pitches - 1)");
    // A move that cannot fit the delivery at the rate is clamped to it.
    let mut slow = m.clone();
    slow.set_value("corrections.rate_px_s", 5.0).unwrap();
    let ts = Track::build(&slow, 3, ImageSize::HD_1080).unwrap();
    let c = ts.segs.iter().find_map(|s| s.correction).unwrap();
    assert!((c.move_s - 1.5).abs() < 1e-12);
    assert!((c.peak_px_s - std::f64::consts::PI * 15.0 / 3.0).abs() < 1e-9);
    // Draws are a function of the seed only.
    assert_eq!(Track::build(&m, 3, ImageSize::HD_1080).unwrap(), t);
    assert_ne!(
        Track::build(&m, 4, ImageSize::HD_1080).unwrap().returns,
        t.returns
    );
    // The return lands at the last framing plus the drawn offsets.
    let back = t.segs.iter().find(|s| s.phase == Phase::Back).unwrap();
    let before = t
        .segs
        .iter()
        .rev()
        .find(|s| s.phase == Phase::Delivery && s.t1 <= back.t0)
        .unwrap();
    let d = t.returns[0];
    assert!((back.to.h_ft - (before.to.h_ft + d.dx_fw * before.to.width_ft)).abs() < 1e-12);
    assert!((back.to.width_ft - before.to.width_ft * (1.0 + d.zoom)).abs() < 1e-12);
    // Shake: per-axis RMS A / sqrt 2 over a long window.
    let n = 20000;
    let ms: f64 = (0..n)
        .map(|i| {
            let s = t.shake.at(f64::from(i) * 0.01);
            s[0] * s[0] + s[1] * s[1]
        })
        .sum::<f64>()
        / f64::from(n);
    assert!((ms.sqrt() - 1.5).abs() < 0.05, "{}", ms.sqrt());
}

#[test]
fn geometry_aims_at_the_plate_and_image_right_is_plate_right() {
    let m = model();
    let (spec, _) = clip::build_spec(
        &m,
        1,
        ImageSize::HD_1080,
        0,
        &crate::synth::load_sport(&crate::synth::resolve_preset_with("ncaa", &[]).unwrap().1)
            .unwrap(),
    )
    .unwrap();
    let t = spec.opcam.as_deref().unwrap();
    let g = t.geometry;
    assert!(
        (g.slant_m / track::FT_M - (420.0f64.powi(2) + 25.0f64.powi(2) + 10.0f64.powi(2)).sqrt())
            .abs()
            < 1e-9
    );
    let mut f = t.nominal[0];
    f.h_ft = 0.0;
    f.v_ft = 0.0;
    let cam = t.camera_at_framing(&f, &spec.mount, &spec.optics).unwrap();
    let plate = FieldPoint::new(g.plate[0], g.plate[1], 0.0);
    let p = cam.project(plate).unwrap();
    assert!((p.u - 960.0).abs() < 1e-6 && (p.v - 540.0).abs() < 1e-6);
    // One foot right in the plate plane is width/1920 ft per px to the right.
    let right = FieldPoint::new(
        g.plate[0] + g.right[0] * track::FT_M,
        g.plate[1] + g.right[1] * track::FT_M,
        g.plate[2] + g.right[2] * track::FT_M,
    );
    let q = cam.project(right).unwrap();
    let px = 1920.0 / f.width_ft;
    assert!((q.u - 960.0 - px).abs() < 1e-3 * px, "{} {px}", q.u - 960.0);
    spec.optics.check().unwrap();
    // Legacy shots carry no track and no shimmer.
    let legacy = crate::synth::shot::ShotSpec::generate(
        1,
        4,
        crate::synth::coverage::FieldDims {
            half_length_m: 54.864,
            half_width_m: 24.384,
        },
        &crate::synth::shot::Options::default(),
    );
    assert!(legacy.opcam.is_none() && legacy.shimmer_grid(0).is_none());
}

/// The shimmer field's sample RMS and correlation length match the
/// parameters (pooled over seeds, times and point pairs).
#[test]
fn shimmer_field_rms_and_correlation_length_match_the_parameters() {
    let (d, l) = (1.2, 60.0);
    let (mut sq, mut n) = (0.0, 0usize);
    let mut cov = [0.0f64; 4];
    let lags = [0.0, 30.0, 60.0, 120.0];
    let mut cnt = 0usize;
    for seed in 0..12u64 {
        let s = Shimmer::draw(&mut draw_stream(seed, 99), d, l, 2.0);
        for t in [0.0, 0.37, 1.1] {
            for j in 0..6 {
                for i in 0..10 {
                    let (x, y) = (100.0 + 170.0 * f64::from(i), 90.0 + 170.0 * f64::from(j));
                    let a = s.at(x, y, t);
                    sq += a[0] * a[0] + a[1] * a[1];
                    n += 1;
                    for (k, lag) in lags.iter().enumerate() {
                        let b = s.at(x + lag, y, t);
                        cov[k] += a[0] * b[0] + a[1] * b[1];
                    }
                    cnt += 1;
                }
            }
        }
    }
    let rms = (sq / n as f64).sqrt();
    assert!((rms - d).abs() < 0.1 * d, "rms {rms}");
    let c0 = cov[0] / cnt as f64;
    for (k, lag) in lags.iter().enumerate().skip(1) {
        let rho = cov[k] / cnt as f64 / c0;
        let want = (-lag * lag / (2.0 * l * l)).exp();
        assert!((rho - want).abs() < 0.08, "lag {lag}: {rho} vs {want}");
    }
    // The renderer's grid reproduces the direct sum.
    let s = Shimmer::draw(&mut draw_stream(1, 99), d, l, 2.0);
    let g = s.grid(0.25, 192, 108);
    let (u, v) = g.displace(50.3, 61.7);
    let direct = s.at(50.3 * 10.0, 61.7 * 10.0, 0.25);
    assert!(
        (u - 50.3 - direct[0] / 10.0).abs() < 0.01 && (v - 61.7 - direct[1] / 10.0).abs() < 0.01
    );
    assert!((g.rms_1080() - d).abs() < 0.5 * d);
}

fn tiny_model() -> OpcamModel {
    let mut m = model();
    for (k, v) in [
        ("timeline.batters", "L,R"),
        ("timeline.pitches_per_batter", "1"),
        ("timeline.lead_in_s", "0.02"),
        ("timeline.reframe_s", "0.05"),
        ("corrections.delivery_s", "0.03"),
    ] {
        m.apply_override(k, v).unwrap();
    }
    m
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("notele-opcam-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Same seed, any thread count: the same bytes; another seed differs.
/// Every JSON written is labelled synthetic; no matte/ without occluders.
#[test]
fn render_is_deterministic_per_seed_and_independent_of_threads() {
    let sport =
        crate::synth::load_sport(&crate::synth::resolve_preset_with("ncaa", &[]).unwrap().1)
            .unwrap();
    let m = tiny_model();
    let raster = ImageSize {
        width: 192,
        height: 108,
    };
    let dir = temp_dir("det");
    let mut sink = Vec::new();
    for (sub, seed, threads) in [("a", 5, 1), ("b", 5, 3), ("c", 6, 2)] {
        let r = clip::render_clip(
            &dir.join(sub),
            &m,
            seed,
            raster,
            0,
            threads,
            false,
            &sport,
            &serde_json::json!({}),
            &mut sink,
        )
        .unwrap();
        assert!(r.frames >= 7, "{}", r.frames);
        assert!(r.reprojection.passes(), "{:?}", r.reprojection.error_px);
    }
    // --plan-only writes the same clip.json without rendering.
    clip::plan_clip(
        &dir.join("plan"),
        &m,
        5,
        raster,
        0,
        &sport,
        &serde_json::json!({}),
    )
    .unwrap();
    assert_eq!(
        std::fs::read(dir.join("plan/clip.json")).unwrap(),
        std::fs::read(dir.join("a/clip.json")).unwrap()
    );
    assert!(!dir.join("plan/truth.jsonl").exists() && !dir.join("plan/clip.mov").exists());
    for f in ["clip.mov", "clip.json", "truth.jsonl"] {
        let a = std::fs::read(dir.join("a").join(f)).unwrap();
        assert_eq!(a, std::fs::read(dir.join("b").join(f)).unwrap(), "{f}");
        assert_ne!(a, std::fs::read(dir.join("c").join(f)).unwrap(), "{f}");
    }
    assert!(!dir.join("a/matte").exists());
    let clip: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("a/clip.json")).unwrap()).unwrap();
    assert_eq!(clip["label"], "synthetic");
    assert_eq!(clip["matte"]["written"], false);
    let summary: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("a/summary.json")).unwrap())
            .unwrap();
    assert_eq!(summary["label"], "synthetic");
    for line in std::fs::read_to_string(dir.join("a/truth.jsonl"))
        .unwrap()
        .lines()
    {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(v["label"], "synthetic");
        assert!(v["opcam"]["motion_vs_frame0"]["pan_px"].is_number());
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_parses_and_refuses() {
    let p = |s: &str| parse(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>());
    let a =
        p("--model cf-operated --sweep shake,zoom --levels 0,2,4 --raster half --out x").unwrap();
    assert_eq!(a.sweep.unwrap(), ["shake", "zoom"]);
    assert_eq!(a.levels, [0, 2, 4]);
    assert_eq!(a.raster.unwrap().width, 960);
    assert!(p("--sweep all --out x").is_err(), "--model is required");
    assert!(p("--model cf-operated --sweep all --stand-in --out x").is_err());
    assert!(p("--model cf-operated --levels 5 --out x").is_err());
    assert!(
        p("--model cf-operated --sweep all --plan-only --out x")
            .unwrap()
            .plan_only
    );
    assert!(parse_raster("1000x500").is_err());
    assert_eq!(parse_raster("384x216").unwrap().height, 216);
}

#[test]
fn sweep_all_is_every_rendered_parameter_one_at_a_time() {
    let m = model();
    let rendered: Vec<String> = m
        .params
        .iter()
        .filter(|p| p.rendered())
        .map(super::model::Param::key)
        .collect();
    assert_eq!(rendered.len(), 15);
    let plans = sweep_plans(&m, &["all".to_owned()], &[0, 1, 2, 3, 4], 1).unwrap();
    assert_eq!(
        plans.len(),
        76,
        "15 rendered parameters x 5 levels + joint-worst"
    );
    let mut base = m.clone();
    for p in &mut base.params {
        p.value = p.mid;
    }
    for (i, key) in rendered.iter().enumerate() {
        for k in 0..LEVELS {
            let plan = &plans[i * LEVELS as usize + k as usize];
            assert_eq!(plan.axis, *key);
            assert_eq!(plan.path, format!("{key}/L{k}"));
            assert_eq!(plan.seed, clip_seed(1, &format!("{key}/L{k}")));
            let want = base.param(key).unwrap().level(k);
            assert_eq!(plan.model.value(key), want, "{}", plan.path);
            let differ: Vec<String> = plan
                .model
                .params
                .iter()
                .zip(&base.params)
                .filter(|(a, b)| a.value != b.value)
                .map(|(a, _)| a.key())
                .collect();
            let expect: Vec<String> = if want == base.value(key) {
                vec![]
            } else {
                vec![key.clone()]
            };
            assert_eq!(differ, expect, "{}", plan.path);
        }
    }
    assert_eq!(plans[75].axis, "joint-worst");
}
