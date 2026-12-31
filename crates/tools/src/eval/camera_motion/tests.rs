//! Tests of `eval camera-motion` (card MB-06a): registration on synthetic
//! image pairs with known similarities (and an occluder), the shimmer
//! covariance fit, the segmentation, the lighting-drift share, the label
//! rule, and (ignored: it needs the FFmpeg CLI and a release build) the end
//! to end on a rendered clip and its H.264 encode.

use super::quantities::{self, ResidualField};
use super::register::{Img, Pyramid, Reference, SearchPlan, register};
use super::segment::{self, Label};
use super::*;
use crate::synth::motion::shimmer::Shimmer;
use crate::synth::motion::similarity::Similarity;
use crate::synth::motion::track::draw_stream;

/// A textured scene at continuous position (x, y) (1080p-equivalent px):
/// multi-scale sinusoids plus a few soft edges, so every patch has texture
/// in both directions.
fn scene(x: f64, y: f64) -> f64 {
    let mut v = 400.0;
    for (i, (kx, ky, a)) in [
        (0.031, 0.017, 40.0),
        (-0.013, 0.043, 35.0),
        (0.071, -0.052, 20.0),
        (0.11, 0.09, 12.0),
        (-0.19, 0.07, 8.0),
    ]
    .iter()
    .enumerate()
    {
        v += a * (kx * x + ky * y + i as f64).sin();
    }
    let edge = |t: f64| 1.0 / (1.0 + (-t).exp());
    v += 60.0 * edge((x - 300.0 - 0.2 * y) / 3.0) - 60.0 * edge((x - 1400.0 + 0.1 * y) / 3.0);
    v += 50.0 * edge((y - 700.0 + 0.05 * x) / 3.0);
    v
}

/// A `w` x `h` image of the scene seen through `s` (frame px -> scene at
/// `s^-1`), plus `shade(x, y)` as a gain, in raster px of a `w`-wide frame.
fn render(w: usize, h: usize, s: &Similarity, shade: impl Fn(f64, f64) -> f64) -> Img {
    let k = 1920.0 / w as f64;
    let inv = s.inverse().unwrap();
    let mut px = Vec::with_capacity(w * h);
    for j in 0..h {
        for i in 0..w {
            let (x, y) = (i as f64 * k, j as f64 * k);
            let (sx, sy) = inv.apply(x, y);
            px.push((scene(sx, sy) * shade(x, y)) as f32);
        }
    }
    Img::new(w, h, px)
}

#[test]
fn registration_recovers_known_similarities_despite_an_occluder() {
    let (w, h) = (384, 216);
    let reference = Reference::new(
        0,
        Pyramid::new(render(w, h, &Similarity::IDENTITY, |_, _| 1.0), 6),
    );
    assert!(reference.patches.len() > 100, "{}", reference.patches.len());
    for truth in [
        Similarity::from_parts(1.0, 0.0, 7.3, -4.6),
        Similarity::from_parts(1.012, 0.002, -12.4, 9.1),
        Similarity::from_parts(0.985, -0.003, 3.0, 2.0),
    ] {
        for occluded in [false, true] {
            // An occluder: a flat block over a sixth of the frame.
            let shade = |x: f64, y: f64| {
                if occluded && (600.0..1100.0).contains(&x) && (200.0..600.0).contains(&y) {
                    0.0
                } else {
                    1.0
                }
            };
            let mut img = render(w, h, &truth, shade);
            if occluded {
                for (i, p) in img.px.iter_mut().enumerate() {
                    if *p == 0.0 {
                        *p = 900.0 + (i % 7) as f32;
                    }
                }
            }
            let r = register(
                &reference,
                &Pyramid::new(img, 6),
                &Similarity::IDENTITY,
                SearchPlan::for_uncertainty(16.0 * w as f64 / 1920.0, 6),
                2,
            )
            .unwrap();
            let s = r.sim;
            assert!(
                (s.tx - truth.tx).abs() < 0.06,
                "{occluded} tx {} vs {}",
                s.tx,
                truth.tx
            );
            assert!(
                (s.ty - truth.ty).abs() < 0.06,
                "{occluded} ty {} vs {}",
                s.ty,
                truth.ty
            );
            assert!((s.scale() - truth.scale()).abs() < 1e-4, "{occluded} scale");
            assert!((s.roll() - truth.roll()).abs() < 1e-4, "{occluded} roll");
            assert!(r.quadrants >= 3 && r.inliers >= register::MIN_INLIERS);
        }
    }
}

#[test]
fn similarity_and_projective_fits_are_exact_on_exact_data() {
    let s = Similarity::from_parts(1.03, 0.01, 4.0, -2.0);
    let src: Vec<(f64, f64)> = (0..30)
        .map(|i| (60.0 * (i % 6) as f64 + 100.0, 150.0 * (i / 6) as f64 + 90.0))
        .collect();
    let dst: Vec<(f64, f64)> = src.iter().map(|p| s.apply(p.0, p.1)).collect();
    let f = Similarity::fit_plain(&src, &dst).unwrap();
    assert!((f.a - s.a).abs() < 1e-12 && (f.tx - s.tx).abs() < 1e-9);
    assert!(register::projective_rms(&src, &dst).unwrap() < 1e-6);
    let back = s.after(&s.inverse().unwrap());
    assert!((back.a - 1.0).abs() < 1e-12 && back.tx.abs() < 1e-9);
}

/// Box-averaged residual fields of a known shimmer, through the same
/// refit and mean removal as the report.
fn shimmer_fields(d: f64, l: f64, f: f64, noise: f64) -> Vec<ResidualField> {
    let s = Shimmer::draw(&mut draw_stream(11, 5), d, l, f);
    let patch = 42.0;
    let dt = 1001.0 / 60000.0;
    let centres: Vec<(f64, f64)> = (0..7)
        .flat_map(|j| (0..12).map(move |i| (150.0 + 42.0 * i as f64, 200.0 + 42.0 * j as f64)))
        .collect();
    let mut rng = draw_stream(12, 6);
    let mut out = Vec::new();
    for hold in 0..2 {
        let frames: Vec<usize> = (0..40).map(|n| hold * 100 + n).collect();
        let mut res = Vec::new();
        for &n in &frames {
            let t = n as f64 * dt;
            let dst: Vec<(f64, f64)> = centres
                .iter()
                .map(|&(x, y)| {
                    let mut acc = [0.0; 2];
                    for jj in 0..3 {
                        for ii in 0..3 {
                            let v = s.at(
                                x + (ii as f64 - 1.0) * patch / 3.0,
                                y + (jj as f64 - 1.0) * patch / 3.0,
                                t,
                            );
                            acc[0] += v[0] / 9.0;
                            acc[1] += v[1] / 9.0;
                        }
                    }
                    let nx = noise * (rng.unit() - 0.5) * 12f64.sqrt();
                    let ny = noise * (rng.unit() - 0.5) * 12f64.sqrt();
                    (x - acc[0] + nx, y - acc[1] + ny)
                })
                .collect();
            let sim = Similarity::fit_plain(&centres, &dst).unwrap();
            res.push(
                centres
                    .iter()
                    .zip(&dst)
                    .map(|(p, q)| {
                        let (x, y) = sim.apply(p.0, p.1);
                        Some((q.0 - x, q.1 - y))
                    })
                    .collect::<Vec<_>>(),
            );
        }
        for j in 0..centres.len() {
            let n = res.len() as f64;
            let mx = res.iter().map(|r| r[j].unwrap().0).sum::<f64>() / n;
            let my = res.iter().map(|r| r[j].unwrap().1).sum::<f64>() / n;
            for r in &mut res {
                let v = r[j].as_mut().unwrap();
                v.0 -= mx;
                v.1 -= my;
            }
        }
        let times: Vec<f64> = frames.iter().map(|n| *n as f64 * dt).collect();
        out.push(ResidualField {
            centres: centres.clone(),
            res,
            frames,
            kappa: quantities::retained_variance(&times, f),
            rho1: quantities::lag_correlation(f, dt),
        });
    }
    out
}

#[test]
fn shimmer_covariance_fit_recovers_rms_and_length() {
    let fit = quantities::shimmer_fit(&shimmer_fields(1.0, 90.0, 2.0, 0.15), 42.0).unwrap();
    assert!(
        (fit.displacement_px - 1.0).abs() < 0.25,
        "D {}",
        fit.displacement_px
    );
    assert!(
        (fit.correlation_px - 90.0).abs() < 0.3 * 90.0,
        "L {}",
        fit.correlation_px
    );
    // Matching noise alone is not shimmer.
    let none = quantities::shimmer_fit(&shimmer_fields(0.0, 90.0, 2.0, 0.3), 42.0).unwrap();
    assert!(none.displacement_px < 0.1, "D {}", none.displacement_px);
}

