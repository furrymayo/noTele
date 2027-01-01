//! Card MB-03a's tests (`cargo test -p notele-tools synth::ballpark`): small
//! rasters and windows only, so the filter stays well under 90 s in debug.

use super::clip::{self, Event, LightChoice, Pattern, Recipe, Rig, TrackKind};
use super::head;
use super::light::{self, Timeline};
use super::park::{GROUND, Park};
use super::render::{self, Scene};
use super::suite;
use super::venue::{self, FT, IN};
use crate::synth::colour;
use crate::synth::motion::model::OpcamModel;
use crate::synth::motion::realise;
use crate::synth::motion::similarity::{Similarity, camera_motion, grid_points};
use crate::synth::motion::track::{Geometry, Phase, Track};
use crate::synth::raster::{Shading, Window};
use crate::synth::shot::frame_time_s;
use notele_core::camera::{CameraModel, Projection};
use notele_core::geometry::{FieldPoint, FieldRay, FieldVector, ImageSize};

fn model() -> OpcamModel {
    OpcamModel::default_model().unwrap()
}

fn park(id: &str) -> Park {
    Park::build(
        &clip::sport_path().unwrap(),
        "ncaa",
        venue::by_id(id).unwrap(),
    )
    .unwrap()
}

fn recipe(raster: ImageSize, track: TrackKind, light: LightChoice) -> Recipe {
    Recipe {
        preset: "ncaa".into(),
        venue: "stand-in".into(),
        camera: Rig::Cf,
        track,
        light,
        pattern: Pattern::Steady,
        event: Event::None,
        frozen: false,
        fresh_chalk: false,
        seed: 7,
        frames: Some(3),
        raster,
        model: model(),
        case: None,
    }
}

const SMALL: ImageSize = ImageSize {
    width: 480,
    height: 270,
};

/// The CF head is MB-06a's track moved by a rigid transform: every draw,
/// adjustment and realised value is identical, and the truth similarities
/// against frame 0 and the nominal framings agree to 1e-9; `build` is
/// `build_at` with the model's own geometry, bit for bit (so `synth motion`
/// is unchanged).
#[test]
fn the_cf_track_is_mb06a_under_a_rigid_transform() {
    let m = model();
    let raster = SMALL;
    let g0 = Geometry::from_model(&m);
    let t0 = Track::build(&m, 11, raster).unwrap();
    assert_eq!(t0, Track::build_at(&m, 11, raster, g0).unwrap());
    let (yaw, dx, dy) = (2.3_f64, 37.0, -81.5);
    let mv = |p: [f64; 3]| {
        [
            yaw.cos() * p[0] - yaw.sin() * p[1] + dx,
            yaw.sin() * p[0] + yaw.cos() * p[1] + dy,
            p[2],
        ]
    };
    let g1 = Geometry::from_points(mv(g0.head), mv(g0.plate));
    let t1 = Track::build_at(&m, 11, raster, g1).unwrap();
    assert_eq!(t0.segs, t1.segs);
    assert_eq!(t0.returns, t1.returns);
    assert_eq!(t0.shake, t1.shake);
    assert_eq!(t0.shimmer, t1.shimmer);
    assert_eq!(t0.adjustments, t1.adjustments);
    let r0: Vec<_> = realise::realised(&m, &t0)
        .iter()
        .map(realise::Realised::to_json)
        .collect();
    let r1: Vec<_> = realise::realised(&m, &t1)
        .iter()
        .map(realise::Realised::to_json)
        .collect();
    assert_eq!(r0, r1);
    let frames = t0.frames();
    let s0 = head::cf_spec(&m, 11, raster, t0.clone(), frames).unwrap();
    let s1 = head::cf_spec(&m, 11, raster, t1.clone(), frames).unwrap();
    let pts = grid_points(9, 5);
    let close = |a: Option<Similarity>, b: Option<Similarity>| {
        let (a, b) = (a.unwrap(), b.unwrap());
        for (x, y) in [
            (a.tx, b.tx),
            (a.ty, b.ty),
            (a.scale(), b.scale()),
            (a.roll(), b.roll()),
        ] {
            assert!((x - y).abs() < 1e-9, "{x} {y}");
        }
    };
    let refs = |t: &Track, s: &crate::synth::shot::ShotSpec| -> Vec<CameraModel> {
        t.nominal
            .iter()
            .filter_map(|f| t.camera_at_framing(f, &s.mount, &s.optics))
            .collect()
    };
    let (c0, c1) = (s0.camera_at(0.0).unwrap(), s1.camera_at(0.0).unwrap());
    let (f0, f1) = (refs(&t0, &s0), refs(&t1, &s1));
    for n in [0, 37, 140, 333, frames - 1] {
        let (a, b) = (
            crate::synth::motion::clip::subframe_cameras(&s0, n),
            crate::synth::motion::clip::subframe_cameras(&s1, n),
        );
        close(camera_motion(&c0, &a, &pts), camera_motion(&c1, &b, &pts));
        for k in 0..2 {
            close(
                camera_motion(&f0[k], &a, &pts),
                camera_motion(&f1[k], &b, &pts),
            );
        }
    }
}

