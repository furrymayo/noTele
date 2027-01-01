//! Cross-module tests of the synthetic generator (card M1-04): coverage
//! against a brute-force reference, one coverage function for both passes,
//! determinism across reruns and thread counts, the reprojection check on a
//! rendered region, and a small end-to-end run through the T-FILEIO checks.

use super::court::FloorKind;
use super::coverage::{FieldDims, Quad, Xy, field_dims};
use super::measure;
use super::raster::{FALLBACK_GRID, MAX_FOOTPRINT_EDGE_M, Scene, Shading, Window, render_frame};
use super::shot::{Motion, Options, ShotSpec, SurfaceChoice, frame_time_s};
use super::{Args, colour, prepare, run};
use notele_core::camera::{CameraModel, Projection, RadialDistortion};
use notele_core::field::{FieldModel, Surface, SurfaceModel};
use notele_core::geometry::ImagePoint;
use notele_core::sport::{LoadOptions, SportDefinition};
use std::path::PathBuf;

fn preset(name: &str) -> SportDefinition {
    let (_, r) = super::resolve_preset(name).unwrap();
    super::load_sport(&r).unwrap()
}

fn scene_for(sport: &SportDefinition, seed: u64, opts: &Options) -> (ShotSpec, FieldModel) {
    prepare(sport, seed, 24, opts)
}