fn shift(ax: f64, ay: f64) -> Option<(usize, Similarity)> {
    // An aim offset of (ax, ay) px moves the content by minus that.
    Some((0, Similarity::from_parts(1.0, 0.0, -ax, -ay)))
}

#[test]
fn segmentation_return_comes_back_to_the_framing_it_left() {
    // A, out and back to A, reframe to B, reframe back to A (a batter
    // change to an earlier framing: not a return), out and back to A.
    let dt = 1001.0 / 60000.0;
    let mut t: segment::Track = Vec::new();
    let ramp = |n: usize, a: (f64, f64), b: (f64, f64), t: &mut segment::Track| {
        for i in 0..n {
            let s = 0.5 * (1.0 - (std::f64::consts::PI * (i as f64 + 0.5) / n as f64).cos());
            t.push(shift(a.0 + (b.0 - a.0) * s, a.1 + (b.1 - a.1) * s));
        }
    };
    let hold = |n: usize, a: (f64, f64), t: &mut segment::Track| {
        for _ in 0..n {
            t.push(shift(a.0, a.1));
        }
    };
    let excursion = |a: (f64, f64), b: (f64, f64), t: &mut segment::Track| {
        let out = (a.0 + 300.0, a.1);
        ramp(24, a, out, t);
        hold(15, out, t);
        ramp(24, out, b, t);
    };
    let (a, a1, a2, a3, b) = (
        (0.0, 0.0),
        (20.0, -10.0),
        (-15.0, 5.0),
        (10.0, 15.0),
        (700.0, 80.0),
    );
    hold(70, a, &mut t);
    excursion(a, a1, &mut t);
    hold(70, a1, &mut t);
    ramp(36, a1, b, &mut t);
    hold(70, b, &mut t);
    ramp(36, b, a2, &mut t);
    hold(70, a2, &mut t);
    excursion(a2, a3, &mut t);
    hold(70, a3, &mut t);
    let s = segment::label(&t, dt);
    let groups: Vec<usize> = s.holds.iter().map(|h| h.group).collect();
    assert_eq!(groups, [0, 0, 1, 0, 0]);
    let labels: Vec<(Label, Option<usize>, Option<usize>)> = s
        .transitions
        .iter()
        .map(|tr| (tr.label, tr.from_hold, tr.to_hold))
        .collect();
    assert_eq!(
        labels,
        [
            (Label::Return, Some(0), Some(1)),
            (Label::Reframe, Some(1), Some(2)),
            (Label::Reframe, Some(2), Some(3)),
            (Label::Return, Some(3), Some(4)),
        ],
        "B -> A ends at a framing seen before but not the one it left"
    );
}

#[test]
fn segmentation_labels_holds_reframes_returns_whips_and_cuts() {
    let dt = 1001.0 / 60000.0;
    let mut t: segment::Track = Vec::new();
    let ramp = |n: usize, a: (f64, f64), b: (f64, f64), t: &mut segment::Track| {
        for i in 0..n {
            let s = 0.5 * (1.0 - (std::f64::consts::PI * (i as f64 + 0.5) / n as f64).cos());
            t.push(shift(a.0 + (b.0 - a.0) * s, a.1 + (b.1 - a.1) * s));
        }
    };
    let hold = |n: usize, a: (f64, f64), t: &mut segment::Track| {
        for i in 0..n {
            // A little shake: 1 px at 8 Hz.
            let w = (i as f64 * dt * 50.0).sin();
            t.push(shift(a.0 + w, a.1 - w));
        }
    };
    hold(70, (0.0, 0.0), &mut t); // 0..70 hold A
    ramp(36, (0.0, 0.0), (700.0, 80.0), &mut t); // reframe
    hold(70, (700.0, 80.0), &mut t); // hold B
    ramp(24, (700.0, 80.0), (1000.0, 80.0), &mut t); // excursion out
    hold(15, (1000.0, 80.0), &mut t); // short out-hold (not a hold)
    ramp(24, (1000.0, 80.0), (730.0, 70.0), &mut t); // back near B: return
    hold(70, (730.0, 70.0), &mut t); // hold B again
    t.extend(std::iter::repeat_n(None, 10)); // whip: smeared frames
    for _ in 0..60 {
        t.push(Some((1, Similarity::IDENTITY))); // off every framing
    }
    t.extend(std::iter::repeat_n(None, 10)); // whip back
    hold(40, (730.0, 70.0), &mut t);
    t.extend(std::iter::repeat_n(None, 8)); // cut
    hold(40, (731.0, 70.0), &mut t);
    let s = segment::label(&t, dt);
    let at = |i: usize| s.labels[i];
    assert_eq!(at(35), Label::Hold);
    assert_eq!(at(88), Label::Reframe);
    assert_eq!(at(140), Label::Hold);
    assert_eq!(at(200), Label::Return, "the excursion and its out-hold");
    assert_eq!(at(220), Label::Return);
    assert_eq!(at(280), Label::Hold);
    assert_eq!(at(312), Label::Whip);
    assert_eq!(at(350), Label::Hold, "the off-framing hold");
    assert_eq!(at(384), Label::Whip);
    assert_eq!(at(410), Label::Hold);
    assert_eq!(at(432), Label::Cut);
    assert_eq!(at(460), Label::Hold);
    // Holds B and B-again share a framing; A, B and the off framing differ.
    assert_eq!(s.groups, 3);
    assert_eq!(s.cuts.len(), 1);
    // The truth's unambiguous frames exclude the boundaries.
    let u = segment::unambiguous(&s);
    assert!(!u[70] && u[35]);
}

#[test]
fn lighting_drift_share_rises_with_a_moving_shadow_and_stays_near_zero_without() {
    let (w, h) = (384, 216);
    let reference = Reference::new(
        0,
        Pyramid::new(render(w, h, &Similarity::IDENTITY, |_, _| 1.0), 6),
    );
    let share = |edge_x: Option<f64>| {
        // A striped shadow (tree or truss) left of a moving edge.
        let shade = move |x: f64, _y: f64| match edge_x {
            Some(e) if x < e => {
                if ((x / 70.0).floor() as i64).rem_euclid(2) == 0 {
                    0.35
                } else {
                    0.8
                }
            }
            _ => 1.0,
        };
        let r = register(
            &reference,
            &Pyramid::new(render(w, h, &Similarity::IDENTITY, shade), 6),
            &Similarity::IDENTITY,
            SearchPlan::for_uncertainty(2.0, 6),
            2,
        )
        .unwrap();
        1.0 - r.matches.iter().filter(|m| m.ncc >= 0.5).count() as f64 / r.attempted as f64
    };
    let none = share(None);
    assert!(none < 0.05, "no shadow: {none}");
    let series: Vec<f64> = [300.0, 600.0, 900.0, 1100.0]
        .iter()
        .map(|e| share(Some(*e)))
        .collect();
    for w2 in series.windows(2) {
        assert!(w2[1] > w2[0], "{series:?}");
    }
    assert!(series[3] > series[0] + 0.15, "{series:?}");
    let slope = quantities::slope(&[0.0, 1.0, 2.0, 3.0], &series).unwrap();
    assert!(slope > 0.03, "{slope}");
}

#[test]
fn recovery_bounds_and_the_spread_estimator() {
    use super::recovery::tol_row;
    // The larger of the absolute and the relative bound.
    let r = tol_row("x", Some(10.0), Some(10.9), 1.0, 0.05, true, "");
    assert_eq!(
        (r["bound"].as_f64(), r["ok"].as_bool()),
        (Some(1.0), Some(true))
    );
    let r = tol_row("x", Some(100.0), Some(104.0), 1.0, 0.05, true, "");
    assert_eq!(
        (r["bound"].as_f64(), r["ok"].as_bool()),
        (Some(5.0), Some(true))
    );
    assert_eq!(
        tol_row("x", Some(100.0), Some(106.0), 1.0, 0.05, true, "")["ok"],
        false
    );
    // A zero level recovers within the absolute bound only.
    assert_eq!(
        tol_row("x", Some(0.0), Some(0.09), 0.1, 0.25, true, "")["ok"],
        true
    );
    assert_eq!(
        tol_row("x", Some(0.0), Some(0.11), 0.1, 0.25, true, "")["ok"],
        false
    );
    // Not measured fails when judged, never when not judged.
    assert_eq!(
        tol_row("x", Some(1.0), None, 0.1, 0.1, true, "")["ok"],
        false
    );
    assert_eq!(
        tol_row("x", Some(1.0), None, 0.1, 0.1, false, "")["ok"],
        true
    );
    // sqrt(mean((dx^2 + dy^2) / 2)) and sqrt(mean(e^2)), in %.
    let (pt, z) = spread(&[(0.03, 0.01, 0.02), (-0.01, 0.03, -0.04)]).unwrap();
    assert!(
        (pt - 100.0 * (0.0005f64).sqrt()).abs() < 1e-9
            && (z - 100.0 * (0.001f64).sqrt()).abs() < 1e-9
    );
    assert!(spread(&[]).is_none());
}