/// The mound's three sport faces are the sport file's planes (the back
/// slope overridden by the venue with the same id); rays meet the table,
/// the ground and the pad from the right side, and the pad's back is an
/// occluder only.
#[test]
fn the_mound_and_the_pad_are_where_the_files_say() {
    let p = park("stand-in");
    let sport_planes = &p.field.planes;
    let face = |id: &str| p.faces.iter().position(|f| f.id() == id).unwrap();
    for id in ["mound_table", "mound_front"] {
        let s = sport_planes.iter().find(|q| q.id.as_str() == id).unwrap();
        assert_eq!(&p.faces[face(id)].plane, s, "{id}");
    }
    let back = &p.faces[face("mound_back")].plane;
    assert!((back.tilt_rad.to_degrees() - p.venue.back_slope_deg).abs() < 1e-12);
    let top = back.point(notele_core::geometry::SurfacePoint::new(0.0, back.v_max_m));
    assert!(
        (top.z - 10.0 * IN).abs() < 1e-12,
        "the back slope meets the table: {top:?}"
    );
    let head = head::cf_head(&p);
    let eye = FieldPoint::new(head[0], head[1], head[2]);
    for id in ["mound_table", "mound_front", "mound_back", "backstop_pad"] {
        assert!(
            p.faces[face(id)].plane.faces(eye) || id == "mound_front",
            "{id} faces the CF head"
        );
    }
    let down = |x: f64, y: f64| FieldRay {
        origin: FieldPoint::new(x, y, 30.0),
        direction: FieldVector::new(0.0, 0.0, -1.0),
    };
    let h = p.hit(&down(p.regions.mound_centre_x + 0.5, 0.0)).unwrap();
    assert_eq!(usize::from(h.surface) - 1, face("mound_table"));
    assert!((h.point.z - 10.0 * IN).abs() < 1e-9);
    assert_eq!(p.hit(&down(20.0, 10.0)).unwrap().surface, GROUND);
    let d = p.venue.pad_distance_ft * FT;
    let toward = FieldRay {
        origin: FieldPoint::new(10.0, 0.0, 1.0),
        direction: FieldVector::new(-1.0, 0.0, 0.0),
    };
    let h = p.hit(&toward).unwrap();
    assert_eq!(usize::from(h.surface) - 1, face("backstop_pad"));
    assert!((h.point.x + d).abs() < 1e-9 && !h.back);
    let from_behind = FieldRay {
        origin: FieldPoint::new(-d - 0.5, 0.0, 1.0),
        direction: FieldVector::new(1.0, 0.0, 0.0),
    };
    assert!(p.hit(&from_behind).unwrap().back);
}

