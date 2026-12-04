//! `notele-tools eval synline`: T-SYNLINE proper (docs/ACCEPTANCE.md
//! T-SYNLINE, docs/PLAN.md M1-05/M1-06, docs/DECISIONS.md D-024).
//!
//! For every frame of every clip of a `SYN-P1` suite directory (written by
//! `synth suite`), the ground-truth camera of `truth.jsonl` draws every
//! stripe marking of the field with the GPU renderer of `notele-render`
//! (M1-06), and the drawn stripe is compared with the same marking as the
//! generator renders it:
//!
//! - **Generator side**: the generator's clean pass of the frame (D-022 d:
//!   uniform turf, white paint, one subframe at the frame time, no noise),
//!   re-rendered here and proved to be the suite's own rendering by its
//!   planar hash in `truth.jsonl` (`clean_planar16_fnv1a64`). Coverage is
//!   recovered from the 10-bit Y' codes exactly as the generator's own
//!   reprojection check does.
//! - **GPU side**: alpha of the drawn layer, every stripe drawn white,
//!   opacity 1, edge ramp [`EDGE_PX`] = 1 px (the ramp whose box-sampled
//!   area matches pixel-area coverage on an axis-aligned edge).
//! - **Sampling**: the generator's cross-sections (`synth::measure`): about
//!   every 8 px along each stripe's image, a pixel row (lines within 45
//!   degrees of vertical) or column, through a window holding both
//!   renderings' coverage of the stripe plus two empty pixels at each end.
//!   Windows touched by any other paint of the generator (another marking
//!   or dressing) are left out, as are samples near a stripe's end, off the
//!   raster or beyond the lens's valid radius (counted per reason).
//! - **Centre**: on each side, the midpoint of the two edges recovered by
//!   area accounting about a fully covered pixel ("wide"). The comparison
//!   is edge midpoint against edge midpoint, so the perspective term
//!   between an edge midpoint and the projected field centre line (0.13 to
//!   0.23 px on wide NFL stripes, M1-04 review) does not enter.
//! - **Thin lines**: where either rendering has no fully covered pixel in
//!   the window, both centres are coverage centroids instead ("thin"). Thin
//!   samples are **in** the acceptance number, and counted and reported
//!   separately per sub-suite (D-024).
//! - **Error**: `|centre_gpu - centre_generator|` along the axis times the
//!   line's normal component, i.e. the perpendicular distance in pixels.
//!   Limit: max 0.1 px over all samples (ACCEPTANCE T-SYNLINE).
//!
//! Also reported, informational: each side against the analytic edge
//! midpoint, the generator's `unusable_px` and `fallback_px` per sub-suite
//! (from the manifest), and every exclusion count.
//!
//! The suite's files are checked against `MANIFEST.json` first. With CI
//! evidence the GPU adapter must be a CPU (software) device, as for
//! `render-check`. Results also go to `<suite>/eval-synline.json`.

use crate::report::context::{Context, ProcessEnv};
use crate::report::{Dataset, EvidenceClass, Metric, Op};
use crate::synth::colour;
use crate::synth::coverage::PaintSource;
use crate::synth::measure::{
    self, Exclusions, FULL_COVERAGE, SAMPLE_SPACING_PX, Section, Stats, WindowMiss,
};
use crate::synth::raster::{self, Scene, Shading, Touch, Window};
use crate::synth::sheet::{self, Tile};
use crate::synth::shot::frame_time_s;
use crate::synth::suite::{self, Manifest};
use crate::synth::{clean_pass, load_sport, resolve_preset, truth};
use notele_core::camera::CameraModel;
use notele_core::field::MarkingGeometry;
use notele_core::geometry::SurfacePoint;
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};
use notele_core::sport::SportDefinition;
use notele_render::draw::DrawError;
use notele_render::{DrawItem, FieldGraphicsRenderer, GpuContext, Layer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;

pub const TEST_ID: &str = "T-SYNLINE";
/// ACCEPTANCE T-SYNLINE: max distance, px.
pub const LIMIT_PX: f64 = notele_render::synline::SYNLINE_LIMIT_PX;
/// Edge ramp of the drawn stripes, px.
pub const EDGE_PX: f32 = 1.0;
/// Fewest samples a run must judge (a suite that measures nothing must
/// not pass).
pub const MIN_SAMPLES: u64 = 100;
pub const RESULTS: &str = "eval-synline.json";

pub const USAGE: &str = "\
eval synline <SYN-P1 dir | MANIFEST.json> [--clip <sub-suite/name>]... [--threads <n>]
             [--contact-sheet <file.ppm>]
eval fileio [--out <dir>] [--keep]   (needs --features fileio)";

pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("synline") => synline_main(&args[1..]),
        Some("fileio") => crate::fileio::main(&args[1..]),
        Some("matte") => crate::matte::eval::main(&args[1..]),
        Some(other) => Err(format!(
            "eval: unknown evaluation '{other}'\n{USAGE}\n{}",
            crate::matte::eval::USAGE
        )),
        None => Err(format!(
            "eval: name the evaluation\n{USAGE}\n{}",
            crate::matte::eval::USAGE
        )),
    }
}

