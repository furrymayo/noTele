//! GPU tests of the render pipeline on the fixed-pose path (card M4-04).
//! `#[ignore]`d like every GPU test of the crate; run with
//! `cargo test -p notele-render --features process -- --include-ignored`
//! (lavapipe in CI, the host GPU on a developer machine).
//!
//! The fixture is synthetic: an overhead camera over a textured floor with
//! two painted lines (one per image direction, so the verifier can measure
//! both, D-054), full matte, a calibration claim map with small e95 over
//! the floor in view.

use std::time::{Duration, Instant};

use notele_core::camera::CameraModel;
use notele_core::conformance::SplitMix64;
use notele_core::field::SurfaceModel;
use notele_core::gate::fixed::FloorE95Map;
use notele_core::gate::{GateState, GateThresholds};
use notele_core::geometry::{ImagePoint, ImageSize, SurfacePoint};
use notele_core::scene::{AreaImage, Graphic, ImageId, SceneImage, SceneSnapshot, Shape};
use notele_core::time::FrameId;
use notele_ipc::scene::ImageLoad;
use notele_matte::frame::{FrameView, PlanarFrame};

use super::fixed::FixedShot;
use super::images::ImageLoader;
use super::pipeline::{MatteSource, Pipeline};
use crate::stillness::{StillnessCheck, choose_patches};
use crate::testimage::TestImage;
use crate::tests::{BLUE, YELLOW, gpu, graphic, overhead};

/// `run()` over real rings (shares this module's fixture).
#[path = "run_tests.rs"]
mod run_tests;

const W: u32 = 192;
const H: u32 = 144; // whole 96x72 layer tiles
/// 10 px per metre (overhead at 100 m).
const FOCAL_PX: f64 = 1000.0;

fn camera() -> CameraModel {
    let mut c = overhead(FOCAL_PX);
    c.raster = ImageSize {
        width: W,
        height: H,
    };
    c.principal_point = ImagePoint::new(f64::from(W) / 2.0, f64::from(H) / 2.0);
    c.max_valid_radius = f64::from(W);
    c
}

/// Textured floor, a vertical line at x 150..154 and a horizontal one at
/// y 100..104 (away from the graphics at the centre).
fn picture() -> Vec<u16> {
    let mut rng = SplitMix64::new(17);
    let mut out = Vec::with_capacity((W * H) as usize);
    for y in 0..H {
        for x in 0..W {
            let noise = rng.range(300.0, 700.0).round() as u16;
            let line = (150..154).contains(&x) || (100..104).contains(&y);
            out.push(if line { 950 } else { noise });
        }
    }
    out
}

fn verifier() -> Vec<(String, Vec<crate::verifier::SampleTriple>)> {
    let vertical = (0..30)
        .map(|i| 4.5 + 3.0 * f64::from(i))
        .filter(|v| !(92.0..112.0).contains(v))
        .map(|v| ((152.0, v), (147.0, v), (157.0, v)))
        .collect();
    let horizontal = (0..44)
        .map(|i| 4.5 + 3.0 * f64::from(i))
        .filter(|u| !(142.0..162.0).contains(u))
        .map(|u| ((u, 102.0), (u, 97.0), (u, 107.0)))
        .collect();
    vec![("v".to_owned(), vertical), ("h".to_owned(), horizontal)]
}

fn map(e95_m: f64) -> FloorE95Map {
    let (nx, ny) = (81u32, 81u32);
    FloorE95Map {
        x0_m: -20.0,
        y0_m: -20.0,
        step_m: 0.5,
        nx,
        ny,
        e95_m: vec![e95_m; (nx * ny) as usize],
    }
}

/// The court limit (3 in, D-036) every test pose gates at unless it says
/// otherwise.
const COURT_LIMIT_M: f64 = 0.0762;

fn pose(floor: Option<FloorE95Map>) -> FixedShot {
    pose_with(floor, GateThresholds::for_limit(COURT_LIMIT_M))
}