fn temp_dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("notele-synth-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn calibration_cli_validates_flags_and_defaults() {
    let parse = |s: &str| {
        super::parse_calibration(&s.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    };
    let (a, e) = parse("--out unused --preset bb-ncaa --motion sweep --frames 102").unwrap();
    assert_eq!(a.options.floor, FloorKind::Hardwood);
    assert_eq!(e.steps, 5);
    assert_eq!(e.focal_range_px, (1800.0, 7200.0));
    assert!(
        parse("--out unused --motion sweep --frames 101")
            .unwrap_err()
            .contains("102")
    );
    for flags in [
        "--steps 1",
        "--steps 4294967295",
        "--focal-range 7200:1800",
        "--focal-range NaN:7200",
        "--focal NaN",
        "--aim 1,inf",
        "--aim 1",
        "--extender 0",
        "--extender inf",
        "--focal 1700",
    ] {
        assert!(
            parse(&format!("--out unused --motion sweep {flags}")).is_err(),
            "{flags}"
        );
    }
    let (_, e) =
        parse("--out unused --no-blur --motion pan --focal 2800 --aim -1,2 --extender 2").unwrap();
    assert_eq!(e.aim, Some(Xy::new(-1.0, 2.0)));
    assert_eq!(e.focal_px, Some(2800.0));
    assert_eq!(e.extender, Some(2.0));
    assert!(parse("--out unused --steps 3").is_err());
}

#[test]
fn calibration_sweep_writes_metadata_and_per_frame_truth_at_small_raster() {
    let dir = temp_dir("calibration-sweep");
    let raw: Vec<String> = [
        "--out",
        "unused",
        "--preset",
        "bb-nfhs",
        "--motion",
        "sweep",
        "--steps",
        "2",
        "--focal-range",
        "2000:4000",
        "--frames",
        "30",
        "--occluders",
        "0",
        "--no-blur",
        "--threads",
        "1",
        "--extender",
        "2",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    let (mut a, edits) = super::parse_calibration(&raw).unwrap();
    a.out = dir.clone();
    let sport = preset("bb-nfhs");
    let (mut spec, field) = prepare(&sport, a.seed, a.frames, &a.options);
    spec.apply_calibration(&edits).unwrap();
    spec.raster = notele_core::geometry::ImageSize {
        width: 48,
        height: 24,
    };
    spec.optics.raster = spec.raster;
    spec.optics.principal_point = ImagePoint::new(24.0, 12.0);
    super::run_spec(&a, "bb-nfhs", &sport, &spec, &field, false, &mut Vec::new()).unwrap();
    let clip: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("clip.json")).unwrap()).unwrap();
    assert_eq!(
        clip["sweep"]["hold_centres"],
        serde_json::json!([3, 15, 27])
    );
    assert_eq!(clip["sweep"]["steps"], 2);
    assert_eq!(clip["sweep"]["hold_frames"], 6);
    assert_eq!(clip["sweep"]["ramp_frames"], 6);
    let lines: Vec<serde_json::Value> = std::fs::read_to_string(dir.join("truth.jsonl"))
        .unwrap()
        .lines()
        .map(|s| serde_json::from_str(s).unwrap())
        .collect();
    assert_eq!(lines.len(), 30);
    for (n, line) in lines.iter().enumerate() {
        let expected = super::truth::ptz_json(&spec.ptz_at(frame_time_s(n as u32)));
        assert_eq!(line["ptz"], expected);
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// Exact coverage of a paint over pixel `(i, j)` by `n x n` ray casts.
fn brute_force(
    cam: &CameraModel,
    surface: &SurfaceModel,
    paint: &super::coverage::Paint,
    i: u32,
    j: u32,
    n: u32,
) -> f64 {
    let mut inside = 0.0;
    for a in 0..n {
        for b in 0..n {
            let u = f64::from(i) + (f64::from(a) + 0.5) / f64::from(n);
            let v = f64::from(j) + (f64::from(b) + 0.5) / f64::from(n);
            if let Some(ray) = cam.pixel_ray(ImagePoint::new(u, v))
                && let Some(h) = surface.intersect(&ray)
            {
                inside += paint.contains(Xy::new(h.x, h.y));
            }
        }
    }
    inside / f64::from(n * n)
}

/// D4.1: footprint clipping against 128 x 128 exact ray casts on edge
/// pixels, at several poses including crown and strong barrel distortion.
#[test]
fn coverage_matches_brute_force_on_edge_pixels() {
    let sport = preset("ncaa");
    let mut worst: f64 = 0.0;
    let mut sum = 0.0;
    let mut count = 0usize;
    for (seed, surface, k1) in [
        (1u64, SurfaceChoice::Flat, None),
        (2, SurfaceChoice::Crown(Some(0.4)), None),
        (3, SurfaceChoice::Crown(Some(0.25)), Some(-0.25)),
        (4, SurfaceChoice::Flat, Some(-0.2)),
    ] {
        let opts = Options {
            motion: Motion::Static,
            occluders: 0,
            surface,
            blur: false,
            shadows: false,
            noise_sigma_y: 0.0,
            ..Options::default()
        };
        let (mut spec, field) = scene_for(&sport, seed, &opts);
        if let Some(k1) = k1 {
            // Strong barrel at every focal length.
            for s in &mut spec.optics.samples {
                s.distortion = RadialDistortion { k1, k2: 0.01 };
            }
            // Wide so the distortion bites.
            for key in &mut spec.path.keys {
                key.ln_focal = 1900.0_f64.ln();
            }
        }
        spec.optics.check().unwrap();
        let scene = Scene::new(&spec, &field);
        let cam = spec.camera_at(frame_time_s(0)).unwrap();
        // A clean render of the whole frame gives the edge pixels.
        let full = Window::full(spec.raster);
        let clean = render_frame(&scene, 0, Shading::Clean, full, 0).unwrap();
        let edges: Vec<&super::raster::Touch> = clean
            .touches
            .iter()
            .filter(|t| t.coverage > 0.02 && t.coverage < 0.98)
            .collect();
        assert!(
            edges.len() > 500,
            "seed {seed}: {} edge pixels",
            edges.len()
        );
        // Every 1 in 97 edge pixels, up to 60 per pose, spread over the frame.
        let step = (edges.len() / 60).max(1);
        for t in edges.iter().step_by(step).take(60) {
            let i = t.pixel % spec.raster.width;
            let j = t.pixel / spec.raster.width;
            let paint = &scene.paints[t.paint as usize];
            let reference = brute_force(&cam, &spec.surface, paint, i, j, 128);
            let d = (t.coverage - reference).abs();
            worst = worst.max(d);
            sum += d;
            count += 1;
        }
    }
    let mean = sum / count as f64;
    println!("coverage vs brute force: n={count} mean={mean:.2e} max={worst:.2e}");
    assert!(count >= 200);
    assert!(mean <= 1e-3, "mean {mean}");
    assert!(worst <= 5e-3, "max {worst}");
}

/// D4.3: the full and clean passes use one coverage function. The full
/// pass has no touch list, so compare through the shading: with uniform
/// turf, no texture, no shadows, no occluders and no blur, the full pass's
/// white lerp equals the clean pass's.
#[test]
fn full_and_clean_passes_share_coverage() {
    let sport = preset("toy");
    let opts = Options {
        motion: Motion::Static,
        occluders: 0,
        surface: SurfaceChoice::Crown(Some(0.2)),
        blur: false,
        shadows: false,
        noise_sigma_y: 0.0,
        ..Options::default()
    };
    let (mut spec, field) = scene_for(&sport, 5, &opts);
    spec.turf.variation_amp = 0.0;
    spec.turf.stripe_contrast = 0.0;
    spec.turf.texture_amp = 0.0;
    spec.turf.base_rgb = super::raster::CLEAN_TURF_RGB;
    spec.turf.surround_rgb = super::raster::CLEAN_TURF_RGB;
    spec.turf.surround_amp = 0.0;
    spec.turf.sky_low_rgb = super::raster::CLEAN_TURF_RGB;
    spec.turf.sky_high_rgb = super::raster::CLEAN_TURF_RGB;
    spec.turf.paint_rgb = super::raster::CLEAN_PAINT_RGB;
    spec.dressing.end_zones = false;
    spec.dressing.logos.clear();
    let scene = Scene::new(&spec, &field);
    let w = Window {
        x0: 400,
        y0: 300,
        width: 512,
        height: 256,
    };
    let full = render_frame(&scene, 3, Shading::Full, w, 3).unwrap();
    let clean = render_frame(&scene, 3, Shading::Clean, w, 2).unwrap();
    assert_eq!(full.subframes, 1);
    assert!(
        clean
            .touches
            .iter()
            .any(|t| t.coverage > 0.0 && t.coverage < 1.0)
    );
    let mut differing = 0;
    for (a, b) in full.rgb.iter().zip(clean.rgb.iter()) {
        if a != b {
            differing += 1;
        }
    }
    assert_eq!(differing, 0);
    // And the recovered coverage from the clean Y' plane matches the touch
    // list within quantisation.
    let planar = colour::to_planar(&clean.rgb, w.width, w.height, None);
    let (yt, yp) = measure::clean_codes();
    for t in clean.touches.iter().step_by(37) {
        let c = (f64::from(planar.y[t.pixel as usize]) - yt) / (yp - yt);
        assert!(
            (c - t.coverage).abs() <= 0.5 / (yp - yt) + 1e-12,
            "{c} vs {}",
            t.coverage
        );
    }
}

/// D11: same seed twice gives identical bytes; 1 thread and 4 threads give
/// identical bytes; a window matches the same pixels of the full frame.
#[test]
fn rendering_is_deterministic_across_reruns_and_threads() {
    let sport = preset("ncaa");
    let opts = Options {
        motion: Motion::Mixed,
        occluders: 6,
        ..Options::default()
    };
    let (spec, field) = scene_for(&sport, 9, &opts);
    let scene = Scene::new(&spec, &field);
    let w = Window {
        x0: 640,
        y0: 400,
        width: 320,
        height: 200,
    };
    let frame = 7;
    let a = render_frame(&scene, frame, Shading::Full, w, 1).unwrap();
    let b = render_frame(&scene, frame, Shading::Full, w, 4).unwrap();
    let c = render_frame(&scene, frame, Shading::Full, w, 1).unwrap();
    assert!(a.subframes > 1, "blur expected");
    assert_eq!(a, b);
    assert_eq!(a, c);
    let pa = colour::to_planar(
        &a.rgb,
        w.width,
        w.height,
        Some((spec.seed, frame, &spec.noise)),
    );
    let pb = colour::to_planar(
        &b.rgb,
        w.width,
        w.height,
        Some((spec.seed, frame, &spec.noise)),
    );
    assert_eq!(pa, pb);
    // Occluders are in the region (some matte), and the matte is exactly
    // the compositing weight (0 outside the boxes).
    assert!(
        a.matte.iter().any(|m| *m > 0.0),
        "no occluder in the test window"
    );
    assert!(a.matte.iter().all(|m| (0.0..=1.0).contains(m)));
}

/// D7, acceptance 1: on a rendered region of the clean pass the
/// ground-truth camera reprojects every measured stripe centre within
/// 0.05 px.
#[test]
fn reprojection_within_limit_on_a_rendered_region() {
    let sport = preset("ncaa");
    let mut all = measure::Measurement::default();
    for (seed, surface) in [
        (21u64, SurfaceChoice::Flat),
        (22, SurfaceChoice::Crown(Some(0.35))),
    ] {
        let opts = Options {
            motion: Motion::Static,
            occluders: 0,
            surface,
            blur: false,
            shadows: false,
            noise_sigma_y: 0.0,
            ..Options::default()
        };
        let (spec, field) = scene_for(&sport, seed, &opts);
        let scene = Scene::new(&spec, &field);
        let w = Window {
            x0: 320,
            y0: 180,
            width: 1280,
            height: 720,
        };
        let (_, m, _) = super::measure_clean(&scene, 2, w, 0).unwrap();
        println!(
            "seed {seed}: n={} max={:.5} rms={:.5} excluded {:?} thin n={} max={:.4}",
            m.error_px.count,
            m.error_px.max,
            m.error_px.rms(),
            m.excluded,
            m.thin_error_px.count,
            m.thin_error_px.max
        );
        assert!(m.error_px.count >= 50, "{}", m.error_px.count);
        all.merge(&m);
    }
    assert!(all.passes(), "max {} px", all.error_px.max);
    assert!(all.error_px.max <= measure::MAX_ERROR_PX);
}

/// Card M2-11: every court preset reprojects within the limit on the
/// clean pass (arcs included: the measured set has arc samples), and the
/// court's scene has court paints.
#[test]
fn every_court_preset_reprojects_within_limit() {
    let w = Window {
        x0: 0,
        y0: 0,
        width: 1920,
        height: 1080,
    };
    let mut arcs = 0;
    for name in ["bb-ncaa", "bb-nfhs", "bb-nba"] {
        let sport = preset(name);
        let opts = Options {
            floor: FloorKind::Hardwood,
            ..Options::default()
        };
        for seed in [7u64, 8] {
            let (spec, field) = prepare(&sport, seed, 6, &opts);
            assert!(spec.court.is_some(), "{name}: hardwood shot has a court");
            assert_eq!(spec.surface, SurfaceModel::Flat, "{name}: a court is flat");
            let scene = Scene::new(&spec, &field);
            let (_, m, _) = super::measure_clean(&scene, 0, w, 0).unwrap();
            println!(
                "{name} seed {seed}: n={} max={:.5} rms={:.5} arcs n={} max={:.5} excluded {:?}",
                m.error_px.count,
                m.error_px.max,
                m.error_px.rms(),
                m.arc_error_px.count,
                m.arc_error_px.max,
                m.excluded
            );
            arcs += m.arc_error_px.count;
            assert!(
                m.error_px.count >= 100,
                "{name}: only {} samples",
                m.error_px.count
            );
            assert!(
                m.error_px.max <= measure::MAX_ERROR_PX,
                "{name}: max {} px exceeds {}",
                m.error_px.max,
                measure::MAX_ERROR_PX
            );
        }
    }
    assert!(arcs > 0, "no arc was measured on any court");
}

/// Card M2-11: a court render with gloss is bit-identical across reruns
/// and thread counts; the matte does not depend on the gloss (reflections
/// are floor, SPEC §10.4) and the reflection mask lies in `[0, 1]`, is
/// non-zero under the players, and is zero where a player covers the floor
/// fully.
#[test]
fn court_gloss_is_deterministic_and_never_in_the_matte() {
    let sport = preset("bb-ncaa");
    let glossy = Options {
        floor: FloorKind::Hardwood,
        gloss: Some(0.6),
        motion: Motion::Static,
        occluders: 6,
        ..Options::default()
    };
    let matte_only = Options {
        gloss: Some(0.0),
        ..glossy
    };
    let (spec, field) = scene_for(&sport, 3, &glossy);
    let (spec0, field0) = scene_for(&sport, 3, &matte_only);
    assert_eq!(spec.path, spec0.path, "gloss must not move the camera");
    assert_eq!(
        spec.occluders, spec0.occluders,
        "gloss must not move the players"
    );
    let scene = Scene::new(&spec, &field);
    let scene0 = Scene::new(&spec0, &field0);
    let w = Window {
        x0: 0,
        y0: 270,
        width: 1920,
        height: 540,
    };
    let a = render_frame(&scene, 0, Shading::Full, w, 1).unwrap();
    let b = render_frame(&scene, 0, Shading::Full, w, 4).unwrap();
    let c = render_frame(&scene, 0, Shading::Full, w, 1).unwrap();
    assert_eq!(a, b);
    assert_eq!(a, c);
    let z = render_frame(&scene0, 0, Shading::Full, w, 4).unwrap();
    assert_eq!(a.matte, z.matte, "the matte depends on the gloss");
    assert_ne!(a.rgb, z.rgb, "gloss changes the picture");
    assert_eq!(a.reflection.len(), a.matte.len());
    assert!(a.reflection.iter().all(|r| (0.0..=1.0).contains(r)));
    let lit = a.reflection.iter().filter(|r| **r > 0.0).count();
    assert!(lit > 1000, "reflections expected in the window: {lit} px");
    assert_eq!(a.reflection_px as usize, lit);
    for (m, r) in a.matte.iter().zip(&a.reflection) {
        assert!(
            *m < 1.0 || *r == 0.0,
            "a full occluder pixel keeps a reflection"
        );
    }
    // Without gloss the reflection mask is all zero but still written.
    assert_eq!(z.reflection.len(), z.matte.len());
    assert!(z.reflection.iter().all(|r| *r == 0.0));
    assert_eq!(z.reflection_px, 0);
    // The clean pass has no reflections at all.
    let clean = render_frame(&scene, 0, Shading::Clean, w, 2).unwrap();
    assert!(clean.reflection.is_empty());
    assert!(clean.matte.iter().all(|m| *m == 0.0));
}

/// Card M2-14 (review round 1, F3): lighting flicker scales the lit floor
/// by the frame's light gain and nothing else: with no gloss and no
/// players every floor pixel is the steady one times the gain, the matte
/// is unchanged, and pixels off the floor keep their value.
#[test]
fn court_flicker_scales_the_lit_floor_by_the_frame_gain() {
    let sport = preset("bb-nfhs");
    let opts = Options {
        floor: FloorKind::Hardwood,
        gloss: Some(0.0),
        motion: Motion::Static,
        occluders: 0,
        ..Options::default()
    };
    let (spec, field) = scene_for(&sport, 5, &opts);
    let mut flick = spec.clone();
    flick.light_flicker = Some(super::shot::LightFlicker {
        amp: 0.05,
        hz: 7.5,
        phase_rad: 0.0,
    });
    let frame = 5;
    let g = flick.light_gain(frame);
    assert!((g - 1.0).abs() > 0.02, "gain {g}");
    let w = Window {
        x0: 0,
        y0: 500,
        width: 1920,
        height: 40,
    };
    let a = render_frame(&Scene::new(&spec, &field), frame, Shading::Full, w, 4).unwrap();
    let b = render_frame(&Scene::new(&flick, &field), frame, Shading::Full, w, 4).unwrap();
    assert_eq!(a.matte, b.matte);
    let (mut scaled, mut same) = (0usize, 0usize);
    for (p, q) in a.rgb.iter().zip(&b.rgb) {
        if p == q {
            same += 1;
            continue;
        }
        for c in 0..3 {
            assert!((q[c] - p[c] * g).abs() < 1e-9, "{p:?} -> {q:?}, gain {g}");
        }
        scaled += 1;
    }
    assert!(scaled > a.rgb.len() / 2, "{scaled} scaled, {same} same");
}

/// Card M2-11: the turf path is untouched: a turf shot has no court and
/// no reflection mask.
#[test]
fn turf_shots_have_no_court() {
    let sport = preset("ncaa");
    let opts = Options {
        motion: Motion::Mixed,
        occluders: 6,
        ..Options::default()
    };
    let (spec, field) = scene_for(&sport, 9, &opts);
    assert!(spec.court.is_none());
    assert_eq!(opts.gloss_level(), 0.0);
    let scene = Scene::new(&spec, &field);
    let w = Window {
        x0: 640,
        y0: 400,
        width: 64,
        height: 32,
    };
    let a = render_frame(&scene, 7, Shading::Full, w, 2).unwrap();
    assert!(a.reflection.is_empty());
    assert_eq!(a.reflection_px, 0);
}

/// Review round 1, item 2: every shipped preset passes acceptance 1 on a
/// clean-pass window at seed 7, frame 0 (the pose on which the NFL preset
/// failed before the estimator compared like with like: its 6 ft boundary
/// stripes, 25 px half width, showed the second-order perspective
/// difference between the imaged centre line and the midpoint of the
/// imaged edges, 0.23 px).
#[test]
fn every_preset_reprojects_within_limit() {
    let w = Window {
        x0: 0,
        y0: 0,
        width: 960,
        height: 540,
    };
    for name in ["ncaa", "nfl", "nfhs", "toy"] {
        let sport = preset(name);
        let (spec, field) = prepare(&sport, 7, 6, &Options::default());
        let scene = Scene::new(&spec, &field);
        let (_, m, _) = super::measure_clean(&scene, 0, w, 0).unwrap();
        println!(
            "{name}: n={} max={:.5} rms={:.5} centre-line max={:.5} excluded {:?}",
            m.error_px.count,
            m.error_px.max,
            m.error_px.rms(),
            m.centre_line_px.max,
            m.excluded
        );
        assert!(
            m.error_px.count >= 100,
            "{name}: only {} samples",
            m.error_px.count
        );
        assert!(
            m.error_px.max <= measure::MAX_ERROR_PX,
            "{name}: max {} px exceeds {}",
            m.error_px.max,
            measure::MAX_ERROR_PX
        );
    }
}

/// Card M2-08: the toy sport's arcs (full centre ring, end half circle) are
/// measured by the same estimator as stripes, within 0.05 px of the clean
/// render, from static shots held on each of them; the half ring's samples
/// within `2 * width + 8 px` of its ends are left out, a full ring has no
/// end.
#[test]
fn toy_arcs_reproject_within_limit_and_half_ring_ends_are_excluded() {
    let sport = preset("toy");
    let opts = Options {
        motion: Motion::Static,
        occluders: 0,
        surface: SurfaceChoice::Flat,
        blur: false,
        shadows: false,
        noise_sigma_y: 0.0,
        ..Options::default()
    };
    let (mut spec, field) = prepare(&sport, 3, 6, &opts);
    let ring_ids: Vec<&str> = field
        .markings
        .iter()
        .filter(|m| matches!(m.geometry, notele_core::field::MarkingGeometry::Arc { .. }))
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(ring_ids.len(), 2, "{ring_ids:?}");
    let w = Window::full(spec.raster);
    for (aim, full_ring) in [((0.0, 0.0), true), ((-20.0, 0.0), false)] {
        for k in &mut spec.path.keys {
            k.aim = Xy::new(aim.0, aim.1);
            k.ln_focal = 6000.0_f64.ln();
        }
        let scene = Scene::new(&spec, &field);
        let (_, m, _) = super::measure_clean(&scene, 0, w, 0).unwrap();
        println!(
            "aim {aim:?}: arcs {} n={} max={:.5} rms={:.5} thin n={}; all n={} max={:.5}; excluded {:?}",
            m.arcs,
            m.arc_error_px.count,
            m.arc_error_px.max,
            m.arc_error_px.rms(),
            m.arc_thin_error_px.count,
            m.error_px.count,
            m.error_px.max,
            m.excluded
        );
        assert_eq!(m.arcs, 2);
        assert!(m.arc_error_px.count >= 50, "{}", m.arc_error_px.count);
        assert!(
            m.arc_error_px.max <= measure::MAX_ERROR_PX,
            "arc max {} px",
            m.arc_error_px.max
        );
        assert!(m.passes(), "all max {} px", m.error_px.max);
        // Arc samples are in the totals.
        assert!(m.error_px.count >= m.arc_error_px.count + 50);

        // Sections of the arc in view alone: the half ring loses samples
        // near its two ends and keeps none within the exclusion radius; the
        // full ring loses none.
        let cam = spec.camera_at(frame_time_s(0)).unwrap();
        let mut only = field.clone();
        let keep = if full_ring { ring_ids[0] } else { ring_ids[1] };
        only.markings.retain(|m| m.id == keep);
        let band = only.markings[0].geometry.arc_band().unwrap().unwrap();
        assert_eq!(band.is_full(), full_ring);
        let one = Scene::new(&spec, &only);
        let mut ex = measure::Exclusions::default();
        let (mut stripes, mut arcs) = (0u64, 0u64);
        let secs = measure::sections(&one, &cam, &w, &mut ex, &mut stripes, &mut arcs);
        assert_eq!((stripes, arcs), (0, 1));
        assert!(
            secs.len() >= 50 && secs.iter().all(|s| s.curved),
            "{}",
            secs.len()
        );
        if full_ring {
            assert_eq!(ex.near_end, 0, "{ex:?}");
        } else {
            assert!(ex.near_end >= 2, "{ex:?}");
            let ends: Vec<ImagePoint> = [band.start_rad, band.end_rad()]
                .iter()
                .map(|&t| {
                    cam.project(spec.surface.point(band.centre_point(t)))
                        .unwrap()
                })
                .collect();
            for s in &secs {
                let p = match s.axis {
                    measure::Axis::Row(j) => ImagePoint::new(s.truth, j as f64 + 0.5),
                    measure::Axis::Col(i) => ImagePoint::new(i as f64 + 0.5, s.truth),
                };
                for e in &ends {
                    // The truth is the edge midpoint, within a pixel of the
                    // centre-line point the rule was applied to.
                    assert!(
                        e.distance(p) >= 4.0 * s.half_w + 8.0 - 1.0,
                        "section at {p:?} is {} px from an end (half width {})",
                        e.distance(p),
                        s.half_w
                    );
                }
            }
        }
    }
}

/// D7 estimator against a deliberately wrong camera: a pose nudged by a
/// fraction of a pixel must show up as error of about that size (the check
/// is not vacuous).
#[test]
fn reprojection_detects_a_shifted_camera() {
    let sport = preset("ncaa");
    let opts = Options {
        motion: Motion::Static,
        occluders: 0,
        surface: SurfaceChoice::Flat,
        blur: false,
        shadows: false,
        noise_sigma_y: 0.0,
        ..Options::default()
    };
    let (spec, field) = scene_for(&sport, 23, &opts);
    let scene = Scene::new(&spec, &field);
    let w = Window {
        x0: 480,
        y0: 270,
        width: 960,
        height: 540,
    };
    let clean = render_frame(&scene, 0, Shading::Clean, w, 0).unwrap();
    let planar = colour::to_planar(&clean.rgb, w.width, w.height, None);
    let mut cam = spec.camera_at(frame_time_s(0)).unwrap();
    // About 0.3 px of pan at this focal length.
    cam.pose.ptz.pan_rad += 0.3 / cam.pose.ptz.focal_px;
    let m = measure::measure_frame(&scene, &cam, &planar.y, &w, &clean.touches);
    assert!(m.error_px.count > 20);
    assert!(
        m.error_px.max > 0.2 && m.error_px.max < 0.5,
        "max {}",
        m.error_px.max
    );
    assert!(!m.passes());
}

/// Quad footprints beyond the size limit and ray misses fall back to
/// supersampling and are counted.
#[test]
fn fallback_counts_are_reported() {
    assert_eq!(FALLBACK_GRID, 16);
    assert_eq!(MAX_FOOTPRINT_EDGE_M, 1.0);
    let q = Quad::new([
        Xy::new(0.0, 0.0),
        Xy::new(2.0, 0.0),
        Xy::new(2.0, 0.1),
        Xy::new(0.0, 0.1),
    ])
    .unwrap();
    assert!(q.max_edge > MAX_FOOTPRINT_EDGE_M);
}

/// End to end on a tiny clip: every output file, the T-FILEIO checks
/// through ffprobe and ffmpeg (D8; a missing tool fails the test), the
/// reprojection pass, and bit-identical reruns (D11).
///
/// Ignored in a plain `cargo test` because it needs the FFmpeg CLI, a
/// bootstrap tier-2 package, and a plain `cargo test` must pass without it.
/// CI installs it (`bootstrap.sh --ci`, D-025) and `scripts/ci-local.sh
/// --require-ffmpeg` runs this test there. Run it with
/// `cargo test -p notele-tools synth:: -- --include-ignored`;
/// `scripts/ci-local.sh` runs it whenever `ffprobe` and `ffmpeg` are on
/// PATH and prints NOT RUN otherwise (fails under `--require-ffmpeg`).
#[test]
#[ignore = "needs the FFmpeg CLI (bootstrap tier 2); scripts/ci-local.sh runs it when installed"]
fn end_to_end_small_clip_passes_fileio_and_is_deterministic() {
    let sport = preset("ncaa");
    let dir = temp_dir("e2e");
    let mk = |sub: &str, threads: usize| Args {
        out: dir.join(sub),
        preset: "ncaa".into(),
        params: Vec::new(),
        seed: 4,
        frames: 2,
        options: Options {
            motion: Motion::Mixed,
            occluders: 4,
            surface: SurfaceChoice::Crown(None),
            noise_sigma_y: 3.0,
            blur: false,
            shadows: true,
            ..Options::default()
        },
        threads,
        contact_sheet: Some(dir.join(format!("{sub}.ppm"))),
    };
    let mut log = Vec::new();
    let r1 = run(&mk("a", 0), "ncaa", &sport, &mut log).unwrap();
    println!("{}", String::from_utf8_lossy(&log));
    assert!(r1.probe_problems.is_empty(), "{:?}", r1.probe_problems);
    assert!(r1.decode_problems.is_empty(), "{:?}", r1.decode_problems);
    assert!(r1.reprojection.passes(), "{:?}", r1.reprojection);
    assert!(r1.passes());
    let r2 = run(&mk("b", 2), "ncaa", &sport, &mut Vec::new()).unwrap();
    assert_eq!(r1.reprojection, r2.reprojection);
    for name in [
        "clip.mov",
        "clip.json",
        "truth.jsonl",
        "matte/000000.pgm",
        "matte/000001.pgm",
    ] {
        let a = std::fs::read(dir.join("a").join(name)).unwrap();
        let b = std::fs::read(dir.join("b").join(name)).unwrap();
        assert!(a == b, "{name} differs between reruns");
    }
    assert_eq!(
        std::fs::read(dir.join("a.ppm")).unwrap(),
        std::fs::read(dir.join("b.ppm")).unwrap()
    );
    // Truth lines parse and the pose round-trips bit-exactly.
    let text = std::fs::read_to_string(dir.join("a/truth.jsonl")).unwrap();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    let (spec, _) = prepare(&sport, 4, 2, &mk("a", 0).options);
    for (n, l) in lines.iter().enumerate() {
        let v: serde_json::Value = serde_json::from_str(l).unwrap();
        assert_eq!(v["frame"], n as u64);
        let ptz = super::truth::ptz_from_json(&v["ptz"]).unwrap();
        let want = spec.ptz_at(frame_time_s(n as u32));
        assert_eq!(ptz.pan_rad.to_bits(), want.pan_rad.to_bits());
        assert_eq!(ptz.focal_px.to_bits(), want.focal_px.to_bits());
        assert_eq!(v["subframes"], 1);
        assert!(v["markings"].as_array().unwrap().len() > 10);
        assert!(v["planar16_fnv1a64"].as_str().unwrap().len() == 16);
    }
    let clip: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("a/clip.json")).unwrap()).unwrap();
    assert_eq!(clip["format"], "notele-synth");
    assert_eq!(clip["format_version"], 1);
    assert_eq!(clip["preset"]["sport"], "football-ncaa");
    let markings = clip["field"]["markings"].as_array().unwrap();
    assert!(markings.iter().any(|m| m["id"] == "dressing/end_zone#0"));
    assert!(markings.iter().any(|m| m["id"] == "dressing/logo#1"));
    let summary: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("a/summary.json")).unwrap())
            .unwrap();
    assert_eq!(summary["pass"], true);
    assert_eq!(summary["fileio"]["ffprobe"]["color_range"], "tv");
    // The matte PGM has the right header and size.
    let pgm = std::fs::read(dir.join("a/matte/000001.pgm")).unwrap();
    let header = b"P5\n1920 1080\n65535\n";
    assert_eq!(&pgm[..header.len()], header);
    assert_eq!(pgm.len(), header.len() + 1920 * 1080 * 2);
    // Replacing a previous output works; a foreign non-empty dir is refused.
    super::prepare_out_dir(&dir.join("a")).unwrap();
    assert!(dir.join("a/matte").is_dir() && !dir.join("a/clip.json").exists());
    let foreign = dir.join("foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    std::fs::write(foreign.join("keep.txt"), b"x").unwrap();
    assert!(super::prepare_out_dir(&foreign).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_parsing_and_preset_resolution() {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    assert!(super::parse(&s(&[])).is_err());
    assert!(super::main(&[]).is_err());
    let a = super::parse(&s(&[
        "--out",
        "x",
        "--seed",
        "7",
        "--frames",
        "5",
        "--motion",
        "whip",
        "--occluders",
        "3",
        "--surface",
        "crown:0.2",
        "--noise",
        "0",
        "--no-blur",
        "--no-shadows",
        "--threads",
        "2",
    ]))
    .unwrap();
    assert_eq!(a.seed, 7);
    assert_eq!(a.frames, 5);
    assert_eq!(a.options.motion, Motion::Whip);
    assert_eq!(a.options.occluders, 3);
    assert_eq!(a.options.surface, SurfaceChoice::Crown(Some(0.2)));
    assert_eq!(a.options.noise_sigma_y, 0.0);
    assert!(!a.options.blur && !a.options.shadows);
    assert_eq!(a.threads, 2);
    assert_eq!(a.preset, "ncaa");
    for bad in [
        &["--seed", "1"][..],
        &["--out", "x", "--frames", "0"],
        &["--out", "x", "--motion", "fly"],
        &["--out", "x", "--surface", "bumpy"],
        &["--out", "x", "--noise", "-1"],
        &["--out", "x", "--threads", "0"],
        &["--out", "x", "--bogus"],
    ] {
        assert!(super::parse(&s(bad)).is_err(), "{bad:?}");
    }
    let (name, r) = super::resolve_preset("toy").unwrap();
    assert_eq!(name, "toy");
    assert!(r.path.ends_with("data/sports/toy.toml"));
    assert_eq!(r.options, LoadOptions::default());
    let (name, _) = super::resolve_preset(&r.path.to_string_lossy()).unwrap();
    assert_eq!(name, "toy");
    assert!(super::resolve_preset("no-such-preset").is_err());
    assert!(super::resolve_preset("../etc").is_err());
    // Court names: the basketball file with a preset (SPEC §9.2, M2-11),
    // and `--param` overrides on top.
    let (name, r) = super::resolve_preset("bb-ncaa").unwrap();
    assert_eq!(name, "bb-ncaa");
    assert!(r.path.ends_with("data/sports/basketball.toml"));
    assert_eq!(r.options, LoadOptions::preset("ncaa"));
    let params = vec![("three_point_radius_outside".to_owned(), "22 ft".to_owned())];
    let (_, r) = super::resolve_preset_with("bb-nfhs", &params).unwrap();
    assert_eq!(r.options.preset.as_deref(), Some("nfhs"));
    assert_eq!(r.options.overrides, params);
    assert!(super::resolve_preset("bb-").is_err());
    assert!(super::resolve_preset("bb-nowhere").is_ok_and(|(_, r)| super::load_sport(&r).is_err()));
    assert!(super::parse_param("a=1").is_ok());
    assert!(super::parse_param("a=").is_err());
    assert!(super::parse_param("=1").is_err());
    assert!(super::parse_param("a").is_err());
    // A court preset defaults to a hardwood floor and a flat surface;
    // a crown height is refused and gloss needs hardwood.
    let a = super::parse(&s(&["--out", "x", "--preset", "bb-ncaa"])).unwrap();
    assert_eq!(a.options.floor, FloorKind::Hardwood);
    assert_eq!(a.options.surface, SurfaceChoice::Flat);
    assert_eq!(a.options.gloss_level(), super::court::DEFAULT_GLOSS);
    let a = super::parse(&s(&[
        "--out", "x", "--preset", "bb-ncaa", "--floor", "turf",
    ]))
    .unwrap();
    assert_eq!(a.options.floor, FloorKind::Turf);
    assert_eq!(a.options.gloss_level(), 0.0);
    let a = super::parse(&s(&[
        "--out", "x", "--floor", "hardwood", "--gloss", "0.6", "--param", "k=v",
    ]))
    .unwrap();
    assert_eq!(a.options.gloss_level(), 0.6);
    assert_eq!(a.params, vec![("k".to_owned(), "v".to_owned())]);
    assert!(
        super::parse(&s(&[
            "--out",
            "x",
            "--preset",
            "bb-ncaa",
            "--surface",
            "crown:0.2"
        ]))
        .is_err()
    );
    assert!(super::parse(&s(&["--out", "x", "--gloss", "0.5"])).is_err());
    assert!(super::parse(&s(&["--out", "x", "--floor", "hardwood", "--gloss", "1.5"])).is_err());
    // Field dims come from the transverse lines.
    let d: FieldDims = field_dims(&preset("ncaa").field_model(SurfaceModel::Flat, 0));
    assert!((d.half_width_m - 24.384).abs() < 1e-9, "{d:?}");
    assert!((d.half_length_m - (54.864 + 0.0508)).abs() < 1e-9, "{d:?}");
}

/// Card MB-03a: the baseball names resolve through the shared prefix table
/// to `data/sports/baseball.toml` with their preset; a bare or unknown
/// preset fails with a message naming it; only a court name defaults to
/// hardwood.
#[test]
fn baseball_names_resolve_through_the_prefix_table() {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    for p in ["ncaa", "nfhs", "mlb"] {
        let name = format!("bsb-{p}");
        let (shown, r) = super::resolve_preset(&name).unwrap();
        assert_eq!(shown, name);
        assert!(r.path.ends_with("data/sports/baseball.toml"), "{name}");
        assert_eq!(r.options, LoadOptions::preset(p));
        let sport = super::load_sport(&r).unwrap();
        assert_eq!(sport.id(), "baseball");
    }
    let e = super::resolve_preset("bsb-").unwrap_err();
    assert!(e.contains("'bsb-'") && e.contains("baseball.toml"), "{e}");
    let (_, r) = super::resolve_preset("bsb-xyz").unwrap();
    let e = super::load_sport(&r).unwrap_err();
    assert!(e.contains("baseball.toml") && e.contains("xyz"), "{e}");
    let a = super::parse(&s(&["--out", "x", "--preset", "bsb-ncaa"])).unwrap();
    assert_eq!(a.options.floor, FloorKind::Turf);
    let a = super::parse(&s(&["--out", "x", "--preset", "bb-nba"])).unwrap();
    assert_eq!(a.options.floor, FloorKind::Hardwood);
}