struct Args {
    path: PathBuf,
    clips: Vec<String>,
    threads: usize,
    contact_sheet: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut clips = Vec::new();
    let mut threads = 0usize;
    let mut contact_sheet = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--clip" => clips.push(
                it.next()
                    .ok_or("eval synline: --clip needs a value")?
                    .clone(),
            ),
            "--contact-sheet" => {
                let v = it
                    .next()
                    .ok_or("eval synline: --contact-sheet needs a value")?;
                contact_sheet = Some(PathBuf::from(v));
            }
            "--threads" => {
                let v = it.next().ok_or("eval synline: --threads needs a value")?;
                threads = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("eval synline: --threads: '{v}' must be >= 1"))?;
            }
            p if !p.starts_with("--") && path.is_none() => path = Some(PathBuf::from(p)),
            other => {
                return Err(format!(
                    "eval synline: unexpected argument '{other}'\n{USAGE}"
                ));
            }
        }
    }
    let path = path.ok_or_else(|| format!("eval synline: name the suite\n{USAGE}"))?;
    Ok(Args {
        path,
        clips,
        threads,
        contact_sheet,
    })
}

/// Results of one clip or one sub-suite.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally {
    /// GPU against generator, wide samples, px.
    pub wide: Stats,
    /// GPU against generator, thin samples (centroids), px.
    pub thin: Stats,
    /// GPU against the analytic edge midpoint (wide samples), px.
    pub gpu_vs_truth: Stats,
    /// Generator against the analytic edge midpoint (wide samples), px.
    pub gen_vs_truth: Stats,
    /// Samples where one side is wide and the other thin (measured as
    /// thin; counted so a rendering difference cannot hide).
    pub mixed: u64,
    pub excluded: Exclusions,
    /// Windows left out because another paint touches them.
    pub other_paint: u64,
    pub clips: u64,
    pub frames: u64,
    /// Frames the GPU could not draw (no valid lens region) that had no
    /// stripe sample anyway.
    pub frames_undrawable: u64,
    /// Same, but the frame had stripe samples: a failure.
    pub frames_undrawable_with_samples: u64,
    pub unusable_px: u64,
    pub fallback_px: u64,
}

impl Tally {
    pub fn all(&self) -> Stats {
        let mut s = self.wide;
        s.merge(&self.thin);
        s
    }

    pub fn merge(&mut self, o: &Tally) {
        self.wide.merge(&o.wide);
        self.thin.merge(&o.thin);
        self.gpu_vs_truth.merge(&o.gpu_vs_truth);
        self.gen_vs_truth.merge(&o.gen_vs_truth);
        self.mixed += o.mixed;
        let (a, b) = (&mut self.excluded, &o.excluded);
        a.off_raster += b.off_raster;
        a.off_radius += b.off_radius;
        a.second_marking += b.second_marking;
        a.near_end += b.near_end;
        a.no_crossing += b.no_crossing;
        a.zero_coverage += b.zero_coverage;
        a.thin += b.thin;
        self.other_paint += o.other_paint;
        self.clips += o.clips;
        self.frames += o.frames;
        self.frames_undrawable += o.frames_undrawable;
        self.frames_undrawable_with_samples += o.frames_undrawable_with_samples;
        self.unusable_px += o.unusable_px;
        self.fallback_px += o.fallback_px;
    }
}

/// Integrity problems that make a run fail whatever the numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Integrity {
    /// Suite files that differ from `MANIFEST.json`.
    pub file_mismatches: u64,
    /// `truth.jsonl` cameras that differ from the clip recipe's.
    pub camera_mismatches: u64,
    /// Re-rendered clean passes whose hash differs from `truth.jsonl`.
    pub clean_mismatches: u64,
    /// `truth.jsonl` lines missing or unreadable.
    pub truth_problems: u64,
}