fn pose_with(floor: Option<FloorE95Map>, limit: GateThresholds) -> FixedShot {
    let p = picture();
    let picks = choose_patches(
        &p,
        W,
        H,
        &|u, v| !(140.0..164.0).contains(&u) && !(90.0..114.0).contains(&v),
        64,
        16,
    );
    assert!(picks.len() >= 8, "{} patches", picks.len());
    FixedShot {
        shot: "synthetic".into(),
        camera: camera(),
        surface: SurfaceModel::Flat,
        stillness: StillnessCheck::new(picks),
        verifier_groups: verifier(),
        contrast_codes: 20.0,
        floor_e95: floor,
        revision: 9,
        limit,
    }
}

fn square(c: [f64; 2], h: f64) -> Vec<SurfacePoint> {
    vec![
        SurfacePoint::new(c[0] - h, c[1] - h),
        SurfacePoint::new(c[0] + h, c[1] - h),
        SurfacePoint::new(c[0] + h, c[1] + h),
        SurfacePoint::new(c[0] - h, c[1] + h),
    ]
}

fn colour_area() -> Graphic {
    graphic(
        1,
        Shape::Area {
            vertices: square([-2.0, 0.0], 0.8),
            image: None,
        },
        1.0,
        YELLOW,
    )
}

fn image_area(id: ImageId) -> Graphic {
    graphic(
        2,
        Shape::Area {
            vertices: square([2.0, 0.0], 0.8),
            image: Some(AreaImage {
                image: id,
                x_min_m: 1.2,
                x_max_m: 2.8,
                y_min_m: -0.8,
                y_max_m: 0.8,
            }),
        },
        1.0,
        BLUE,
    )
}

fn scene(revision: u64, graphics: Vec<Graphic>, images: Vec<SceneImage>) -> SceneSnapshot {
    SceneSnapshot {
        revision,
        graphics,
        images,
    }
}

fn test_image(tag: &str) -> (tempdir::Dir, SceneImage) {
    let dir = tempdir::Dir::new(tag);
    let img = TestImage::generate(41, 64, 64);
    let png = img.png();
    let path = dir.0.join("t.png");
    std::fs::write(&path, &png).unwrap();
    (
        dir,
        SceneImage {
            id: ImageId(7),
            path,
            sha256: notele_core::hash::sha256(&png),
            width: 64,
            height: 64,
        },
    )
}

/// A scratch directory removed on drop (no extra crate).
mod tempdir {
    pub struct Dir(pub std::path::PathBuf);
    impl Dir {
        pub fn new(tag: &str) -> Dir {
            let p = std::env::temp_dir().join(format!(
                "notele-render-{tag}-{}-{:?}",
                std::process::id(),
                std::thread::current().id()
            ));
            std::fs::create_dir_all(&p).unwrap();
            Dir(p)
        }
    }
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
}

struct Frames {
    y: Vec<u16>,
    cb: Vec<u16>,
    cr: Vec<u16>,
    matte: Vec<u16>,
}

impl Frames {
    fn new() -> Frames {
        let n = (W / 2 * H) as usize;
        Frames {
            y: picture(),
            cb: vec![512; n],
            cr: vec![512; n],
            matte: vec![65535; (W * H) as usize],
        }
    }

    fn view(&self) -> FrameView<'_> {
        FrameView::Planar16(PlanarFrame {
            width: W,
            height: H,
            y: &self.y,
            cb: &self.cb,
            cr: &self.cr,
        })
    }
}

fn pipeline(floor: Option<FloorE95Map>, loader: ImageLoader) -> Pipeline {
    Pipeline::new(gpu(), pose(floor), MatteSource::Supplied, loader).unwrap()
}