/// Quantities with nothing measured.
fn no_quantities() -> Quantities {
    Quantities {
        hold_fits: vec![],
        hold_t: vec![],
        shake_hz: None,
        shake_rms: None,
        shake_spectrum: (vec![], vec![]),
        framings: vec![],
        batter_framings: vec![],
        returns: vec![],
        shimmer: None,
        shimmer_hz: None,
        shimmer_spectrum: (vec![], vec![]),
        shimmer_fields: vec![],
        lighting: vec![],
    }
}

fn range_row<'a>(r: &'a serde_json::Value, key: &str) -> &'a serde_json::Value {
    r["rows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["key"] == key && row["verdict"].is_string())
        .unwrap()
}

#[test]
fn range_check_at_edge_within_the_margin_outside_beyond_it() {
    let model = OpcamModel::default_model().unwrap();
    let p = model
        .params
        .iter()
        .find(|p| p.key() == "shake.amplitude_px")
        .unwrap();
    // The shake's recovery tolerance at hi: max(0.15 px, 15 % of hi).
    let margin = 0.15f64.max(0.15 * p.hi);
    let check = |v: f64| {
        let mut q = no_quantities();
        q.shake_rms = Some(v);
        recovery::range_check(&model, &q, None, 9.0)
    };
    let r = check(p.hi);
    assert_eq!(range_row(&r, "shake.amplitude_px")["verdict"], "inside");
    let r = check(p.hi + 0.5 * margin);
    let row = range_row(&r, "shake.amplitude_px");
    assert_eq!(row["verdict"], "at_edge", "{row}");
    assert!((row["margin"].as_f64().unwrap() - margin).abs() < 1e-12);
    assert_eq!(r["inside_every_range"], true);
    assert_eq!(r["ranges_left"].as_array().unwrap().len(), 0);
    assert_eq!(r["ranges_at_edge"][0]["key"], "shake.amplitude_px");
    let r = check(p.hi + 1.5 * margin);
    assert_eq!(range_row(&r, "shake.amplitude_px")["verdict"], "outside");
    assert_eq!(r["inside_every_range"], false);
    assert_eq!(r["ranges_left"][0]["key"], "shake.amplitude_px");
    assert_eq!(r["ranges_at_edge"].as_array().unwrap().len(), 0);
    // The stand-in's intended outside: 4.5 px against a 3 px range.
    let r = check(4.5);
    assert_eq!(range_row(&r, "shake.amplitude_px")["verdict"], "outside");
    // Below lo, the margin is the tolerance at lo.
    let mut q = no_quantities();
    q.shake_rms = Some(p.lo - 0.5 * 0.15f64.max(0.15 * p.lo.abs()));
    let r = recovery::range_check(&model, &q, None, 9.0);
    assert_eq!(range_row(&r, "shake.amplitude_px")["verdict"], "at_edge");
}