/// The coverage centroid of `cov` (window starting at pixel `l`).
fn centroid(cov: &[f64], l: i64) -> Option<f64> {
    let wsum: f64 = cov.iter().sum();
    (wsum > 0.0).then(|| {
        cov.iter()
            .enumerate()
            .map(|(k, c)| c * ((l + k as i64) as f64 + 0.5))
            .sum::<f64>()
            / wsum
    })
}

/// Whether any touch on `pixel` (sorted by pixel) belongs to a paint other
/// than `own`.
fn other_paint_touches(touches: &[Touch], pixel: u32, own: usize) -> bool {
    let start = touches.partition_point(|t| t.pixel < pixel);
    touches[start..]
        .iter()
        .take_while(|t| t.pixel == pixel)
        .any(|t| usize::from(t.paint) != own)
}

/// Compares the two renderings along one cross-section. `gen_at` and
/// `gpu_at` give coverage at a position along the axis.
pub fn compare_section(
    sec: &Section,
    cam: &CameraModel,
    gen_at: &dyn Fn(i64) -> Option<f64>,
    gpu_at: &dyn Fn(i64) -> Option<f64>,
    touched: &dyn Fn(i64) -> bool,
    t: &mut Tally,
) {
    // One window holding both renderings' coverage.
    let either = |i: i64| match (gen_at(i), gpu_at(i)) {
        (Some(a), Some(b)) => Some(a.max(b)),
        _ => None,
    };
    let (l, r) = match measure::section_window(sec, cam, &either) {
        Ok(lr) => lr,
        Err(WindowMiss::OffRaster) => {
            t.excluded.off_raster += 1;
            return;
        }
        Err(WindowMiss::ZeroCoverage) => {
            t.excluded.zero_coverage += 1;
            return;
        }
        Err(WindowMiss::OffRadius) => {
            t.excluded.off_radius += 1;
            return;
        }
    };
    if (l..r).any(touched) {
        t.other_paint += 1;
        return;
    }
    let cg: Vec<f64> = (l..r).map(|i| gen_at(i).unwrap_or(0.0)).collect();
    let cp: Vec<f64> = (l..r).map(|i| gpu_at(i).unwrap_or(0.0)).collect();
    let (Some((g, g_wide)), Some((p, p_wide))) = (
        measure::section_centre(&cg, l, sec.truth),
        measure::section_centre(&cp, l, sec.truth),
    ) else {
        t.excluded.zero_coverage += 1;
        return;
    };
    if g_wide && p_wide {
        t.wide.add(((p - g) * sec.perp).abs());
        t.gpu_vs_truth.add(((p - sec.truth) * sec.perp).abs());
        t.gen_vs_truth.add(((g - sec.truth) * sec.perp).abs());
        return;
    }
    if g_wide != p_wide {
        t.mixed += 1;
    }
    match (centroid(&cg, l), centroid(&cp, l)) {
        (Some(g), Some(p)) => {
            t.excluded.thin += 1;
            t.thin.add(((p - g) * sec.perp).abs());
        }
        _ => t.excluded.zero_coverage += 1,
    }
}

/// Every stripe marking of the field as a white GPU graphic.
fn stripe_graphics(scene: &Scene<'_>) -> Vec<Graphic> {
    scene
        .field
        .markings
        .iter()
        .enumerate()
        .filter_map(|(k, m)| match &m.geometry {
            MarkingGeometry::Stripe { a, b, width_m } => Some(Graphic {
                id: GraphicId(k as u32 + 1),
                anchor: Anchor::Field {
                    origin: SurfacePoint::new(0.0, 0.0),
                    heading_rad: 0.0,
                },
                plane: Plane::UnderForeground,
                shape: Shape::Stripe {
                    a: *a,
                    b: *b,
                    width_m: *width_m,
                },
                style: Style {
                    colour: Rgb709 {
                        r: 1.0,
                        g: 1.0,
                        b: 1.0,
                    },
                    opacity: 1.0,
                    texture_through: 0.0,
                    edge_px: EDGE_PX,
                },
                taken: true,
                take_fade_frames: 0,
            }),
            _ => None,
        })
        .collect()
}