/// Accept 1 on a window of a 1080p frame: the clean pass's ground and plane
/// stripe centres re-project within 0.05 px; and a frame showing the pad
/// whose plane stripes are too thin to measure is counted, never passed.
#[test]
fn the_clean_pass_reprojects_ground_and_plane_markings() {
    let r = recipe(ImageSize::HD_1080, TrackKind::Held, LightChoice::Game);
    let b = clip::build(&r).unwrap();
    let scene = Scene::new(&b.park, &b.spec, &b.light);
    let cam = b.spec.camera_at(0.0).unwrap();
    // A window over the pad's seams, its bottom line and the box chalk.
    let pad_seam = cam
        .project(FieldPoint::new(
            -b.park.venue.pad_distance_ft * FT,
            0.0,
            0.3,
        ))
        .unwrap();
    let x0 = (pad_seam.u as u32).saturating_sub(300).min(1920 - 600);
    let y0 = (pad_seam.v as u32).saturating_sub(60).min(1080 - 520);
    let w = Window {
        x0,
        y0,
        width: 600,
        height: 520,
    };
    let clean = render::render_frame(&scene, 0, Shading::Clean, w, 0).unwrap();
    let planar = colour::to_planar(&clean.rgb, w.width, w.height, None);
    let m = super::measure::measure_frame(&b.park, &cam, &clean, &planar.y);
    assert!(m.ground.error_px.count >= 10, "{:?}", m.ground);
    assert!(m.plane.error_px.count > 20, "{:?}", m.plane);
    assert!(
        m.ground.error_px.max <= 0.05 && m.plane.error_px.max <= 0.05,
        "{} {}",
        m.ground.error_px.max,
        m.plane.error_px.max
    );
    assert!(m.passes());
    // At 384 x 216 the 1.5 in seams are thinner than a pixel.
    let small = clip::build(&recipe(
        ImageSize {
            width: 384,
            height: 216,
        },
        TrackKind::Held,
        LightChoice::Game,
    ))
    .unwrap();
    let scene = Scene::new(&small.park, &small.spec, &small.light);
    let w = Window::full(small.spec.raster);
    let clean = render::render_frame(&scene, 0, Shading::Clean, w, 0).unwrap();
    let planar = colour::to_planar(&clean.rgb, w.width, w.height, None);
    let m = super::measure::measure_frame(
        &small.park,
        &small.spec.camera_at(0.0).unwrap(),
        &clean,
        &planar.y,
    );
    assert_eq!(m.pad_frames, 1);
    if m.plane.error_px.count == 0 {
        assert_eq!(
            m.pad_frames_without_plane_sample + m.pad_frames_plane_off_raster,
            1
        );
        assert!(!m.passes());
    }
}

/// D11/D-022: the thread count changes no byte (full pass with motion
/// blur, shimmer and light, on a small raster).
#[test]
fn the_thread_count_changes_no_byte() {
    let b = clip::build(&recipe(
        ImageSize {
            width: 320,
            height: 180,
        },
        TrackKind::Model,
        LightChoice::Game,
    ))
    .unwrap();
    let scene = Scene::new(&b.park, &b.spec, &b.light);
    let w = Window::full(b.spec.raster);
    let a = render::render_frame(&scene, 2, Shading::Full, w, 1).unwrap();
    let c = render::render_frame(&scene, 2, Shading::Full, w, 4).unwrap();
    let bits = |f: &render::FrameOut| {
        f.rgb
            .iter()
            .flat_map(|p| p.map(f64::to_bits))
            .collect::<Vec<_>>()
    };
    assert_eq!(bits(&a), bits(&c));
    assert_eq!(a.surf, c.surf);
    let pa = colour::to_planar(
        &a.rgb,
        w.width,
        w.height,
        Some((b.spec.seed, 2, &b.spec.noise)),
    );
    let pc = colour::to_planar(
        &c.rgb,
        w.width,
        w.height,
        Some((b.spec.seed, 2, &b.spec.noise)),
    );
    assert_eq!(pa.fnv1a64(), pc.fnv1a64());
}