#[test]
fn range_check_reframe_offsets_are_between_batters_only() {
    // A (batter 1), an excursion whose return lands 15 % of the frame width
    // below A (a new framing group, labelled a reframe), then the reframe to
    // B (batter 2).
    let dt = 1001.0 / 60000.0;
    let mut t: segment::Track = Vec::new();
    let ramp = |n: usize, a: (f64, f64), b: (f64, f64), t: &mut segment::Track| {
        for i in 0..n {
            let s = 0.5 * (1.0 - (std::f64::consts::PI * (i as f64 + 0.5) / n as f64).cos());
            t.push(shift(a.0 + (b.0 - a.0) * s, a.1 + (b.1 - a.1) * s));
        }
    };
    let hold = |n: usize, a: (f64, f64), t: &mut segment::Track| {
        for _ in 0..n {
            t.push(shift(a.0, a.1));
        }
    };
    let (a, out, g, b) = (
        (0.0, 0.0),
        (0.3 * 1920.0, 0.0),
        (0.0, 0.15 * 1920.0),
        (700.0, 80.0),
    );
    hold(70, a, &mut t);
    ramp(24, a, out, &mut t);
    hold(15, out, &mut t);
    ramp(24, out, g, &mut t);
    hold(70, g, &mut t);
    ramp(36, g, b, &mut t);
    hold(70, b, &mut t);
    let seg = segment::label(&t, dt);
    assert_eq!(
        seg.holds.iter().map(|h| h.group).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(seg.transitions[0].label, Label::Reframe, "the far return");
    let start = |hi: usize| {
        let h = &seg.holds[hi];
        let (c, pose) = t[h.start].unwrap();
        FramingStart {
            group: h.group,
            hold: hi,
            component: c,
            pose,
            pitch: true,
        }
    };
    let mut q = no_quantities();
    q.framings = (0..seg.holds.len()).map(start).collect();
    q.batter_framings = batter_holds(&seg, &t).into_iter().map(start).collect();
    let fw = 23.5;
    let scale = Scale {
        ft_per_px0: fw / 1920.0,
        source: "test".into(),
    };
    let model = OpcamModel::default_model().unwrap();
    let r = recovery::range_check(&model, &q, Some(&scale), 9.0);
    let ft = |px: f64| px * fw / 1920.0;
    let tilt = range_row(&r, "reframe.tilt_offset_ft")["measured"]
        .as_f64()
        .unwrap();
    let pan = range_row(&r, "reframe.pan_offset_ft")["measured"]
        .as_f64()
        .unwrap();
    assert!(
        (tilt - ft(b.1)).abs() < 1e-9,
        "tilt {tilt} ft, A to B is {}",
        ft(b.1)
    );
    assert!((pan - ft(b.0)).abs() < 1e-9, "pan {pan} ft");
    assert_eq!(range_row(&r, "reframe.tilt_offset_ft")["verdict"], "inside");
}

fn args(s: &str) -> Args {
    parse(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>()).unwrap()
}

#[test]
fn label_rule_requires_a_label_for_camera_files_and_refuses_real_for_synth() {
    let dir = std::env::temp_dir().join(format!("notele-cm-label-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("clip")).unwrap();
    let file = dir.join("camera.mp4");
    std::fs::write(&file, b"not decoded by classify").unwrap();
    let f = file.display().to_string();
    let e = classify(&args(&f)).unwrap_err();
    assert!(e.contains("--label"), "{e}");
    assert!(
        classify(&args(&format!("{f} --label real")))
            .unwrap_err()
            .contains("--out")
    );
    let (input, label) =
        classify(&args(&format!("{f} --label real --out {}", dir.display()))).unwrap();
    assert_eq!(
        (input, label.as_str()),
        (Input::Video(file.clone()), "real")
    );
    assert!(parse(&["x".into(), "--label".into(), "maybe".into()]).is_err());
    // A synth clip is synthetic from its clip.json; real is refused.
    std::fs::write(
        dir.join("clip/clip.json"),
        r#"{"label": "synthetic", "opcam": {}}"#,
    )
    .unwrap();
    let c = dir.join("clip").display().to_string();
    assert_eq!(classify(&args(&c)).unwrap().1, "synthetic");
    assert!(classify(&args(&format!("{c} --label real"))).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

/// End to end: a rendered `synth motion` clip measured by the report
/// passes every recovery check; the same clip encoded as an H.264 camera
/// file needs `--label` and gives the same measured quantities within the
/// recovery tolerances.
///
/// Ignored in a plain `cargo test`: it needs the FFmpeg CLI with libx264
/// and takes several minutes even optimised (about 5 on the developer
/// Mac: a 10.5 s half-raster clip, rendered, then measured twice). Run it
/// with
/// `cargo test --release -p notele-tools -- --ignored eval::camera_motion`.
#[test]
#[ignore = "needs the FFmpeg CLI and a release build; cargo test --release -p notele-tools -- --ignored eval::camera_motion"]
fn end_to_end_synth_clip_and_its_h264_encode() {
    if !crate::synth::fileio::tools_present() {
        eprintln!(
            "NOT RUN: camera-motion end to end: ffprobe/ffmpeg not installed (bootstrap tier 2)"
        );
        return;
    }
    let sport =
        crate::synth::load_sport(&crate::synth::resolve_preset_with("ncaa", &[]).unwrap().1)
            .unwrap();
    let mut m = OpcamModel::default_model().unwrap();
    for (k, v) in [
        ("timeline.batters", "L,R"),
        ("timeline.pitches_per_batter", "2"),
        ("corrections.delivery_s", "1.2"),
    ] {
        m.apply_override(k, v).unwrap();
    }
    let dir = std::env::temp_dir().join(format!("notele-cm-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let clip = dir.join("clip");
    let raster = notele_core::geometry::ImageSize {
        width: 960,
        height: 540,
    };
    let mut sink = Vec::new();
    let r = crate::synth::motion::clip::render_clip(
        &clip,
        &m,
        21,
        raster,
        0,
        4,
        true,
        &sport,
        &serde_json::json!({}),
        &mut sink,
    )
    .unwrap();
    assert!(r.passes());
    let synth = run_clip(
        &clip.join("clip.mov"),
        Some(&ClipTruth::load(&clip).unwrap()),
        "synthetic",
        &m,
        None,
        4,
        &mut sink,
    )
    .unwrap();
    assert!(synth.recovery_ok(), "{}", synth.json["recovery"]["failed"]);
    assert_eq!(synth.json["label"], "synthetic");
    // The same clip as a camera file.
    let mp4 = dir.join("camera.mp4");
    let st = std::process::Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-i"])
        .arg(clip.join("clip.mov"))
        .args([
            "-c:v", "libx264", "-crf", "10", "-preset", "fast", "-pix_fmt", "yuv420p",
        ])
        .arg(&mp4)
        .status()
        .unwrap();
    if !st.success() {
        eprintln!("NOT RUN: H.264 half of the end to end: ffmpeg has no libx264 encoder");
        return;
    }
    let need = classify(&args(&format!("{} --out {}", mp4.display(), dir.display())));
    assert!(need.unwrap_err().contains("--label"));
    let width = synth.json["scale"]["frame_width_ft_reference0"]
        .as_f64()
        .unwrap();
    let cam = run_clip(
        &mp4,
        None,
        "synthetic",
        &m,
        Some(Scale {
            ft_per_px0: width / 1920.0,
            source: "test".into(),
        }),
        4,
        &mut sink,
    )
    .unwrap();
    assert_eq!(cam.json["recovery"]["ran"], false);
    let get = |j: &serde_json::Value, p: &[&str]| {
        p.iter()
            .fold(j.clone(), |v, k| v[*k].clone())
            .as_f64()
            .unwrap()
    };
    for (path, abs, rel) in [
        (&["measured", "shake", "rms_px"][..], 0.15_f64, 0.15_f64),
        (&["measured", "corrections", "drift_px_mean"][..], 1.0, 0.10),
        (
            &["measured", "corrections", "peak_rate_px_s_mean"][..],
            3.0,
            0.15,
        ),
        (
            &["measured", "return_spread", "pan_tilt_sigma_fw_pct"][..],
            0.1,
            0.10,
        ),
        (&["shimmer", "displacement_px"][..], 0.1, 0.25),
    ] {
        let (a, b) = (get(&synth.json, path), get(&cam.json, path));
        assert!(
            (a - b).abs() <= abs.max(rel * a.abs()),
            "{path:?}: v210 {a} H.264 {b}"
        );
    }
    let wa = synth.json["measured"]["framing_widths"]
        .as_array()
        .unwrap()
        .len();
    assert_eq!(
        cam.json["measured"]["framing_widths"]
            .as_array()
            .unwrap()
            .len(),
        wa
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// One synthetic clip's hold series from the generator's track (no
/// render): per delivery hold its frames, 3 frames trimmed where a
/// transition meets it (as the segmentation trims them; the first hold
/// starts at frame 0 with the lead-in), aim offsets the correction plus the
/// shake plus Gaussian matching noise of 0.05 px against the hold's first
/// frame, ln scale from the creep. Returns the series, per hold the truth
/// `(drift px, peak px/s, |creep| %)`, and the shake's RMS over the hold
/// frames.
type SyntheticHolds = (Vec<Option<HoldSeries>>, Vec<(f64, f64, f64)>, f64);

fn synthetic_holds(m: &OpcamModel, seed: u64) -> SyntheticHolds {
    use crate::synth::motion::track::{Phase, Track};
    let track = Track::build(m, seed, notele_core::geometry::ImageSize::HD_1080).unwrap();
    let dt = crate::synth::shot::frame_time_s(1);
    let mut rng = draw_stream(seed, 77);
    let mut gauss = || {
        let (u1, u2) = (1.0 - rng.unit(), rng.unit());
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    };
    let (mut series, mut truth) = (Vec::new(), Vec::new());
    let (mut sq, mut n) = (0.0, 0usize);
    for (i, s) in track.segs.iter().enumerate() {
        if s.phase != Phase::Delivery {
            continue;
        }
        let c = s.correction.unwrap();
        let first = i == 0 || track.segs[i - 1].phase == Phase::LeadIn;
        let a = if first && i <= 1 {
            0.0
        } else {
            s.t0 + 3.0 * dt
        };
        let b = if i + 1 == track.segs.len() {
            s.t1
        } else {
            s.t1 - 3.0 * dt
        };
        let frames: Vec<u32> = (0..track.frames())
            .filter(|&f| {
                let t = crate::synth::shot::frame_time_s(f);
                t >= a - 1e-9 && t <= b + 1e-9
            })
            .collect();
        let st0 = track.state(crate::synth::shot::frame_time_s(frames[0]));
        let w0 = st0.base.width_ft;
        let mut h = HoldSeries {
            t: vec![],
            x: vec![],
            y: vec![],
            ls: vec![],
        };
        for &f in &frames {
            let t = crate::synth::shot::frame_time_s(f);
            let st = track.state(t);
            let px = |k: usize| {
                st.correction_px[k] + st.shake_px[k] - st0.correction_px[k] - st0.shake_px[k]
            };
            h.t.push(t);
            h.x.push(px(0) + 0.05 * gauss());
            h.y.push(px(1) + 0.05 * gauss());
            h.ls.push(-(st.base.width_ft / w0).ln() + 3e-5 * gauss());
            sq += st.shake_px[0].powi(2) + st.shake_px[1].powi(2);
            n += 1;
        }
        series.push(Some(h));
        truth.push((c.drift_px, c.peak_px_s, 100.0 * c.creep.abs()));
    }
    (series, truth, (sq / n as f64).sqrt())
}

/// A realised model of the default timeline with these values (protected,
/// as a swept axis is, unless there are more than two: joint-worst).
fn motion_model(values: &[(&str, f64)]) -> OpcamModel {
    let mut m = OpcamModel::default_model().unwrap();
    for (k, v) in values {
        m.set_value(k, *v).unwrap();
    }
    let protected: Vec<String> = if values.len() > 2 {
        vec![]
    } else {
        values.iter().map(|(k, _)| (*k).to_owned()).collect()
    };
    crate::synth::motion::realise::realise(&m, &protected)
        .unwrap()
        .0
}

/// The joint hold fit on a synthetic clip: every hold's drift and peak
/// rate within their recovery tolerances of that hold's truth, the shake
/// amplitude within its tolerance and its frequency within `freq_rel` of f.
/// Returns the failures and the worst errors as shares of their
/// tolerances `[drift, rate, shake amplitude]` and of f (frequency).
fn hold_fit_failures(values: &[(&str, f64)], seed: u64, freq_rel: f64) -> (Vec<String>, [f64; 4]) {
    let m = motion_model(values);
    let (series, truth, shake_true) = synthetic_holds(&m, seed);
    let dt = crate::synth::shot::frame_time_s(1);
    let freqs = quantities::freq_grid(0.5, (0.45 / dt).min(30.0), 0.05);
    let fit = quantities::fit_holds(&series, &freqs);
    let mut bad = Vec::new();
    let mut worst = [0.0f64; 4];
    let (mut sq, mut n) = (0.0, 0usize);
    for (i, (f, t)) in fit.fits.iter().zip(&truth).enumerate() {
        let Some(f) = f else {
            bad.push(format!("hold {i}: no fit"));
            continue;
        };
        let (d_tol, r_tol) = (1.0f64.max(0.1 * t.0), 3.0f64.max(0.15 * t.1));
        worst[0] = worst[0].max((f.drift_px - t.0).abs() / d_tol);
        worst[1] = worst[1].max((f.peak_px_s - t.1).abs() / r_tol);
        if (f.drift_px - t.0).abs() > d_tol {
            bad.push(format!("hold {i}: drift {:.3} vs {:.3}", f.drift_px, t.0));
        }
        if (f.peak_px_s - t.1).abs() > r_tol {
            bad.push(format!("hold {i}: rate {:.3} vs {:.3}", f.peak_px_s, t.1));
        }
        for (x, y) in &f.shake {
            sq += x * x + y * y;
            n += 1;
        }
    }
    let shake = (sq / n.max(1) as f64).sqrt();
    worst[2] = (shake - shake_true).abs() / 0.15f64.max(0.15 * shake_true);
    if (shake - shake_true).abs() > 0.15f64.max(0.15 * shake_true) {
        bad.push(format!("shake {shake:.3} vs {shake_true:.3}"));
    }
    let f_true = m.value("shake.frequency_hz");
    if shake_true >= 0.3 {
        worst[3] = fit.band.map_or(1.0, |b| (b.2 - f_true).abs() / f_true);
        match fit.band {
            Some((_, _, hz)) if (hz - f_true).abs() <= freq_rel * f_true => {}
            other => bad.push(format!("frequency {other:?} vs {f_true}")),
        }
    }
    (bad, worst)
}

/// F2 (D-076 l): a mid correction (15 px at 20 px/s) with a 1.5 px shake
/// at 1, 2 and 15 Hz: every hold's drift and rate, the shake amplitude and
/// the frequency are recovered. The per-hold fit of b5d2eb5 gave a 1 Hz
/// shake to the moves.
#[test]
fn hold_fit_separates_a_low_shake_from_the_correction() {
    for f in [1.0, 2.0, 15.0] {
        let (bad, _) = hold_fit_failures(
            &[("shake.frequency_hz", f), ("shake.amplitude_px", 1.5)],
            1,
            0.15,
        );
        assert!(bad.is_empty(), "{f} Hz: {bad:?}");
    }
}

/// The joint hold fit over the shake's whole range (1 to 15 Hz at 0 to 3 px,
/// the rest at mid; two seeds) and joint-worst: every hold's drift and rate
/// and the shake amplitude within their recovery tolerances, the frequency
/// within 5 % (below the clip's resolution, 1 / span = 0.11 Hz on a 9 s
/// clip, the three lines 0.1 f apart are not resolved at 1 Hz; elsewhere
/// it reads within 1 %). Prints the worst errors. Ignored in a plain `cargo
/// test` (about 10 s in release, minutes in debug); run with
/// `cargo test --release -p notele-tools -- --ignored hold_fit_over_the_shake_range --nocapture`.
#[test]
#[ignore = "slow; cargo test --release -p notele-tools -- --ignored hold_fit_over_the_shake_range"]
fn hold_fit_over_the_shake_range() {
    let mut bad = Vec::new();
    let mut worst: [(f64, String); 4] = Default::default();
    let mut note = |w: [f64; 4], what: String| {
        for (k, v) in w.iter().enumerate() {
            if *v > worst[k].0 {
                worst[k] = (*v, what.clone());
            }
        }
    };
    for f in [1.0, 1.5, 2.0, 3.0, 4.5, 6.0, 8.0, 11.5, 15.0] {
        for a in [0.0, 0.75, 1.5, 2.25, 3.0] {
            for seed in [1, 2] {
                let (b, w) = hold_fit_failures(
                    &[("shake.frequency_hz", f), ("shake.amplitude_px", a)],
                    seed,
                    0.05,
                );
                note(w, format!("{f} Hz {a} px seed {seed}"));
                if !b.is_empty() {
                    bad.push(format!("{f} Hz {a} px seed {seed}: {b:?}"));
                }
            }
        }
    }
    let m = OpcamModel::default_model().unwrap();
    let keys: Vec<String> = m
        .params
        .iter()
        .filter(|p| p.rendered())
        .map(|p| p.key())
        .collect();
    let jw: Vec<(&str, f64)> = keys
        .iter()
        .map(|k| (k.as_str(), m.param(k).map_or(0.0, |p| p.worst())))
        .collect();
    let (b, w) = hold_fit_failures(&jw, 1, 0.05);
    note(w, "joint-worst".into());
    if !b.is_empty() {
        bad.push(format!("joint-worst: {b:?}"));
    }
    for (k, name) in [
        "drift / tol",
        "rate / tol",
        "shake amplitude / tol",
        "frequency / f",
    ]
    .iter()
    .enumerate()
    {
        println!("worst {name}: {:.3} at {}", worst[k].0, worst[k].1);
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// A fitted hold over `[a, b]` with these corrections (60 samples).
fn fitted_hold(a: f64, b: f64, drift: f64, peak: f64, creep_pct: f64) -> HoldFit {
    HoldFit {
        t0: a,
        move_s: 1.0,
        c: (0.0, 0.0),
        d: (drift, 0.0),
        drift_px: drift,
        peak_px_s: peak,
        creep: creep_pct / 100.0,
        ls_fit: (0.0, 0.0, a, b),
        shake: vec![],
        t: (0..60).map(|k| a + (b - a) * f64::from(k) / 59.0).collect(),
    }
}

/// F3 (D-076 m): recovery validates the statistic the range check reports,
/// the largest per delivery: a joint-worst-like clip (four deliveries of
/// 30 px at 40 px/s and 1 % creep) where one hold reads 4 px, 7.5 px/s and
/// 0.25 percentage point off (each beyond its tolerance) while the means
/// stay inside them fails on drift, rate and creep, at that hold; with
/// that hold right it passes. b5d2eb5 checked the means and passed it.
#[test]
fn recovery_validates_every_delivery_not_the_mean() {
    let deliveries: Vec<(f64, f64, f64, f64, f64)> = (0..4)
        .map(|i| {
            let t0 = 0.3 + 2.0 * f64::from(i);
            (t0, t0 + 1.178, 30.0, 40.0, 0.01)
        })
        .collect();
    let width_at = |t: f64| {
        let r = deliveries
            .iter()
            .find(|d| t >= d.0 - 1e-9 && t <= d.1 + 1e-9)
            .map_or(0.0, |d| ((t - d.0) / (d.1 - d.0)).clamp(0.0, 1.0));
        24.75 * (1.0 + 0.01 * r)
    };
    let quantities = |last: (f64, f64, f64)| {
        let mut q = no_quantities();
        for (i, d) in deliveries.iter().enumerate() {
            let (dr, pk, cr) = match i {
                0 => (30.2, 40.5, 1.0),
                1 => (29.9, 39.0, 1.0),
                2 => (30.1, 40.2, 1.0),
                _ => last,
            };
            q.hold_fits.push(Some(fitted_hold(d.0, d.1, dr, pk, cr)));
            q.hold_t.push((d.0, d.1));
        }
        q
    };
    let rows = |q: &Quantities| {
        recovery::correction_rows(q, &deliveries, Some(&width_at as &dyn Fn(f64) -> f64))
    };
    for row in rows(&quantities((34.0, 47.5, 1.25))) {
        assert_eq!(row["ok"], false, "{row}");
        assert_eq!(row["worst_index"], 3, "{row}");
        // The mean is inside the tolerance: only the per-delivery rule fails.
        let (g, m) = (
            row["mean_generated"].as_f64().unwrap(),
            row["mean_measured"].as_f64().unwrap(),
        );
        let b = row["abs_tolerance"]
            .as_f64()
            .unwrap()
            .max(row["rel_tolerance"].as_f64().unwrap() * g);
        assert!((m - g).abs() <= b, "{row}");
    }
    for row in rows(&quantities((30.3, 40.8, 1.02))) {
        assert_eq!(row["ok"], true, "{row}");
    }
}

/// F5 (D-076 o): three sinusoids at 0.9 f, f and 1.1 f with unequal phases
/// (the model's shake, phases drawn per seed) read f within 3 %, at 1, 8
/// and 15 Hz: the power-weighted centroid of the fitted lines, which is f
/// for three equal lines. The bound: each line's frequency is refined to
/// 0.002 Hz, so at 8 and 15 Hz the centroid reads within 0.1 %; at 1 Hz the
/// lines 0.1 Hz apart are at the clip's resolution (1 / span, 0.11 Hz on
/// this 9 s clip) and it reads within about 1 %; 3 % keeps a margin there
/// and is five times inside the 15 % tolerance. The strongest line alone
/// (b5d2eb5's estimate) is up to 10 % off; b5d2eb5's fit read 0.77 and
/// 0.68 Hz at 1 Hz and 16.48 Hz at 15 Hz.
#[test]
fn shake_frequency_is_the_centroid_of_the_band() {
    for f in [1.0, 8.0, 15.0] {
        for seed in [2, 3] {
            let m = motion_model(&[("shake.frequency_hz", f), ("shake.amplitude_px", 2.0)]);
            let (series, _, _) = synthetic_holds(&m, seed);
            let dt = crate::synth::shot::frame_time_s(1);
            let fit = quantities::fit_holds(&series, &quantities::freq_grid(0.5, 0.45 / dt, 0.05));
            let hz = fit.band.map(|b| b.2).unwrap_or(0.0);
            assert!(
                (hz - f).abs() <= 0.03 * f,
                "{f} Hz seed {seed}: read {hz} ({:?})",
                fit.lines
            );
        }
    }
}

/// A `w` x `h` image of `scene` seen through `s`, warped by `warp` (the
/// content at `q` shows the scene at `q + d(q)`, 1080p px), plus Gaussian
/// code noise of `noise` (seeded).
fn render_scene(
    w: usize,
    h: usize,
    s: &Similarity,
    scene: &dyn Fn(f64, f64) -> f64,
    warp: Option<&Shimmer>,
    noise: f64,
    seed: u64,
) -> Img {
    let k = 1920.0 / w as f64;
    let inv = s.inverse().unwrap();
    let mut rng = draw_stream(seed, 31);
    let mut px = Vec::with_capacity(w * h);
    for j in 0..h {
        for i in 0..w {
            let (mut x, mut y) = (i as f64 * k, j as f64 * k);
            if let Some(d) = warp {
                let v = d.at(x, y, 0.0);
                x += v[0];
                y += v[1];
            }
            let (sx, sy) = inv.apply(x, y);
            let (u1, u2) = (1.0 - rng.unit(), rng.unit());
            let g = (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos();
            px.push((scene(sx, sy) + noise * g) as f32);
        }
    }
    Img::new(w, h, px)
}

/// R4-1 (D-076 p): the result does not follow the seed along a weakly
/// textured direction. Strong horizontal stripes everywhere (they constrain
/// y), x constrained only by two vertical edges, and
/// the frame warped by a 1.5 px shimmer (so the fit's model-error floor is
/// near a pixel, as on joint-worst): registered from the exact seed and
/// from seeds 3 px off in x, the results agree within 0.05 px. 3711436's
/// fit gave every patch an isotropic prior about its matched position,
/// which along a stripe is wherever the seed put it, so the fit followed
/// the seed.
#[test]
fn registration_does_not_follow_the_seed_along_a_weak_direction() {
    let edge = |t: f64| 1.0 / (1.0 + (-t).exp());
    let scene = move |x: f64, y: f64| {
        400.0
            + 60.0 * (0.21 * y).sin()
            + 35.0 * (0.13 * y + 1.0).sin()
            + 80.0 * edge((x - 960.0) / 3.0)
    };
    let (w, h) = (384, 216);
    let reference = Reference::new(
        0,
        Pyramid::new(
            render_scene(w, h, &Similarity::IDENTITY, &scene, None, 1.5, 1),
            6,
        ),
    );
    let truth = Similarity::from_parts(1.0, 0.0, 6.0, -3.0);
    let warp = Shimmer::draw(&mut draw_stream(3, 8), 3.0, 40.0, 2.0);
    let frame = Pyramid::new(render_scene(w, h, &truth, &scene, Some(&warp), 1.5, 2), 6);
    let reg = |dx: f64| {
        let seed = Similarity::from_parts(1.0, 0.0, truth.tx + dx, truth.ty);
        register(
            &reference,
            &frame,
            &seed,
            SearchPlan::for_uncertainty(2.0, 6),
            2,
        )
        .unwrap()
        .sim
    };
    let at = reg(0.0);
    // Near the camera's motion (the warp adds its own global part).
    assert!(
        (at.tx - truth.tx).abs() < 1.0 && (at.ty - truth.ty).abs() < 1.0,
        "{at:?}"
    );
    for dx in [-3.0, 3.0] {
        let s = reg(dx);
        assert!(
            (s.tx - at.tx).abs() < 0.05,
            "seed off {dx} px: tx {} vs {} from the exact seed",
            s.tx,
            at.tx
        );
    }
}

/// Residual fields of one shimmer field `s` over a 12 x 7 patch grid in
/// two holds of 40 frames, box-averaged, with matching noise, through the
/// report's refit and mean removal (as [`shimmer_fields`]).
fn fields_of(s: &Shimmer, f: f64, noise: f64, seed: u64) -> Vec<ResidualField> {
    let patch = 42.0;
    let dt = 1001.0 / 60000.0;
    let centres: Vec<(f64, f64)> = (0..7)
        .flat_map(|j| (0..12).map(move |i| (150.0 + 84.0 * i as f64, 150.0 + 84.0 * j as f64)))
        .collect();
    let mut rng = draw_stream(seed, 6);
    let mut out = Vec::new();
    for hold in 0..3 {
        let frames: Vec<usize> = (0..60).map(|n| hold * 150 + n).collect();
        let mut res = Vec::new();
        for &n in &frames {
            let t = n as f64 * dt;
            let dst: Vec<(f64, f64)> = centres
                .iter()
                .map(|&(x, y)| {
                    let mut acc = [0.0; 2];
                    for jj in 0..5 {
                        for ii in 0..5 {
                            let v = s.at(
                                x + (f64::from(ii) - 2.0) * patch / 5.0,
                                y + (f64::from(jj) - 2.0) * patch / 5.0,
                                t,
                            );
                            acc[0] += v[0] / 25.0;
                            acc[1] += v[1] / 25.0;
                        }
                    }
                    let nx = noise * (rng.unit() - 0.5) * 12f64.sqrt();
                    let ny = noise * (rng.unit() - 0.5) * 12f64.sqrt();
                    (x - acc[0] + nx, y - acc[1] + ny)
                })
                .collect();
            let sim = Similarity::fit_plain(&centres, &dst).unwrap();
            res.push(
                centres
                    .iter()
                    .zip(&dst)
                    .map(|(p, q)| {
                        let (x, y) = sim.apply(p.0, p.1);
                        Some((q.0 - x, q.1 - y))
                    })
                    .collect::<Vec<_>>(),
            );
        }
        for j in 0..centres.len() {
            let n = res.len() as f64;
            let mx = res.iter().map(|r| r[j].unwrap().0).sum::<f64>() / n;
            let my = res.iter().map(|r| r[j].unwrap().1).sum::<f64>() / n;
            for r in &mut res {
                let v = r[j].as_mut().unwrap();
                v.0 -= mx;
                v.1 -= my;
            }
        }
        let times: Vec<f64> = frames.iter().map(|n| *n as f64 * dt).collect();
        out.push(ResidualField {
            centres: centres.clone(),
            res,
            frames,
            kappa: quantities::retained_variance(&times, f),
            rho1: quantities::lag_correlation(f, dt),
        });
    }
    out
}

/// R5 (D-076 q): the shimmer length's generated value is the length the
/// report's fit reads on the clip's own field, not the nominal L. A field of
/// 128 random modes over a few holds and one frame's patches has its own
/// covariance: at L = 110 px, field seed 2 reads 145.8 px (outside 30 % of
/// 110) and its true field 143.1 px through the same patches and fit;
/// seed 1 reads 103.4 and 103.2. With the truth both recover within 5 %;
/// 13edb2f compared with 110 and failed seed 2.
#[test]
fn shimmer_length_is_recovered_against_the_realised_field() {
    let dt = 1001.0 / 60000.0;
    let (abs, rel) = recovery::tolerance("shimmer.correlation_px").unwrap();
    for seed in [1u64, 2] {
        let s = Shimmer::draw(&mut draw_stream(seed, 5), 0.75, 110.0, 2.75);
        let fields = fields_of(&s, 2.75, 0.15, seed);
        let meas = quantities::shimmer_fit(&fields, 42.0)
            .unwrap()
            .correlation_px;
        let truth = recovery::shimmer_length_truth(&fields, &s, dt, 42.0, &|_, c| Some(c)).unwrap();
        assert!(
            (meas - truth).abs() <= 0.05 * truth,
            "seed {seed}: {meas} vs {truth}"
        );
        let row = recovery::tol_row(
            "shimmer.correlation_px",
            Some(truth),
            Some(meas),
            abs,
            rel,
            true,
            "",
        );
        assert_eq!(row["ok"], true, "seed {seed}: {row}");
    }
}

/// R6 (D-076 r): a shimmer length below the patch side (42 px here, the
/// bins' width) is below the report's resolution: an L = 20 px field reads
/// no number (a12aa81 gave the fit's raw value, about the patch scale), and
/// recovery against the true field's length is ok as both below
/// resolution. The L = 110 seeds above are unchanged.
#[test]
fn shimmer_length_below_the_patch_side_is_below_resolution() {
    let dt = 1001.0 / 60000.0;
    let s = Shimmer::draw(&mut draw_stream(4, 5), 0.75, 20.0, 2.75);
    let fields = fields_of(&s, 2.75, 0.15, 4);
    let fit = quantities::shimmer_fit(&fields, 42.0).unwrap();
    assert_eq!(fit.resolution_px, 42.0);
    assert!(
        fit.correlation_px < fit.resolution_px,
        "{}",
        fit.correlation_px
    );
    assert_eq!(fit.length(), None, "raw {}", fit.correlation_px);
    let truth = recovery::shimmer_length_truth(&fields, &s, dt, 42.0, &|_, c| Some(c)).unwrap();
    let row = recovery::length_row(
        Some(truth),
        Some((fit.correlation_px, fit.resolution_px)),
        true,
        20.0,
    );
    assert_eq!(row["ok"], true, "{row}");
    assert_eq!(row["both_below_resolution"], true, "{row}");
    // One clearly above, the other below: fails as before.
    let row = recovery::length_row(Some(110.0), Some((30.0, 42.0)), true, 110.0);
    assert_eq!(row["ok"], false, "{row}");
}

/// R6 (D-076 r): the range check's length row is `unmeasured` (not counted
/// against inside_every_range, listed in ranges_unmeasured with its reason)
/// when the reading is below resolution and the range reaches below it;
/// with the range's lo at or above the resolution it is `outside`.
#[test]
fn range_check_length_below_resolution_is_unmeasured() {
    let mut q = no_quantities();
    q.shimmer = Some(quantities::ShimmerFit {
        displacement_px: 0.75,
        correlation_px: 30.0,
        resolution_px: 42.0,
        bins: vec![],
        patches: 100,
        frames: 100,
    });
    q.shimmer_hz = Some(2.75);
    let model = OpcamModel::default_model().unwrap();
    let r = recovery::range_check(&model, &q, None, 9.0);
    let row = range_row(&r, "shimmer.correlation_px");
    assert_eq!(row["verdict"], "unmeasured", "{row}");
    assert!(row["measured"].is_null());
    let listed = |r: &serde_json::Value| {
        r["ranges_unmeasured"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x["key"] == "shimmer.correlation_px")
    };
    assert!(listed(&r), "{}", r["ranges_unmeasured"]);
    assert!(
        r["ranges_left"]
            .as_array()
            .unwrap()
            .iter()
            .all(|x| x["key"] != "shimmer.correlation_px")
    );
    let mut high = model.clone();
    for p in &mut high.params {
        if p.key() == "shimmer.correlation_px" {
            p.lo = 50.0;
        }
    }
    let r = recovery::range_check(&high, &q, None, 9.0);
    assert_eq!(
        range_row(&r, "shimmer.correlation_px")["verdict"],
        "outside"
    );
    assert!(!listed(&r), "{}", r["ranges_unmeasured"]);
}

/// PR #60 R7 F7 (D-076 s): turf seen at a grazing angle, as joint-worst's
/// framings see it (fine streaks across the image, strong in y; a slow
/// variation along it, a ramp in x inside every patch; two lines up the
/// image, the only clean x), at half raster, each frame warped by its own
/// 1.5 px shimmer of length 20 px, with noise. The pan error against the
/// true image motion (the camera plus the warp's patch-window part as the
/// fit's weights see it, the report's truth) is within 0.05 px RMS over
/// four frames. 5ea9d91 read 0.18 px: its floor left a patch's weak
/// direction its own information, far better than the warp's leak from the
/// strong direction allows, so hundreds of streak patches outvoted the
/// lines in x (joint-worst's x-only per-frame error).
#[test]
fn a_weak_direction_does_not_take_the_warp_into_the_fit() {
    let edge = |t: f64| 1.0 / (1.0 + (-t).exp());
    let scene = move |x: f64, y: f64| {
        let mut v = 500.0;
        for (ky, kx, a, ph) in [
            (0.23, 0.011, 30.0, 0.0),
            (0.37, -0.017, 22.0, 1.0),
            (0.61, 0.023, 14.0, 2.0),
            (0.15, 0.007, 25.0, 3.0),
        ] {
            v += a * (ky * y + kx * x + ph).sin();
        }
        v + 60.0 * (0.0045 * x + 0.3).sin()
            + 120.0 * (edge((x - 610.0) / 2.0) - edge((x - 640.0) / 2.0))
            + 120.0 * (edge((x - 1310.0) / 2.0) - edge((x - 1340.0) / 2.0))
    };
    let (w, h) = (960, 540);
    let k = 1920.0 / w as f64;
    let window = (2 * register::patch_half(w) + 1) as f64 * k;
    let reference = Reference::new(
        0,
        Pyramid::new(
            render_scene(w, h, &Similarity::IDENTITY, &scene, None, 3.0, 1),
            6,
        ),
    );
    let (mut sx, mut sy) = (0.0, 0.0);
    let frames = 4u64;
    for f in 0..frames {
        let truth = Similarity::from_parts(1.0, 0.0, 3.0 + 1.7 * f as f64, -2.0 + 0.9 * f as f64);
        let warp = Shimmer::draw(&mut draw_stream(100 + f, 8), 1.5, 20.0, 5.0);
        let frame = Pyramid::new(
            render_scene(w, h, &truth, &scene, Some(&warp), 3.0, 10 + f),
            6,
        );
        let r = register(
            &reference,
            &frame,
            &truth,
            SearchPlan::for_uncertainty(2.0, 6),
            4,
        )
        .unwrap();
        // The truth as the report's: content at frame q shows scene
        // S^-1(q + d(q)), so a patch sits at S(x0) less the warp averaged
        // over its window (5 x 5 cells by the patch's gradient energy per
        // axis), fitted with the fit's own weights.
        let (mut src, mut dst) = (Vec::new(), Vec::new());
        for m in &r.matches {
            let p = (m.x0.0 * k, m.x0.1 * k);
            let q = truth.apply(p.0, p.1);
            let cells = recovery::gradient_cells(&reference.pyr, m.x0.0 as usize, m.x0.1 as usize);
            let (mut acc, mut ws) = ([0.0; 2], [0.0; 2]);
            for cj in 0..5 {
                for ci in 0..5 {
                    let v = warp.at(
                        q.0 + (ci as f64 - 2.0) * window / 5.0,
                        q.1 + (cj as f64 - 2.0) * window / 5.0,
                        0.0,
                    );
                    for a in 0..2 {
                        acc[a] += cells[cj * 5 + ci][a] * v[a];
                        ws[a] += cells[cj * 5 + ci][a];
                    }
                }
            }
            src.push(p);
            dst.push((q.0 - acc[0] / ws[0], q.1 - acc[1] / ws[1]));
        }
        let t = Similarity::fit(&src, &dst, &r.weights).unwrap();
        sx += (r.sim.tx - t.tx).powi(2);
        sy += (r.sim.ty - t.ty).powi(2);
    }
    let (rx, ry) = ((sx / frames as f64).sqrt(), (sy / frames as f64).sqrt());
    assert!(rx < 0.05 && ry < 0.05, "pan {rx:.4} tilt {ry:.4} px RMS");
}

/// D-076 s: a ramp carries no displacement information. A patch whose only
/// x structure is a linear ramp (streaks in y) matches a copy shifted in x
/// as well as the true one once its offset is fitted: its x information is
/// zero and its y information is kept. 5ea9d91 counted the ramp's whole
/// gradient energy as x information.
#[test]
fn a_ramp_carries_no_displacement_information() {
    let scene =
        |x: f64, y: f64| 500.0 + 0.4 * x + 40.0 * (0.21 * y).sin() + 25.0 * (0.13 * y + 1.0).sin();
    let (w, h) = (384, 216);
    let k = 1920.0 / w as f64;
    let s = Similarity::from_parts(1.0, 0.0, 2.4, -1.3);
    let r = Pyramid::new(
        render_scene(w, h, &Similarity::IDENTITY, &scene, None, 1.0, 1),
        6,
    );
    let f = Pyramid::new(render_scene(w, h, &s, &scene, None, 1.0, 2), 6);
    let (_, info, _) = register::refine(&r, &f, &s, k, (190.0, 108.0), (0.0, 0.0)).unwrap();
    assert!(info[2] > 1.0, "y information {info:?}");
    assert!(info[0] < 1e-3 * info[2], "x information {info:?}");
    // Exactly: a constant gradient is the offset's column.
    let mut nm = [[0.0; 4]; 4];
    for (i, t) in [10.0, 20.0, 35.0, 50.0].into_iter().enumerate() {
        let j = [0.7, (i as f64).sin(), -t, -1.0];
        for u in 0..4 {
            for v in 0..4 {
                nm[u][v] += j[u] * j[v];
            }
        }
    }
    let h = register::displacement_information(&nm);
    assert!(h[0].abs() < 1e-9 && h[1].abs() < 1e-9, "{h:?}");
}

/// D-076 s: a return's generated offset is the realised one between the two
/// samples the report measures. On joint-worst's track: from the delivery's
/// end (where the generator draws a return) to the landing it is the draw;
/// from five frames earlier (where the hold the segmentation leaves ends)
/// its zoom differs from the draw by the creep over those frames, about
/// 0.07 percentage point at joint-worst's 1 % creep, most of the 0.1 point
/// tolerance (seed 3's render read 0.098 against the draws).
#[test]
fn a_returns_truth_is_the_realised_offset_between_the_measured_samples() {
    use crate::synth::motion::track::{Phase, Track};
    let m = OpcamModel::default_model().unwrap();
    let keys: Vec<String> = m
        .params
        .iter()
        .filter(|p| p.rendered())
        .map(|p| p.key())
        .collect();
    let jw: Vec<(&str, f64)> = keys
        .iter()
        .map(|k| (k.as_str(), m.param(k).map_or(0.0, |p| p.worst())))
        .collect();
    let track = Track::build(
        &motion_model(&jw),
        3,
        notele_core::geometry::ImageSize::HD_1080,
    )
    .unwrap();
    let dt = crate::synth::shot::frame_time_s(1);
    assert!(!track.returns.is_empty());
    for d in &track.returns {
        let del = track
            .segs
            .iter()
            .find(|s| s.phase == Phase::Delivery && s.pitch == Some(d.pitch))
            .unwrap();
        let c = del.correction.unwrap();
        let end = recovery::return_offset_truth(&track, del.t1, d.t_land);
        for (a, b) in [(end.0, d.dx_fw), (end.1, d.dy_fw), (end.2, d.zoom)] {
            assert!((a - b).abs() < 1e-12, "{end:?} vs the draw {d:?}");
        }
        let early = recovery::return_offset_truth(&track, del.t1 - 5.0 * dt, d.t_land);
        let r = 1.0 - 5.0 * dt / (c.creep_t1 - c.creep_t0);
        let want = (1.0 + d.zoom) * (1.0 + c.creep) / (1.0 + c.creep * r) - 1.0;
        assert!((early.2 - want).abs() < 1e-12, "{} vs {want}", early.2);
        assert!((early.2 - d.zoom).abs() > 5e-4, "{} vs {}", early.2, d.zoom);
    }
}

/// PR #60 F8 (D-076 r): one name for a row the report does not measure,
/// `unmeasured` (ACCEPTANCE §11.4), each with its reason: the shimmer length
/// below resolution (with `below_px`) and a width without a scale are in one
/// list, `ranges_unmeasured`, which holds exactly the rows of that verdict,
/// and the clip's `range check:` line and the summary line beside each
/// MANIFEST name them next to `inside every range`.
#[test]
fn unmeasured_rows_are_one_list_and_the_summaries_name_them() {
    let mut q = no_quantities();
    q.shimmer = Some(quantities::ShimmerFit {
        displacement_px: 0.75,
        correlation_px: 30.0,
        resolution_px: 42.0,
        bins: vec![],
        patches: 100,
        frames: 100,
    });
    q.shimmer_hz = Some(2.75);
    q.batter_framings = vec![FramingStart {
        group: 0,
        hold: 0,
        component: 0,
        pose: Similarity::IDENTITY,
        pitch: true,
    }];
    let model = OpcamModel::default_model().unwrap();
    let r = recovery::range_check(&model, &q, None, 9.0);
    assert!(!r.to_string().contains("unresolved"), "{r}");
    let list = r["ranges_unmeasured"].as_array().unwrap();
    let keys: Vec<&str> = list.iter().filter_map(|e| e["key"].as_str()).collect();
    let rows: Vec<&str> = r["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["verdict"] == "unmeasured")
        .filter_map(|row| row["key"].as_str())
        .collect();
    assert_eq!(keys, rows);
    let entry = |k: &str| list.iter().find(|e| e["key"] == k).unwrap();
    let length = entry("shimmer.correlation_px");
    assert_eq!(length["below_px"], 42.0, "{length}");
    assert!(
        length["reason"].as_str().unwrap().contains("L < 42 px"),
        "{length}"
    );
    let width = entry("zoom.frame_width_ft");
    assert!(
        width["reason"].as_str().unwrap().starts_with("no scale"),
        "{width}"
    );
    assert!(list.iter().all(|e| e["reason"].is_string()));
    assert_eq!(r["inside_every_range"], true);

    let text = clip_summary(&json!({ "range_check": r, "recovery": { "ran": false } }));
    let line = text
        .lines()
        .find(|l| l.starts_with("  range check:"))
        .unwrap();
    assert!(
        line.starts_with(&format!(
            "  range check: inside every range true (unmeasured: {}); left: []; at edge: []",
            keys.join(", ")
        )),
        "{line}"
    );
    assert!(line.contains("zoom.frame_width_ft") && line.contains("shimmer.correlation_px"));

    let root = json!({
        "label": "synthetic", "input": "sweep", "recovery_ok": true,
        "clips": [{
            "path": "joint-worst", "recovery_ok": true, "inside_every_range": true,
            "ranges_left": [], "ranges_at_edge": [{ "key": "zoom.step" }],
            "ranges_unmeasured": [length],
            "failed": [],
        }, {
            "path": "shake.amplitude_px/L2", "recovery_ok": true, "inside_every_range": true,
            "ranges_left": [], "ranges_at_edge": [], "ranges_unmeasured": [], "failed": [],
        }],
    });
    let summary = manifest_summary(&root);
    let lines: Vec<&str> = summary.lines().collect();
    assert_eq!(
        lines[1],
        "  joint-worst                  recovery ok   inside every range true (unmeasured: shimmer.correlation_px) outside [] at edge [\"zoom.step\"] failed []"
    );
    assert_eq!(
        lines[2],
        "  shake.amplitude_px/L2        recovery ok   inside every range true outside [] at edge [] failed []"
    );
}

/// D-076 s: the inlier test leaves out the leak. Isotropic patches with
/// 0.5 px of local warp (so the model-error sigma is about 0.5 px), and one
/// patch strong in y (information 1000 px^-2) and weak in x (1 px^-2) off by
/// 5 px in x: the leak floor gives its x a variance of about 250 px^2, so the
/// fit keeps its full weight there (it is weighted down by its information,
/// not by Huber), but against its information and the isotropic floor it is
/// 4.5 sigma off, not an inlier, and stays out of the shimmer field.
#[test]
fn a_weak_direction_off_by_its_leak_is_not_an_inlier() {
    let mut rng = draw_stream(9, 4);
    let mut gauss = || {
        let (u1, u2) = (1.0 - rng.unit(), rng.unit());
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    };
    let mut matches = Vec::new();
    for j in 0..10 {
        for i in 0..16 {
            let x0 = (60.0 + 120.0 * i as f64, 60.0 + 105.0 * j as f64);
            matches.push(register::Match {
                patch: matches.len(),
                x0,
                m: (x0.0 + 3.0 + 0.5 * gauss(), x0.1 - 2.0 + 0.5 * gauss()),
                info: [100.0, 0.0, 100.0],
                ncc: 0.99,
            });
        }
    }
    let x0 = (980.0, 530.0);
    matches.push(register::Match {
        patch: matches.len(),
        x0,
        m: (x0.0 + 3.0 + 5.0, x0.1 - 2.0),
        info: [1.0, 0.0, 1000.0],
        ncc: 0.99,
    });
    let fit = register::robust_fit(&matches, 1.0).unwrap();
    assert!((0.4..0.6).contains(&fit.sigma), "sigma {}", fit.sigma);
    let last = matches.len() - 1;
    assert!(
        fit.norm[last] > register::INLIER_SIGMAS,
        "norm {}",
        fit.norm[last]
    );
    // Its x weight is the leak floor's, not Huber's.
    let lf = register::floored([1.0, 0.0, 1000.0], fit.sigma);
    assert!((fit.weights[last][0] - lf[0]).abs() < 1e-12 * lf[0].max(1.0));
    assert!(
        fit.norm[..last]
            .iter()
            .filter(|q| **q <= register::INLIER_SIGMAS)
            .count()
            >= 150
    );
}