/// The camera of a `truth.jsonl` line: its true mount and PTZ through the
/// clip's optics in use at that time.
fn truth_camera(
    line: &Value,
    spec: &crate::synth::shot::ShotSpec,
    t_s: f64,
) -> Option<CameraModel> {
    let mount = truth::mount_from_json(&line["mount"])?;
    let ptz = truth::ptz_from_json(&line["ptz"])?;
    CameraModel::from_profile(mount, &spec.optics_at(t_s), ptz)
}

#[allow(clippy::too_many_arguments, reason = "one clip's context")]
fn eval_clip(
    gpu: &GpuContext,
    renderer: &mut Option<FieldGraphicsRenderer>,
    m: &Manifest,
    clip: &Value,
    sports: &mut BTreeMap<&'static str, SportDefinition>,
    threads: usize,
    sheet_frame: Option<u32>,
    integrity: &mut Integrity,
    log: &mut dyn Write,
) -> Result<(Tally, Option<Tile>), String> {
    let id = clip["id"].as_str().unwrap_or_default().to_owned();
    let mut t = Tally {
        clips: 1,
        unusable_px: clip["measured"]["unusable_px"].as_u64().unwrap_or(0),
        fallback_px: clip["measured"]["fallback_px"].as_u64().unwrap_or(0),
        ..Default::default()
    };
    let dir = m.root.join(clip["dir"].as_str().unwrap_or_default());
    // The suite on disk is the suite of the manifest.
    let bad = suite::verify_clip_files(clip, &dir);
    for b in &bad {
        let _ = writeln!(log, "eval synline: {b}");
    }
    integrity.file_mismatches += bad.len() as u64;

    let d = m.def_of(clip)?;
    if !sports.contains_key(d.preset) {
        let (_, path) = resolve_preset(d.preset)?;
        sports.insert(d.preset, load_sport(&path)?);
    }
    let built = suite::build(&d, &sports[d.preset])?;
    let spec = &built.spec;
    let scene = Scene::new(spec, &built.field);
    let graphics = stripe_graphics(&scene);
    let items: Vec<DrawItem<'_>> = graphics
        .iter()
        .map(|g| DrawItem {
            graphic: g,
            gain: 1.0,
        })
        .collect();
    let raster = spec.raster;
    let window = Window::full(raster);
    if renderer.as_ref().is_none_or(|r| r.raster() != raster) {
        *renderer = Some(FieldGraphicsRenderer::new(gpu, raster).map_err(|e| e.to_string())?);
    }
    let Some(r) = renderer.as_ref() else {
        return Err("renderer unavailable".into());
    };
    let truth_path = dir.join("truth.jsonl");
    let lines: Vec<String> = std::fs::File::open(&truth_path)
        .map(|f| {
            std::io::BufReader::new(f)
                .lines()
                .map_while(Result::ok)
                .collect()
        })
        .map_err(|e| format!("{}: {e}", truth_path.display()))?;
    let (w, h) = (i64::from(raster.width), i64::from(raster.height));
    let (yt, yp) = measure::clean_codes();
    let scale = 1.0 / (yp - yt);
    let mut tile = None;

    for n in 0..d.frames {
        t.frames += 1;
        let t_s = frame_time_s(n);
        let Some(line) = lines
            .get(n as usize)
            .and_then(|l| serde_json::from_str::<Value>(l).ok())
        else {
            integrity.truth_problems += 1;
            continue;
        };
        let recipe_cam = spec.camera_at(t_s).ok_or("frame camera unavailable")?;
        let Some(cam) = truth_camera(&line, spec, t_s) else {
            integrity.truth_problems += 1;
            continue;
        };
        if cam != recipe_cam || line["frame"].as_u64() != Some(u64::from(n)) {
            integrity.camera_mismatches += 1;
            let _ = writeln!(
                log,
                "eval synline: {id} frame {n}: truth camera differs from the recipe"
            );
        }
        let (clean, planar) = clean_pass(&scene, n, window, threads)?;
        let want = line["clean_planar16_fnv1a64"].as_str().unwrap_or_default();
        if format!("{:016x}", planar.fnv1a64()) != want {
            integrity.clean_mismatches += 1;
            let _ = writeln!(
                log,
                "eval synline: {id} frame {n}: re-rendered clean pass differs from the suite's ({want})"
            );
        }
        let (mut stripes, mut arcs) = (0u64, 0u64);
        let secs = measure::sections(
            &scene,
            &cam,
            &window,
            &mut t.excluded,
            &mut stripes,
            &mut arcs,
        );
        let layer: Layer = match r.draw(gpu, &cam, &spec.surface, &items) {
            Ok((layer, _)) => layer,
            Err(DrawError::NoViewRegion) => {
                if secs.is_empty() {
                    t.frames_undrawable += 1;
                } else {
                    t.frames_undrawable_with_samples += 1;
                    let _ = writeln!(
                        log,
                        "eval synline: {id} frame {n}: GPU has no view region but {} stripe samples exist",
                        secs.len()
                    );
                }
                continue;
            }
            Err(e) => return Err(format!("{id} frame {n}: draw: {e}")),
        };
        if sheet_frame == Some(n) {
            let full = raster::render_frame(&scene, n, Shading::Full, window, threads)?;
            let pic = colour::to_planar(&full.rgb, raster.width, raster.height, None);
            tile = Some(sheet_tile(&pic, &layer));
        }
        let y = &planar.y;
        let gen_px = |u: i64, v: i64| -> Option<f64> {
            if u < 0 || v < 0 || u >= w || v >= h {
                return None;
            }
            y.get((v * w + u) as usize)
                .map(|&c| (f64::from(c) - yt) * scale)
        };
        let gpu_px = |u: i64, v: i64| layer.alpha(u, v).map(f64::from);
        for sec in &secs {
            let own = scene
                .paints
                .iter()
                .position(|p| p.source == PaintSource::Marking(sec.marking))
                .unwrap_or(usize::MAX);
            let ax = sec.axis;
            compare_section(
                sec,
                &cam,
                &|i| {
                    let (u, v) = ax.pixel(i);
                    gen_px(u, v)
                },
                &|i| {
                    let (u, v) = ax.pixel(i);
                    gpu_px(u, v)
                },
                &|i| {
                    let (u, v) = ax.pixel(i);
                    other_paint_touches(&clean.touches, (v * w + u) as u32, own)
                },
                &mut t,
            );
        }
    }
    let all = t.all();
    let _ = writeln!(
        log,
        "eval synline: {id}: {} frames, n={} max {:.4} px rms {:.4} px (wide n={} max {:.4}; thin n={} max {:.4}; mixed {}); other paint {} near end {} off raster {} off radius {}",
        t.frames,
        all.count,
        all.max,
        all.rms(),
        t.wide.count,
        t.wide.max,
        t.thin.count,
        t.thin.max,
        t.mixed,
        t.other_paint,
        t.excluded.near_end,
        t.excluded.off_raster,
        t.excluded.off_radius,
    );
    Ok((t, tile))
}