/// The soft shadow of a box caster: 0 well inside, 1 well outside, a
/// monotone penumbra about the edge as wide as the sun's disc allows.
#[test]
fn a_box_caster_casts_a_soft_hard_shadow() {
    let c = super::park::Caster {
        name: "box".into(),
        centre: [0.0, 0.0, 10.0],
        half: [1.0, 50.0, 1.0],
        yaw_rad: 0.0,
    };
    let s = [0.0, 0.0, 1.0];
    assert_eq!(light::caster_visibility(&c, [0.0, 0.0, 0.0], s), 0.0);
    assert_eq!(light::caster_visibility(&c, [3.0, 0.0, 0.0], s), 1.0);
    // Across the edge at x = 1: the penumbra's half width is about 0.0046 * 9 m.
    let mut prev = 0.0;
    for k in 0..=40 {
        let x = 0.9 + 0.005 * f64::from(k);
        let v = light::caster_visibility(&c, [x, 0.0, 0.0], s);
        assert!(v >= prev - 1e-12, "not monotone at {x}: {v} < {prev}");
        prev = v;
    }
    assert!(light::caster_visibility(&c, [0.95, 0.0, 0.0], s) < 0.05);
    assert!(light::caster_visibility(&c, [1.05, 0.0, 0.0], s) > 0.95);
    let half = light::caster_visibility(&c, [1.0, 0.0, 0.0], s);
    assert!((half - 0.5).abs() < 0.2, "{half}");
}

fn luma_img(planar: &colour::Planar) -> crate::eval::camera_motion::register::Img {
    crate::eval::camera_motion::register::Img::new(
        planar.width as usize,
        planar.height as usize,
        planar.y.iter().map(|&c| f32::from(c)).collect(),
    )
}

/// The eval's drift share of `late` against `reference`: matched patches
/// below NCC 0.5 or unmatched, over those attempted.
fn eval_share(reference: &colour::Planar, late: &colour::Planar) -> f64 {
    use crate::eval::camera_motion::register::{Pyramid, Reference, SearchPlan, register};
    let r = Reference::new(0, Pyramid::new(luma_img(reference), 3));
    let f = Pyramid::new(luma_img(late), 3);
    match register(
        &r,
        &f,
        &Similarity::IDENTITY,
        SearchPlan::for_uncertainty(2.0, 3),
        1,
    ) {
        Ok(reg) if reg.attempted > 0 => {
            1.0 - reg
                .matches
                .iter()
                .filter(|m| m.ncc >= 0.5)
                .count()
                .min(reg.attempted) as f64
                / reg.attempted as f64
        }
        _ => 1.0,
    }
}

/// A shadow edge moved across the frame raises both the generated drift
/// and the eval's NCC drift share; the same frame with the light frozen
/// (other noise) raises neither.
#[test]
fn a_moved_shadow_edge_raises_both_drift_measures() {
    let mut r = recipe(SMALL, TrackKind::Held, LightChoice::Pregame);
    r.frames = Some(1);
    let render = |r: &Recipe, seed_noise: u64| {
        let b = clip::build(r).unwrap();
        let scene = Scene::new(&b.park, &b.spec, &b.light);
        let w = Window::full(b.spec.raster);
        let full = render::render_frame(&scene, 0, Shading::Full, w, 0).unwrap();
        let planar = colour::to_planar(
            &full.rgb,
            w.width,
            w.height,
            Some((seed_noise, 0, &b.spec.noise)),
        );
        let cam = b.spec.camera_at(0.0).unwrap();
        let (share, _) = clip::shadow_changed_share(&b, &cam, &b.light.state(0.0));
        (planar, share)
    };
    let (p_ref, g_ref) = render(&r, 1);
    let (p_same, g_same) = render(&r, 2);
    let mut late = r.clone();
    late.light = LightChoice::Game;
    late.model
        .set_value("lighting.time_since_references_h", 3.5)
        .unwrap();
    let (p_late, g_late) = render(&late, 3);
    assert_eq!(g_ref, 0.0);
    assert_eq!(g_same, 0.0);
    assert!(g_late > 0.1, "generated drift at 3.5 h: {g_late}");
    let (e_same, e_late) = (eval_share(&p_ref, &p_same), eval_share(&p_ref, &p_late));
    // Noise alone loses a few weak patches at this raster.
    eprintln!(
        "eval share: frozen light {e_same:.4}, 3.5 h {e_late:.4}; generated 3.5 h {g_late:.4}"
    );
    assert!(e_same <= 0.15, "frozen light, eval share {e_same}");
    assert!(e_late > e_same + 0.05, "eval share {e_late} vs {e_same}");
}