#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_a_still_calibrated_view_draws_after_the_gate_and_not_before() {
    let f = Frames::new();
    let mut p = pipeline(Some(map(0.005)), ImageLoader::new(None).unwrap());
    p.apply_scene(scene(1, vec![colour_area()], Vec::new()));
    let mut first_drawn = None;
    for n in 0..60u64 {
        let r = p
            .render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
        if r.drawn == 0 {
            assert_eq!(r.layer.active_tiles(), 0, "frame {n}: undrawn but tiles");
        } else if first_drawn.is_none() {
            first_drawn = Some(n);
        }
        // Drawn exactly when the gate gives the graphic a non-zero alpha.
        let step = p.last_step(colour_area().id).expect("gate stepped");
        assert_eq!(
            r.drawn == 1,
            step.output.alpha > 0.0,
            "frame {n}: {:?}",
            step.output
        );
        if n >= 40 {
            assert_eq!(r.drawn, 1, "frame {n}");
            assert!(r.layer.active_tiles() > 0, "frame {n}");
        }
    }
    // The gate's pre-roll (stillness and verifier windows) comes first.
    let first = first_drawn.expect("never drawn");
    assert!(
        first >= 10,
        "drawn at frame {first}, before the gate's windows"
    );
    let gates = p.gates();
    assert!(
        matches!(gates[0].state, GateState::On),
        "{:?}",
        gates[0].state
    );
    assert_eq!(gates[0].image, ImageLoad::NoImage);
    let c = gates[0].confidence.expect("confidence reported");
    assert!((c.e95_m - p.graphic_e95(&colour_area())).abs() < 1e-12);
}

/// Render status counter 9 (D-068 j): a frame counts as fully shown only
/// once the gate is on and the take fade has finished; never while fading
/// in or out, never with nothing taken.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_full_gain_only_after_the_gate_and_the_take_fade() {
    let f = Frames::new();
    let mut p = pipeline(Some(map(0.005)), ImageLoader::new(None).unwrap());
    let fading = Graphic {
        take_fade_frames: 6,
        ..colour_area()
    };
    p.apply_scene(scene(1, vec![fading.clone()], Vec::new()));
    let mut first_full = None;
    for n in 0..80u64 {
        let r = p
            .render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
        let alpha = p.last_step(fading.id).expect("gate stepped").output.alpha;
        if r.full {
            assert_eq!(alpha, 1.0, "frame {n}: full with gate alpha {alpha}");
            assert_eq!(r.drawn, 1, "frame {n}");
            first_full.get_or_insert(n);
        } else if let Some(k) = first_full {
            panic!("frame {n}: no longer full after frame {k} with nothing changed");
        }
    }
    let k = first_full.expect("never fully shown");
    // The fade runs alongside the gate's pre-roll; full needs both done.
    assert!(k >= 10, "full at frame {k}, before the gate's windows");
    // Taken out: fading out is not full, and nothing taken is never full.
    p.apply_scene(scene(
        2,
        vec![Graphic {
            taken: false,
            ..fading.clone()
        }],
        Vec::new(),
    ));
    for n in 80..100u64 {
        let r = p
            .render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
        assert!(!r.full, "frame {n}: drawn {}", r.drawn);
    }
}

/// D-054: where the calibration cannot establish confidence (no floor e95
/// map, or e95 over the limit) the gate never comes on and nothing is drawn,
/// however still and verified the picture is.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_no_established_confidence_never_draws() {
    let f = Frames::new();
    for floor in [None, Some(map(0.5))] {
        let mut p = pipeline(floor.clone(), ImageLoader::new(None).unwrap());
        p.apply_scene(scene(1, vec![colour_area()], Vec::new()));
        for n in 0..80u64 {
            let r = p
                .render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
                .unwrap();
            assert_eq!(
                r.drawn,
                0,
                "frame {n} drawn with floor {:?}",
                floor.is_some()
            );
            assert_eq!(r.layer.active_tiles(), 0);
        }
        assert!(!matches!(p.gates()[0].state, GateState::On));
    }
}