/// Colour of the GPU-drawn stripes on the contact sheet.
const DRAWN_RGB: [f64; 3] = [1.0, 0.1, 0.1];

/// A contact-sheet tile: the generator's full picture of the frame, box
/// filtered to the tile size, with the GPU-drawn stripes over it in red at
/// 70 % of their alpha.
fn sheet_tile(pic: &colour::Planar, layer: &Layer) -> Tile {
    let (w, h) = (pic.width as usize, pic.height as usize);
    let (sx, sy) = (w / sheet::TILE_W, h / sheet::TILE_H);
    let inv = 1.0 / (sx * sy) as f64;
    let mut rgb = vec![[0u8; 3]; sheet::TILE_W * sheet::TILE_H];
    for ty in 0..sheet::TILE_H {
        for tx in 0..sheet::TILE_W {
            let mut acc = [0.0; 3];
            let mut a = 0.0;
            for dy in 0..sy {
                for dx in 0..sx {
                    let (x, y) = (tx * sx + dx, ty * sy + dy);
                    let c = colour::display_rgb(
                        f64::from(pic.y[y * w + x]),
                        f64::from(pic.cb[y * (w / 2) + x / 2]),
                        f64::from(pic.cr[y * (w / 2) + x / 2]),
                    );
                    for (s, v) in acc.iter_mut().zip(c) {
                        *s += v;
                    }
                    a += f64::from(layer.alpha(x as i64, y as i64).unwrap_or(0.0));
                }
            }
            let a = (a * inv * 0.7).clamp(0.0, 1.0);
            let mut px = [0u8; 3];
            for ((p, s), d) in px.iter_mut().zip(acc).zip(DRAWN_RGB) {
                let v = s * inv * (1.0 - a) + d * a;
                *p = (v.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
            rgb[ty * sheet::TILE_W + tx] = px;
        }
    }
    Tile { rgb }
}

fn stats_json(s: &Stats) -> Value {
    json!({ "n": s.count, "max_px": s.max, "rms_px": s.rms() })
}

fn tally_json(t: &Tally) -> Value {
    let e = &t.excluded;
    json!({
        "clips": t.clips,
        "frames": t.frames,
        "all": stats_json(&t.all()),
        "wide": stats_json(&t.wide),
        "thin": stats_json(&t.thin),
        "mixed_wide_thin": t.mixed,
        "gpu_vs_analytic_wide": stats_json(&t.gpu_vs_truth),
        "generator_vs_analytic_wide": stats_json(&t.gen_vs_truth),
        "excluded": {
            "other_paint": t.other_paint,
            "near_end": e.near_end,
            "off_raster": e.off_raster,
            "off_radius": e.off_radius,
            "no_crossing": e.no_crossing,
            "zero_coverage": e.zero_coverage,
        },
        "frames_undrawable_no_samples": t.frames_undrawable,
        "frames_undrawable_with_samples": t.frames_undrawable_with_samples,
        "generator_unusable_px": t.unusable_px,
        "generator_fallback_px": t.fallback_px,
    })
}

fn synline_main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let m = suite::load_manifest(&a.path)?;
    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let adapter = gpu.describe();
    println!("eval synline: adapter {adapter}");
    let ctx = Context::from_env(&ProcessEnv)?;
    let mut violations = Vec::new();
    if ctx.class == EvidenceClass::Ci && !gpu.is_software() {
        violations.push(format!(
            "CI evidence needs the software rasterizer, got {adapter}"
        ));
    }
    let scope = suite::host_scope();
    let same_scope = m.value["host_scope"] == scope;
    let mut log = std::io::stderr();
    let mut renderer = None;
    let mut sports = BTreeMap::new();
    let mut integrity = Integrity::default();
    let mut by_sub: BTreeMap<String, Tally> = BTreeMap::new();
    let mut clips_json = Vec::new();
    // One tile per sub-suite: the middle frame of its first clip that shows
    // paint (clips built to show none are skipped).
    let mut tiles: Vec<Option<Tile>> = vec![None; sheet::TILES];
    let t0 = std::time::Instant::now();
    for clip in m.clips() {
        let id = clip["id"].as_str().unwrap_or_default();
        if !a.clips.is_empty() && !a.clips.iter().any(|c| c == id) {
            continue;
        }
        let sub = clip["sub_suite"].as_str().unwrap_or_default().to_owned();
        let slot = suite::SUB_SUITES.iter().position(|s| *s == sub);
        let sheet_frame = slot
            .filter(|k| {
                a.contact_sheet.is_some()
                    && tiles[*k].is_none()
                    && clip["expect"]["check"] != "NoPaint"
            })
            .map(|_| clip["frames"].as_u64().map_or(0, |f| (f / 2) as u32));
        let (t, tile) = eval_clip(
            &gpu,
            &mut renderer,
            &m,
            clip,
            &mut sports,
            a.threads,
            sheet_frame,
            &mut integrity,
            &mut log,
        )?;
        if let (Some(k), Some(tile)) = (slot, tile) {
            tiles[k] = Some(tile);
        }
        clips_json.push(json!({ "id": id, "sub_suite": sub, "result": tally_json(&t) }));
        by_sub.entry(sub).or_default().merge(&t);
    }
    if by_sub.is_empty() {
        return Err("eval synline: no clips matched".into());
    }
    let mut total = Tally::default();
    for t in by_sub.values() {
        total.merge(t);
    }
    let all = total.all();
    let elapsed = t0.elapsed().as_secs_f64();

    let judged = [
        ("max", all.max, "px", Op::Le, LIMIT_PX),
        (
            "samples",
            all.count as f64,
            "count",
            Op::Ge,
            MIN_SAMPLES as f64,
        ),
        (
            "file_mismatches",
            integrity.file_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "camera_mismatches",
            integrity.camera_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "clean_pass_mismatches",
            integrity.clean_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "truth_problems",
            integrity.truth_problems as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "frames_undrawable_with_samples",
            total.frames_undrawable_with_samples as f64,
            "count",
            Op::Eq,
            0.0,
        ),
    ];
    let mut metrics = Vec::new();
    for (name, value, unit, op, limit) in judged {
        if !op.holds(value, limit) {
            violations.push(format!(
                "{name} = {value:e} {unit} fails {} {limit:e}",
                op.as_str()
            ));
        }
        metrics.push(Metric::judged(name, value, unit, op, limit));
    }
    let mut info: Vec<(String, f64, &str)> = vec![
        ("rms".into(), all.rms(), "px"),
        ("wide_max".into(), total.wide.max, "px"),
        ("wide_n".into(), total.wide.count as f64, "count"),
        ("thin_max".into(), total.thin.max, "px"),
        ("thin_n".into(), total.thin.count as f64, "count"),
        ("mixed_wide_thin".into(), total.mixed as f64, "count"),
        ("gpu_vs_analytic_max".into(), total.gpu_vs_truth.max, "px"),
        (
            "generator_vs_analytic_max".into(),
            total.gen_vs_truth.max,
            "px",
        ),
        (
            "excluded_other_paint".into(),
            total.other_paint as f64,
            "count",
        ),
        (
            "excluded_near_end".into(),
            total.excluded.near_end as f64,
            "count",
        ),
        ("clips".into(), total.clips as f64, "count"),
        ("frames".into(), total.frames as f64, "count"),
        ("edge_px".into(), f64::from(EDGE_PX), "px"),
        ("sample_spacing".into(), SAMPLE_SPACING_PX, "px"),
        ("full_coverage".into(), FULL_COVERAGE, "ratio"),
    ];
    for (sub, t) in &by_sub {
        let s = sub.to_ascii_lowercase();
        let tall = t.all();
        info.push((format!("{s}.max"), tall.max, "px"));
        info.push((format!("{s}.rms"), tall.rms(), "px"));
        info.push((format!("{s}.n"), tall.count as f64, "count"));
        info.push((format!("{s}.thin_n"), t.thin.count as f64, "count"));
        info.push((format!("{s}.thin_max"), t.thin.max, "px"));
        info.push((format!("{s}.unusable_px"), t.unusable_px as f64, "count"));
        info.push((format!("{s}.fallback_px"), t.fallback_px as f64, "count"));
    }
    for (name, value, unit) in &info {
        metrics.push(Metric::info(name, *value, unit));
    }

    let manifest_sum = suite::file_checksum(&m.path)?.0;
    let set = m.set.as_str();
    let mut notes = vec![
        format!("adapter: {adapter}"),
        format!(
            "dataset: {} set {set}, {} clips, {} frames; manifest host scope {} ({})",
            suite::SUITE,
            total.clips,
            total.frames,
            m.value["host_scope"],
            if same_scope { "this host's" } else { "NOT this host's" }
        ),
        "GPU stripes (edge ramp 1 px) vs the generator's clean pass, edge midpoint vs edge midpoint; thin lines (no fully covered pixel on either side) by centroid on both sides, included in max (D-024)".into(),
    ];
    if ctx.git.dirty {
        notes.push("working tree differs from the commit".into());
    }
    let dataset = Dataset {
        id: format!("{}-{set}", suite::SUITE),
        checksum: format!("fnv1a64:{manifest_sum:016x}"),
    };
    for v in &violations {
        eprintln!("{TEST_ID}: {v}");
    }
    println!(
        "T-SYNLINE: {} set {set}: {} clips {} frames: max {:.4} px rms {:.4} px n {} (wide n {} max {:.4}; thin n {} max {:.4}) in {elapsed:.1} s",
        suite::SUITE,
        total.clips,
        total.frames,
        all.max,
        all.rms(),
        all.count,
        total.wide.count,
        total.wide.max,
        total.thin.count,
        total.thin.max,
    );
    for (sub, t) in &by_sub {
        let tall = t.all();
        println!(
            "T-SYNLINE: {sub}: {} clips {} frames: max {:.4} px rms {:.4} px n {}; thin n {} max {:.4}; unusable_px {} fallback_px {}",
            t.clips,
            t.frames,
            tall.max,
            tall.rms(),
            tall.count,
            t.thin.count,
            t.thin.max,
            t.unusable_px,
            t.fallback_px
        );
    }
    let results = json!({
        "format": "notele-eval-synline",
        "format_version": 1,
        "test": TEST_ID,
        "limit_px": LIMIT_PX,
        "edge_px": EDGE_PX,
        "adapter": adapter,
        "evidence_class": ctx.class.as_str(),
        "suite_set": set,
        "manifest_fnv1a64": format!("{manifest_sum:016x}"),
        "integrity": {
            "file_mismatches": integrity.file_mismatches,
            "camera_mismatches": integrity.camera_mismatches,
            "clean_pass_mismatches": integrity.clean_mismatches,
            "truth_problems": integrity.truth_problems,
        },
        "total": tally_json(&total),
        "sub_suites": by_sub.iter().map(|(k, v)| (k.clone(), tally_json(v))).collect::<serde_json::Map<_, _>>(),
        "clips": clips_json,
        "elapsed_s_informational": elapsed,
    });
    let out = m.root.join(RESULTS);
    let text = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
    std::fs::write(&out, text + "\n").map_err(|e| format!("{}: {e}", out.display()))?;
    println!("eval synline: results {}", out.display());
    if let Some(p) = &a.contact_sheet {
        sheet::write_ppm(p, &tiles).map_err(|e| format!("{}: {e}", p.display()))?;
        println!(
            "eval synline: contact sheet {} (tiles in order {})",
            p.display(),
            suite::SUB_SUITES.join(", ")
        );
    }
    let report = ctx.report(TEST_ID, Some(dataset), metrics, notes)?;
    Ok(ctx.finish(&report)? && violations.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::measure::Axis;

    fn sec(truth: f64) -> Section {
        Section {
            marking: 0,
            axis: Axis::Row(0),
            perp: 1.0,
            truth,
            centre_line_truth: truth,
            half_w: 3.0,
            curved: false,
        }
    }

    /// Exact box coverage of `[x0, x1)` on pixel `i`.
    fn boxcov(i: i64, x0: f64, x1: f64) -> f64 {
        let (a, b) = (i as f64, i as f64 + 1.0);
        (x1.min(b) - x0.max(a)).max(0.0)
    }

    #[test]
    fn identical_renderings_agree_and_a_shift_is_measured() {
        let cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(3),
        );
        let c = (0.5 * f64::from(cam.raster.width)).floor();
        let s = Section {
            axis: Axis::Row(i64::from(cam.raster.height / 2)),
            ..sec(c)
        };
        let gen_at = |i: i64| Some(boxcov(i, c - 2.7, c + 2.7));
        let mut t = Tally::default();
        compare_section(&s, &cam, &gen_at, &gen_at, &|_| false, &mut t);
        assert_eq!(t.wide.count, 1);
        assert!(t.wide.max < 1e-12);
        let shifted = |i: i64| Some(boxcov(i, c - 2.7 + 0.08, c + 2.7 + 0.08));
        let mut t = Tally::default();
        compare_section(&s, &cam, &gen_at, &shifted, &|_| false, &mut t);
        assert!((t.wide.max - 0.08).abs() < 1e-9, "{}", t.wide.max);
        // A thin line: no fully covered pixel; measured by centroid on both
        // sides and counted as thin. Over two pixels the centroids are
        // 960.5 + 0.3/0.7 and 961.0 (box coverage 0.4/0.3, then 0.35/0.35).
        let thin = |i: i64| Some(boxcov(i, c + 0.6, c + 1.3));
        let thin_shift = |i: i64| Some(boxcov(i, c + 0.65, c + 1.35));
        let s2 = Section {
            half_w: 0.35,
            truth: c + 0.95,
            ..s
        };
        let mut t = Tally::default();
        compare_section(&s2, &cam, &thin, &thin_shift, &|_| false, &mut t);
        assert_eq!((t.wide.count, t.thin.count), (0, 1));
        let want = 0.5 - 0.3 / 0.7;
        assert!((t.thin.max - want).abs() < 1e-9, "{}", t.thin.max);
        // Another paint in the window: left out, counted.
        let mut t = Tally::default();
        compare_section(&s, &cam, &gen_at, &gen_at, &|_| true, &mut t);
        assert_eq!((t.all().count, t.other_paint), (0, 1));
    }

    #[test]
    fn the_cli_refuses_bad_arguments() {
        assert!(main(&[]).is_err());
        assert!(main(&["nope".into()]).is_err());
        assert!(parse(&[]).is_err());
        assert!(parse(&["d".into(), "--threads".into(), "0".into()]).is_err());
        let a = parse(&["d".into(), "--clip".into(), "SYN-STATIC/x".into()]).unwrap();
        assert_eq!(a.clips, vec!["SYN-STATIC/x".to_owned()]);
    }
}