/// The follow check judges: PASS when the eval follows, FAIL when it falls
/// against the generated drift, and "no drift" (never PASS) when the
/// generated drift is zero (the frozen-light control).
#[test]
fn the_follow_check_has_three_verdicts() {
    let p = |axis: &str, level: u32, e: f64, g: f64| suite::FollowSample {
        axis: axis.into(),
        level: Some(level),
        bin_h: None,
        eval_share: Some(e),
        generated: g,
        frames: 10,
    };
    let t = "lighting.time_since_references_h";
    let good: Vec<_> = (0..5)
        .map(|k| p(t, k, 0.01 + 0.05 * f64::from(k), 0.08 * f64::from(k)))
        .collect();
    assert_eq!(suite::follow_check(&good, false)["verdict"], "PASS");
    let mut bad = good.clone();
    bad[3].eval_share = Some(0.02);
    assert_eq!(suite::follow_check(&bad, false)["verdict"], "FAIL");
    let frozen: Vec<_> = (0..5).map(|k| p(t, k, 0.01, 0.0)).collect();
    let v = suite::follow_check(&frozen, true);
    assert_eq!(v["verdict"], "no drift");
    assert_eq!(v["eval_within_floor"], true);
    assert!(
        (suite::spearman(&[1.0, 2.0, 3.0, 4.0], &[10.0, 20.0, 30.0, 45.0]).unwrap() - 1.0).abs()
            < 1e-12
    );
    assert!((suite::spearman(&[1.0, 2.0, 3.0], &[3.0, 2.0, 1.0]).unwrap() + 1.0).abs() < 1e-12);
}

/// Game time jumps only in the middle of a reframe (the camera moving),
/// runs at the clip's rate inside a hold, and a frozen timeline stays at
/// the references' light.
#[test]
fn game_time_jumps_only_while_the_camera_moves() {
    let mut r = recipe(SMALL, TrackKind::Model, LightChoice::Game);
    r.model
        .apply_override("timeline.batters", "L,R,L,R")
        .unwrap();
    r.model
        .apply_override("timeline.pitches_per_batter", "1")
        .unwrap();
    r.pattern = Pattern::Visits {
        pregame: 2,
        game_h: vec![2.0],
    };
    r.frames = None;
    let b = clip::build(&r).unwrap();
    let track = b.spec.opcam.as_deref().unwrap();
    assert_eq!(b.light.segments.len(), 3);
    for s in b.light.segments.iter().skip(1) {
        let seg = &track.segs[track.seg_at(s.0)];
        assert_eq!(seg.phase, Phase::Reframe);
        assert!(s.0 > seg.t0 && s.0 < seg.t1);
    }
    for seg in track.segs.iter().filter(|s| s.phase == Phase::Delivery) {
        let (a, c) = (b.light.game_s(seg.t0 + 0.01), b.light.game_s(seg.t1 - 0.01));
        assert!(
            (c - a - (seg.t1 - seg.t0 - 0.02)).abs() < 1e-9,
            "a hold's game time runs at the clip's rate"
        );
    }
    assert!(b.light.pregame(0.5) && !b.light.pregame(track.duration_s - 0.1));
    let mut frozen: Timeline = b.light.clone();
    frozen.frozen = true;
    assert_eq!(frozen.game_s(track.duration_s), 0.0);
    assert_eq!(frozen.state(track.duration_s), frozen.reference_state());
}

/// The zone (graphic 1 on `plate_front`) is in the truth at its true
/// corners from the sport's expressions, failing closed; the gating limit
/// is the data value.
#[test]
fn the_zone_truth_fails_closed_at_its_true_corners() {
    let b = clip::build(&recipe(SMALL, TrackKind::Held, LightChoice::Game)).unwrap();
    let cam = b.spec.camera_at(0.0).unwrap();
    let z = clip::zone_truth(&b.park, &cam, 72.0);
    let g = &z[0];
    assert_eq!(g["graphic"], 1);
    assert_eq!(g["surface"], "plate_front");
    assert_eq!(g["expected_gain"], 0);
    assert_eq!(g["reason"], clip::FAIL_CLOSED);
    let vs: Vec<f64> = g["corners"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["plane_uv_m"][1].as_f64().unwrap())
        .collect();
    let (lo, hi) = (0.27 * 72.0 * IN, 0.535 * 72.0 * IN);
    assert!(
        vs.iter()
            .all(|v| (v - lo).abs() < 1e-9 || (v - hi).abs() < 1e-9),
        "{vs:?}"
    );
    assert!(
        g["corners"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["image_px"].is_array())
    );
    let limit = super::zone_limit_in(&b.park.sport).unwrap();
    assert!((g["wrong_limit_m"].as_f64().unwrap() / IN - limit).abs() < 1e-9);
}