#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_a_frame_without_a_matte_draws_nothing_and_restarts_the_gate() {
    let f = Frames::new();
    let mut p = pipeline(Some(map(0.005)), ImageLoader::new(None).unwrap());
    p.apply_scene(scene(1, vec![colour_area()], Vec::new()));
    for n in 0..50u64 {
        p.render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
    }
    assert!(matches!(p.gates()[0].state, GateState::On));
    let r = p.render(FrameId(50), &f.view(), &f.y, false, None).unwrap();
    assert_eq!((r.drawn, r.layer.active_tiles()), (0, 0));
    assert_eq!(p.counters().frames_without_matte, 1);
    // Back from off: the next frame with a matte is not drawn yet.
    let r = p
        .render(FrameId(51), &f.view(), &f.y, false, Some(&f.matte))
        .unwrap();
    assert_eq!(r.drawn, 0);
    // A lost input never draws.
    let mut q = pipeline(Some(map(0.005)), ImageLoader::new(None).unwrap());
    q.apply_scene(scene(1, vec![colour_area()], Vec::new()));
    for n in 0..60u64 {
        let r = q
            .render(FrameId(n), &f.view(), &f.y, true, Some(&f.matte))
            .unwrap();
        assert_eq!(r.drawn, 0, "frame {n}");
    }
}

/// F1 (rule 1, D-054): a graphic whose e95 is inside the football default's
/// show threshold (2 in) but outside the court's (1 in) never comes on for
/// a court pose, even when control asks for the football default; the
/// looser request raises an alarm. Positive control: the same picture and
/// map at a football limit draw (what 179eed7's binary did for a court
/// venue, whose gate started at `GateThresholds::DEFAULT`).
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_a_court_pose_never_gates_at_a_looser_default_limit() {
    // e95 = 1.5 x the map (FIXED_E95_SAFETY): 1.5 in, between the court's
    // 1 in and the football default's 2 in show thresholds.
    const E95_M: f64 = 0.025;
    let f = Frames::new();
    let run = |limit: GateThresholds, control: Option<GateThresholds>| {
        let mut p = Pipeline::new(
            gpu(),
            pose_with(Some(map(E95_M)), limit),
            MatteSource::Supplied,
            ImageLoader::new(None).unwrap(),
        )
        .unwrap();
        if let Some(t) = control {
            p.apply_thresholds(t);
        }
        p.apply_scene(scene(1, vec![colour_area()], Vec::new()));
        let drawn: u32 = (0..60u64)
            .map(|n| {
                p.render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
                    .unwrap()
                    .drawn
            })
            .sum();
        let e95 = p.graphic_e95(&colour_area());
        (drawn, p.thresholds(), p.take_alarms(), e95)
    };
    let court = GateThresholds::for_limit(COURT_LIMIT_M);
    let (drawn, t, alarms, e95) = run(court, None);
    assert!(
        e95 > court.show_e95_m && e95 < GateThresholds::DEFAULT.show_e95_m,
        "fixture e95 {e95} must sit between the two show thresholds"
    );
    assert_eq!(drawn, 0, "court pose drew at e95 {e95}");
    assert_eq!(t, court);
    assert!(alarms.is_empty(), "{alarms:?}");
    let (drawn, t, alarms, _) = run(court, Some(GateThresholds::DEFAULT));
    assert_eq!(drawn, 0, "control loosened the court gate");
    assert_eq!(t, court);
    assert!(
        alarms.iter().any(|a| a.contains("looser")),
        "no alarm: {alarms:?}"
    );
    // Positive control: the football limit shows this graphic.
    let (drawn, t, _, _) = run(GateThresholds::DEFAULT, None);
    assert!(
        drawn > 0,
        "the fixture never shows, the test proves nothing"
    );
    assert_eq!(t, GateThresholds::DEFAULT);
}

/// SPEC §9.4: an image that is slow to load leaves its graphic undrawn and
/// never holds up a frame; the colour graphic beside it keeps drawing.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_a_slow_image_load_leaves_the_graphic_undrawn_and_never_blocks_a_frame() {
    // Long against the gate's pre-roll of the new graphic (15 frames, up
    // to ~4 s in a debug build on lavapipe), so
    // the gate is open while the image is still loading.
    const DELAY: Duration = Duration::from_millis(8000);
    let f = Frames::new();
    let (_dir, img) = test_image("slow");
    let mut p = pipeline(
        Some(map(0.005)),
        ImageLoader::with_delay(None, DELAY).unwrap(),
    );
    p.apply_scene(scene(1, vec![colour_area()], Vec::new()));
    for n in 0..50u64 {
        p.render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
    }
    let t = Instant::now();
    p.apply_scene(scene(
        2,
        vec![colour_area(), image_area(img.id)],
        vec![img.clone()],
    ));
    assert!(
        t.elapsed() < DELAY / 4,
        "apply_scene waited for the image: {:?}",
        t.elapsed()
    );
    let mut waited = 0;
    let mut drawn_both = None;
    let start = Instant::now();
    let mut n = 50u64;
    while start.elapsed() < DELAY * 3 && drawn_both.is_none() {
        p.poll_images();
        let t = Instant::now();
        let r = p
            .render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
        let took = t.elapsed();
        // No frame waits for the load (a frame is far shorter than it).
        assert!(took < DELAY / 2, "frame {n} took {took:?}");
        if r.image_waits > 0 {
            waited += 1;
            assert_eq!(r.drawn, 1, "the colour graphic keeps drawing");
            assert_eq!(p.image_load(&image_area(img.id)), ImageLoad::Loading);
        }
        if r.drawn == 2 {
            drawn_both = Some(start.elapsed());
        }
        n += 1;
        std::thread::sleep(Duration::from_millis(16));
    }
    assert!(waited > 0, "the image was never waited for");
    let at = drawn_both.expect("the image graphic never drew");
    assert!(
        at >= DELAY,
        "drawn after {at:?}, before the scripted load ended"
    );
    assert_eq!(p.counters().images_loaded, 1);
    let gates = p.gates();
    assert_eq!(gates[0].image, ImageLoad::NoImage);
    assert_eq!(gates[1].image, ImageLoad::Loaded);
}

/// Negative control of the test above: loading on the render thread (the
/// bug the loader thread exists to prevent) holds the render up for the
/// whole load; the measurement above would catch it.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_negative_control_an_image_loaded_on_the_render_thread_blocks() {
    const DELAY: Duration = Duration::from_millis(300);
    let (_dir, img) = test_image("inline");
    let mut p = pipeline(
        Some(map(0.005)),
        ImageLoader::with_delay(None, DELAY).unwrap(),
    );
    p.set_block_on_image_load(true);
    let t = Instant::now();
    p.apply_scene(scene(1, vec![image_area(img.id)], vec![img]));
    assert!(t.elapsed() >= DELAY, "{:?}", t.elapsed());
    assert_eq!(p.counters().images_loaded, 1);
}