/// A rendered clip's `clip.json` rebuilds the same shot for `eval
/// camera-motion` (its pose check passes) and carries the compressed game
/// time; the recipe round-trips.
#[test]
fn a_ballpark_clip_rebuilds_for_the_eval() {
    let r = recipe(
        ImageSize {
            width: 192,
            height: 108,
        },
        TrackKind::Model,
        LightChoice::Game,
    );
    assert_eq!(Recipe::from_json(&r.to_json()).unwrap(), r);
    let b = clip::build(&r).unwrap();
    let dir = std::env::temp_dir().join(format!("notele-bsb-rebuild-{}", std::process::id()));
    let (res, _) = clip::render_clip(
        &b,
        &dir,
        1,
        false,
        &serde_json::json!({}),
        false,
        &mut std::io::sink(),
    )
    .unwrap();
    assert_eq!(res.frames, 3);
    assert!(res.reprojection.ground.error_px.max <= 0.05);
    let t = crate::eval::camera_motion::truth::ClipTruth::load(&dir).unwrap();
    assert_eq!(t.frames.len(), 3);
    assert!(t.frames.iter().all(|f| f.since_refs_s.is_some()));
    let text = std::fs::read_to_string(dir.join("clip.json")).unwrap();
    assert!(
        text.contains("\"label\": \"synthetic\"")
            && text.contains("none (no occluders until MB-03b)")
    );
    let line: serde_json::Value = serde_json::from_str(
        std::fs::read_to_string(dir.join("truth.jsonl"))
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(line["references"].as_array().unwrap().len(), 4);
    assert!(line["references"][0]["homography_1080"].is_array());
    let _ = std::fs::remove_dir_all(&dir);
}

/// The command line: defaults, the usage errors (exit 2), and MB-03b's
/// parts refused.
#[test]
fn the_command_line_and_its_refusals() {
    let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
    let a = super::parse(&s(&["--preset", "bsb-ncaa", "--out", "x"])).unwrap();
    assert_eq!(
        (a.venue.as_str(), a.camera, a.light, a.held, a.frames),
        ("stand-in", Rig::Cf, LightChoice::Game, false, None)
    );
    let a = super::parse(&s(&[
        "--preset",
        "bsb-mlb",
        "--camera",
        "high-home",
        "--out",
        "x",
    ]))
    .unwrap();
    assert_eq!((a.preset.as_str(), a.camera), ("mlb", Rig::HighHome));
    assert!(
        super::parse(&s(&[
            "--preset",
            "bsb-nfhs",
            "--camera",
            "high-home",
            "--motion",
            "cf-operated",
            "--out",
            "x"
        ]))
        .is_err()
    );
    assert!(
        super::parse(&s(&[
            "--preset", "bsb-ncaa", "--venue", "v09", "--out", "x"
        ]))
        .is_err()
    );
    assert!(super::parse(&s(&["--preset", "bb-ncaa", "--out", "x"])).is_err());
    let e = crate::synth::main(&s(&[
        "--preset",
        "ncaa",
        "--motion",
        "cf-operated",
        "--out",
        "x",
    ]))
    .unwrap_err();
    assert!(e.contains("baseball preset"), "{e}");
    let e = suite::parse(&s(&["--part", "occl", "--out", "x"])).unwrap_err();
    assert!(e.contains("MB-03b"), "{e}");
}

/// `SYN-BSB-GATEOFF`: every case builds with per-frame gate truth, and the
/// kept media of the venues and GATEOFF fits the 32 GB budget at 1080p.
#[test]
fn gateoff_cases_and_the_kept_budget() {
    let o = suite::parse(&["--part", "venues,gateoff", "--out", "x"].map(String::from)).unwrap();
    let clips = suite::plans(&o).unwrap();
    assert_eq!(
        clips.iter().filter(|c| c.part == "gateoff").count(),
        suite::CASES.len()
    );
    assert_eq!(clips.iter().filter(|c| c.part == "venues").count(), 27);
    let mut kept = 0u64;
    for c in &clips {
        let b = clip::build(&c.recipe).unwrap();
        let frames = u64::from(b.spec.frames);
        kept += frames
            * (crate::synth::colour::v210_row_bytes(1920) as u64 * 1080
                + suite::TRUTH_BYTES_PER_FRAME);
        if c.part == "gateoff" {
            let g = b.gate.as_ref().unwrap();
            assert!(!g.spans.is_empty(), "{}", c.path);
            let t_end = frame_time_s(b.spec.frames - 1);
            assert!(
                g.spans.iter().any(|s| s.0 < t_end),
                "{}: the off span starts inside the clip",
                c.path
            );
            assert_eq!(g.at(-1.0).0, "on");
        }
    }
    assert!(kept <= suite::KEPT_BUDGET_BYTES, "{kept}");
}

/// The day venues' shadows move through their reference framing over the
/// game (the generated drift at 3.5 h is above zero), and a night venue
/// has none.
#[test]
fn day_shadows_sweep_the_reference_framings() {
    for v in venue::VENUES.iter() {
        let mut r = recipe(
            ImageSize {
                width: 320,
                height: 180,
            },
            TrackKind::Held,
            LightChoice::Game,
        );
        r.venue = v.id.into();
        r.model
            .set_value("lighting.time_since_references_h", 3.5)
            .unwrap();
        let b = clip::build(&r).unwrap();
        let cam = b.ref_cams[0].clone();
        let (share, n) = clip::shadow_changed_share(&b, &cam, &b.light.state(0.0));
        assert!(n > 100, "{}", v.id);
        match v.light {
            venue::LightKind::Night => assert_eq!(share, 0.0, "{}", v.id),
            venue::LightKind::Day => assert!(share > 0.0, "{}: no shadow moved in 3.5 h", v.id),
            venue::LightKind::DayToDusk => {}
        }
    }
}

/// Every GATEOFF case, every lighting-axis clip, joint-worst and `game/`
/// build and render their first, middle and last frames (full and clean
/// pass, the frame's light and drift) at a tiny raster, so the full suite
/// meets no runtime refusal.
#[test]
fn every_suite_clip_kind_renders_at_a_tiny_raster() {
    let mut args: Vec<String> = ["--part", "opcam,gateoff", "--out", "x", "--levels", "0,4"]
        .map(String::from)
        .to_vec();
    args.extend([
        "--axis".into(),
        format!("{},joint-worst,game", suite::LIGHT_AXES.join(",")),
    ]);
    let o = suite::parse(&args).unwrap();
    let clips = suite::plans(&o).unwrap();
    assert_eq!(clips.len(), suite::CASES.len() + 4 * 2 + 2);
    for c in &clips {
        let mut r = c.recipe.clone();
        r.raster = ImageSize {
            width: 192,
            height: 108,
        };
        let b = clip::build(&r).unwrap();
        let scene = Scene::new(&b.park, &b.spec, &b.light);
        let w = Window::full(b.spec.raster);
        let n = b.spec.frames;
        for f in [0, n / 2, n - 1] {
            render::render_frame(&scene, f, Shading::Full, w, 0)
                .unwrap_or_else(|e| panic!("{}: frame {f}: {e}", c.path));
            render::render_frame(&scene, f, Shading::Clean, w, 0).unwrap();
            let t = frame_time_s(f);
            let cam = b.spec.camera_at(t).unwrap();
            let (share, _) = clip::shadow_changed_share(&b, &cam, &b.light.state(t));
            assert!((0.0..=1.0).contains(&share), "{}", c.path);
        }
    }
}