/// A refused image (wrong hash) never draws, and raises an alarm.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_a_refused_image_never_draws() {
    let f = Frames::new();
    let (_dir, mut img) = test_image("refused");
    img.sha256[0] ^= 1;
    let mut p = pipeline(Some(map(0.005)), ImageLoader::new(None).unwrap());
    p.apply_scene(scene(1, vec![image_area(img.id)], vec![img]));
    let start = Instant::now();
    while !p.images_settled() && start.elapsed() < Duration::from_secs(5) {
        p.poll_images();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(p.images_settled());
    for n in 0..60u64 {
        let r = p
            .render(FrameId(n), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
        assert_eq!(r.drawn, 0);
    }
    assert_eq!(p.counters().images_refused, 1);
    assert!(p.take_alarms().iter().any(|a| a.contains("refused")));
    assert_eq!(p.gates()[0].image, ImageLoad::Refused);
}

/// One frame of the B1 test: apply a scene (optional), render, and return
/// (drawn, active tiles, the graphic's gate output).
type StepFn<'a> = dyn FnMut(&mut Pipeline, Option<Graphic>, &mut u64) -> (u32, usize, notele_core::gate::GateOutput)
    + 'a;

/// Review B1 (MB-01 round 2): a scene update that changes a graphic's own
/// limit rebuilds its gate, so a tighter limit is never served from an
/// `On` state acquired under a looser one; an update that changes neither
/// placement nor effective thresholds (style, take) keeps the running gate.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_a_changed_graphic_limit_rebuilds_the_gate_and_an_unchanged_one_keeps_it() {
    let f = Frames::new();
    // Published e95 = 1.5 x 0.012 = 0.018 m: shows at the court's 3 in
    // (show 0.0254 m) and at 2.9 in (show 0.0246 m), is cut at 1 in (cut
    // 0.0169 m).
    let mut p = pipeline(Some(map(0.012)), ImageLoader::new(None).unwrap());
    let g = colour_area();
    let mut frame = 0u64;
    let mut step = |p: &mut Pipeline, scene_in: Option<Graphic>, rev: &mut u64| {
        if let Some(gr) = scene_in {
            *rev += 1;
            p.apply_scene(scene(*rev, vec![gr], Vec::new()));
        }
        let r = p
            .render(FrameId(frame), &f.view(), &f.y, false, Some(&f.matte))
            .unwrap();
        frame += 1;
        (
            r.drawn,
            r.layer.active_tiles(),
            p.last_step(g.id).unwrap().output,
        )
    };
    let mut rev = 0u64;
    let acquire = |p: &mut Pipeline, gr: Graphic, rev: &mut u64, step: &mut StepFn<'_>| {
        let mut out = step(p, Some(gr), rev);
        for _ in 0..60 {
            out = step(p, None, rev);
        }
        out
    };
    let (_, _, on) = acquire(&mut p, g.clone(), &mut rev, &mut step);
    assert!(matches!(on.state, GateState::On), "{on:?}");
    // A style-only change keeps the running gate (no re-acquire).
    let mut restyled = g.clone();
    restyled.style.opacity = 0.8;
    let (drawn, _, out) = step(&mut p, Some(restyled.clone()), &mut rev);
    assert!(matches!(out.state, GateState::On), "style change: {out:?}");
    assert_eq!(drawn, 1);
    // None -> Some(2.9 in), looser than the sport's but a change: a fresh
    // gate, never the old On state.
    let mut loose = restyled.clone();
    loose.wrong_limit_m = Some(0.0737);
    let (_, _, out) = step(&mut p, Some(loose.clone()), &mut rev);
    assert!(
        !matches!(out.state, GateState::On),
        "None -> Some kept: {out:?}"
    );
    let (_, _, on) = acquire(&mut p, loose.clone(), &mut rev, &mut step);
    assert!(
        matches!(on.state, GateState::On),
        "re-acquired at 2.9 in: {on:?}"
    );
    // The same limit with a take-only change keeps it.
    let mut untaken = loose.clone();
    untaken.taken = false;
    let (_, _, out) = step(&mut p, Some(untaken), &mut rev);
    assert!(
        matches!(out.state, GateState::On),
        "same limit kept: {out:?}"
    );
    let (_, _, out) = step(&mut p, Some(loose.clone()), &mut rev);
    assert!(matches!(out.state, GateState::On), "take back: {out:?}");
    // Tighter Some -> Some (2.9 in -> 1 in) while On: cut on that frame.
    let mut strict = loose.clone();
    strict.wrong_limit_m = Some(0.0254);
    let (drawn, tiles, out) = step(&mut p, Some(strict.clone()), &mut rev);
    assert_eq!(out.alpha, 0.0, "tightened limit still shown: {out:?}");
    assert_eq!((drawn, tiles), (0, 0));
    // Some -> None: a fresh gate again.
    let (_, _, on) = acquire(&mut p, loose, &mut rev, &mut step);
    assert!(matches!(on.state, GateState::On), "{on:?}");
    let (_, _, out) = step(&mut p, Some(restyled), &mut rev);
    assert!(
        !matches!(out.state, GateState::On),
        "Some -> None kept: {out:?}"
    );
}
