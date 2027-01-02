//! `notele-tools eval synline`: T-SYNLINE proper (docs/ACCEPTANCE.md
//! T-SYNLINE, docs/PLAN.md M1-05/M1-06, docs/DECISIONS.md D-024).
//!
//! For every frame of every clip of a `SYN-P1` suite directory (written by
//! `synth suite`), or of one `synth` clip directory, the ground-truth
//! camera of `truth.jsonl` draws every stripe and arc marking of the field
//! with the GPU renderer of `notele-render` (M1-06, M2-08), and the drawn
//! marking is compared with the same marking as the generator renders it:
//!
//! - **Generator side**: the generator's clean pass of the frame (D-022 d:
//!   uniform turf, white paint, one subframe at the frame time, no noise),
//!   re-rendered here and proved to be the clip's own rendering by its
//!   planar hash in `truth.jsonl` (`clean_planar16_fnv1a64`). Coverage is
//!   recovered from the 10-bit Y' codes exactly as the generator's own
//!   reprojection check does.
//! - **GPU side**: alpha of the drawn layer, every stripe and arc drawn
//!   white, opacity 1, edge ramp [`EDGE_PX`] = 1 px (the ramp whose
//!   box-sampled area matches pixel-area coverage on an axis-aligned edge).
//! - **Sampling**: the generator's cross-sections (`synth::measure`): about
//!   every 8 px along each marking's image, a pixel row (where the local
//!   tangent is within 45 degrees of vertical) or column, through a window
//!   holding both renderings' coverage of the marking plus two empty pixels
//!   at each end. Windows touched by any other paint of the generator
//!   (another marking or dressing) are left out, as are samples near a
//!   stripe's or partial arc's end, off the raster or beyond the lens's
//!   valid radius (counted per reason).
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
//!   Limit: max 0.1 px over all samples (ACCEPTANCE T-SYNLINE). Arc
//!   samples (card M2-08, ACCEPTANCE §10.3) are in that number and tallied
//!   again on their own; a sport with arcs must produce at least one.
//!
//! Also reported, informational: each side against the analytic edge
//! midpoint, the generator's `unusable_px` and `fallback_px` per sub-suite
//! (from the manifest or `summary.json`), and every exclusion count.
//!
//! **Input forms.** A suite directory (or its `MANIFEST.json`): the files
//! are checked against the manifest first and the result is grouped per
//! sub-suite. A single clip directory (`clip.json` and `truth.jsonl`, no
//! `MANIFEST.json`): the scene is rebuilt from `clip.json`'s preset, seed,
//! frame count and options exactly as `synth` built it, the rebuilt shot
//! must equal the recorded one, every frame's clean-pass hash is checked
//! against `truth.jsonl` as for a suite, and the result is reported under
//! the clip's own id (its directory name). With CI evidence the GPU adapter
//! must be a CPU (software) device, as for `render-check`. Results also go
//! to `eval-synline.json` beside the manifest or inside the clip directory.

use crate::report::context::{Context, ProcessEnv};
use crate::report::{Dataset, EvidenceClass, Metric, Op};
use crate::synth::colour;
use crate::synth::court::FloorKind;
use crate::synth::coverage::{PaintLayer, PaintSource};
use crate::synth::measure::{
    self, Exclusions, FULL_COVERAGE, SAMPLE_SPACING_PX, Section, Stats, WindowMiss,
};
use crate::synth::raster::{self, Scene, Shading, Touch, Window};
#[cfg(test)]
use crate::synth::resolve_preset;
use crate::synth::sheet::{self, Tile};
use crate::synth::shot::{Motion, Options, ShotSpec, SurfaceChoice, frame_time_s};
use crate::synth::suite::{self, Manifest};
use crate::synth::{clean_pass, load_sport, prepare, resolve_preset_with, truth};
use notele_core::camera::CameraModel;
use notele_core::field::{FieldModel, MarkingGeometry};
use notele_core::geometry::SurfacePoint;
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};
use notele_core::sport::SportDefinition;
use notele_render::draw::DrawError;
use notele_render::{DrawItem, FieldGraphicsRenderer, GpuContext, Layer};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};

pub const TEST_ID: &str = "T-SYNLINE";
/// ACCEPTANCE T-SYNLINE: max distance, px.
pub const LIMIT_PX: f64 = notele_render::synline::SYNLINE_LIMIT_PX;
/// Edge ramp of the drawn markings, px.
pub const EDGE_PX: f32 = 1.0;
/// Fewest samples a run must judge (a suite that measures nothing must
/// not pass).
pub const MIN_SAMPLES: u64 = 100;
/// Fewest arc samples a run over a sport with arc markings must judge
/// (card M2-08).
pub const MIN_ARC_SAMPLES: u64 = 1;
pub const RESULTS: &str = "eval-synline.json";

pub mod camera_motion;
pub mod reg;

pub const USAGE: &str = "\
eval camera-motion <synth clip dir | synth motion MANIFEST dir | video file>
                   [--label synthetic|real] [--model-file <file.toml>] [--frame-width-ft <ft>]
                   [--threads <n>] [--out <dir>]
eval synline <SYN-P1 dir | MANIFEST.json | synth clip dir> [--clip <sub-suite/name>]...
             [--threads <n>] [--contact-sheet <file.ppm>]
eval acc-real --hand --venue <venue.toml> --annotations <DIR>
eval zone-plan [--sport <baseball.toml>]
eval ref-light --venue <venue.toml> --pregame <pre-game clip dir> --clip <clip dir> [--step N] [--out <file.json>]
eval confcal --pose registered --venue <venue.toml> --annotations <DIR> [--graphics <file>] [--recording <clip>]
eval reg --venue <venue.toml> [--also-venue <venue.toml>] [--graphics <file>] [--compress none|h264:<Mb/s>[@<clip id part>,...]]...
         [--regenerate] [--full-raster] [--inject <every n>] [--time] [--threads N] [--max-frames N] --out <dir> <suite | clip dir>...
eval fileio [--out <dir>] [--keep]   (needs --features fileio)
eval plane --sport <file> [--preset <name>] [--graphics <file>] [--reduced]";

pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("acc-real") => crate::calibrate::acc_real_main(&args[1..]),
        Some("synline") => synline_main(&args[1..]),
        Some("camera-motion") => camera_motion::main(&args[1..]),
        Some("fileio") => crate::fileio::main(&args[1..]),
        Some("matte") => crate::matte::eval::main(&args[1..]),
        Some("logo") => crate::logo::eval_main(&args[1..]),
        Some("plane") => crate::plane::eval_main(&args[1..]),
        Some("wrong") => crate::fixedgate::wrong_main(&args[1..]),
        Some("still") => crate::fixedgate::still_main(&args[1..]),
        Some("confcal") => crate::fixedgate::confcal_main(&args[1..]),
        // Card MB-04: SPEC §21.4's zone-top table with the real solver.
        Some("zone-plan") => crate::calibrate::plan_check::main(&args[1..]),
        // Card MB-04: reference patches under light and motion (truth motion).
        Some("ref-light") => crate::calibrate::ref_light::main(&args[1..]),
        Some("reg") => reg::main(&args[1..]),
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
    let path = path.ok_or_else(|| format!("eval synline: name the suite or clip\n{USAGE}"))?;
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
    /// marking sample anyway.
    pub frames_undrawable: u64,
    /// Same, but the frame had marking samples: a failure.
    pub frames_undrawable_with_samples: u64,
    pub unusable_px: u64,
    pub fallback_px: u64,
    /// Arc markings only (card M2-08): GPU against generator on the arc
    /// sections, wide; also in `wide`.
    pub arc_wide: Stats,
    /// Arc markings only, thin; also in `thin`.
    pub arc_thin: Stats,
    /// Whether any clip's sport has arc markings (then arc samples are
    /// required and reported).
    pub has_arcs: bool,
}

impl Tally {
    pub fn all(&self) -> Stats {
        let mut s = self.wide;
        s.merge(&self.thin);
        s
    }

    /// Every arc sample, wide and thin.
    pub fn arc_all(&self) -> Stats {
        let mut s = self.arc_wide;
        s.merge(&self.arc_thin);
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
        self.arc_wide.merge(&o.arc_wide);
        self.arc_thin.merge(&o.arc_thin);
        self.has_arcs |= o.has_arcs;
    }
}

/// Integrity problems that make a run fail whatever the numbers.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Integrity {
    /// Suite files that differ from `MANIFEST.json`; for a single clip,
    /// a `clip.json` whose recorded shot differs from the one rebuilt from
    /// its preset, seed and options.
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
/// than `own` that the clean pass draws (the `White` layer: markings). A
/// fill or logo under the marking is not drawn in the clean pass and not
/// by the GPU here, so it cannot change either side (card M2-11: court
/// fills border every lane line, arc and the centre circle).
fn other_paint_touches(scene: &Scene<'_>, touches: &[Touch], pixel: u32, own: usize) -> bool {
    let start = touches.partition_point(|t| t.pixel < pixel);
    touches[start..]
        .iter()
        .take_while(|t| t.pixel == pixel)
        .any(|t| {
            usize::from(t.paint) != own
                && scene
                    .paints
                    .get(usize::from(t.paint))
                    .is_some_and(|p| p.layer == PaintLayer::White)
        })
}

/// Compares the two renderings along one cross-section. `gen_at` and
/// `gpu_at` give coverage at a position along the axis. An arc section
/// (`sec.curved`) is tallied in the totals and in the arc tallies.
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
        let e = ((p - g) * sec.perp).abs();
        t.wide.add(e);
        if sec.curved {
            t.arc_wide.add(e);
        }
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
            let e = ((p - g) * sec.perp).abs();
            t.thin.add(e);
            if sec.curved {
                t.arc_thin.add(e);
            }
        }
        _ => t.excluded.zero_coverage += 1,
    }
}

/// Every stripe and arc marking of the field as a white GPU graphic
/// (opacity 1, edge ramp [`EDGE_PX`]).
fn marking_graphics(scene: &Scene<'_>) -> Vec<Graphic> {
    let white = Style {
        colour: Rgb709 {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        },
        opacity: 1.0,
        texture_through: 0.0,
        edge_px: EDGE_PX,
    };
    scene
        .field
        .markings
        .iter()
        .enumerate()
        .filter_map(|(k, m)| {
            let shape = match &m.geometry {
                MarkingGeometry::Stripe { a, b, width_m } => Shape::Stripe {
                    a: *a,
                    b: *b,
                    width_m: *width_m,
                },
                MarkingGeometry::Arc {
                    centre,
                    radius_m,
                    start_rad,
                    sweep_rad,
                    width_m,
                } => Shape::Arc {
                    centre: *centre,
                    radius_m: *radius_m,
                    start_rad: *start_rad,
                    sweep_rad: *sweep_rad,
                    width_m: *width_m,
                },
                MarkingGeometry::Polygon { .. } => return None,
            };
            Some(Graphic {
                wrong_limit_m: None,
                id: GraphicId(k as u32 + 1),
                anchor: Anchor::Field {
                    surface: notele_core::field::SurfaceRef::Ground,
                    origin: SurfacePoint::new(0.0, 0.0),
                    heading_rad: 0.0,
                },
                plane: Plane::UnderForeground,
                shape,
                style: white,
                taken: true,
                take_fade_frames: 0,
            })
        })
        .collect()
}

/// Whether the field has any arc marking.
fn field_has_arcs(field: &FieldModel) -> bool {
    field
        .markings
        .iter()
        .any(|m| matches!(m.geometry, MarkingGeometry::Arc { .. }))
}

/// The camera of a `truth.jsonl` line: its true mount and PTZ through the
/// clip's optics in use at that time.
fn truth_camera(line: &Value, spec: &ShotSpec, t_s: f64) -> Option<CameraModel> {
    let mount = truth::mount_from_json(&line["mount"])?;
    let ptz = truth::ptz_from_json(&line["ptz"])?;
    CameraModel::from_profile(mount, &spec.optics_at(t_s), ptz)
}

/// One clip to evaluate: a suite clip from its manifest entry, or a lone
/// `synth` clip directory rebuilt from its `clip.json`.
pub(crate) struct Job {
    /// The manifest id (`<sub-suite>/<name>`) or the clip directory's name.
    pub(crate) id: String,
    /// The sub-suite, or the clip id for a lone clip.
    pub(crate) group: String,
    pub(crate) dir: PathBuf,
    pub(crate) spec: ShotSpec,
    pub(crate) field: FieldModel,
    pub(crate) frames: u32,
    /// The sport's wrong-graphic limit (SPEC §8.1), metres.
    pub(crate) wrong_limit_m: f64,
    unusable_px: u64,
    fallback_px: u64,
    /// Problems found before any frame is rendered: files against the
    /// manifest, or the recorded shot against the rebuilt one.
    pub(crate) problems: Vec<String>,
    /// Frames to put on the contact sheet, each with its tile slot.
    sheet: Vec<(u32, usize)>,
}

/// A suite clip from its manifest entry.
pub(crate) fn suite_job(
    m: &Manifest,
    clip: &Value,
    sports: &mut BTreeMap<String, SportDefinition>,
    sheet_frame: Option<(u32, usize)>,
) -> Result<Job, String> {
    let id = clip["id"].as_str().unwrap_or_default().to_owned();
    let dir = m.root.join(clip["dir"].as_str().unwrap_or_default());
    // The suite on disk is the suite of the manifest.
    let problems = suite::verify_clip_files(clip, &dir);
    let d = m.def_of(clip)?;
    // The preset with the clip's `--param` overrides (card M2-14): a
    // parametrised court is rebuilt from them.
    let key = d.sport_key();
    if !sports.contains_key(&key) {
        let (_, path) = resolve_preset_with(d.preset, &d.params_owned())?;
        sports.insert(key.clone(), load_sport(&path)?);
    }
    let built = suite::build(&d, &sports[&key])?;
    Ok(Job {
        id,
        group: clip["sub_suite"].as_str().unwrap_or_default().to_owned(),
        dir,
        spec: built.spec,
        field: built.field,
        frames: d.frames,
        wrong_limit_m: sports[&key].wrong_limit_m(),
        unusable_px: clip["measured"]["unusable_px"].as_u64().unwrap_or(0),
        fallback_px: clip["measured"]["fallback_px"].as_u64().unwrap_or(0),
        problems,
        sheet: sheet_frame.into_iter().collect(),
    })
}

/// The generator options a `clip.json` was made with, read back from the
/// recorded shot: motion, occluder count, surface (a crown's recorded
/// height reproduces the seed-drawn one exactly, because the draw happens
/// whether or not a height was given), noise, blur and shadows.
pub fn options_from_clip(clip: &Value) -> Result<Options, String> {
    let shot = &clip["shot"];
    let bad = |what: &str| format!("clip.json: unreadable {what}");
    let motion = shot["motion"]
        .as_str()
        .and_then(Motion::parse)
        .ok_or_else(|| bad("shot.motion"))?;
    let occluders = shot["occluders"]
        .as_array()
        .map(Vec::len)
        .and_then(|n| u32::try_from(n).ok())
        .ok_or_else(|| bad("shot.occluders"))?;
    let surface = match clip["surface"]["model"].as_str() {
        Some("flat") => SurfaceChoice::Flat,
        Some("crown") => SurfaceChoice::Crown(Some(
            clip["surface"]["crown_height_m"]
                .as_f64()
                .ok_or_else(|| bad("surface.crown_height_m"))?,
        )),
        Some(other) => {
            return Err(format!(
                "clip.json: surface model '{other}' is not one synth generates"
            ));
        }
        None => return Err(bad("surface.model")),
    };
    Ok(Options {
        motion,
        occluders,
        surface,
        noise_sigma_y: shot["noise"]["sigma_y_codes"]
            .as_f64()
            .ok_or_else(|| bad("shot.noise.sigma_y_codes"))?,
        blur: shot["shutter"]["blur"]
            .as_bool()
            .ok_or_else(|| bad("shot.shutter.blur"))?,
        shadows: shot["shadow"]["enabled"]
            .as_bool()
            .ok_or_else(|| bad("shot.shadow.enabled"))?,
        // The court block (card M2-11) names the floor and the gloss level
        // it was generated with; a clip without one is a turf clip.
        floor: match shot["court"]["floor"].as_str() {
            None => FloorKind::Turf,
            Some(s) => FloorKind::parse(s).ok_or_else(|| bad("shot.court.floor"))?,
        },
        gloss: match shot["court"].get("gloss") {
            None => None,
            Some(g) => Some(
                g["gloss"]
                    .as_f64()
                    .ok_or_else(|| bad("shot.court.gloss.gloss"))?,
            ),
        },
    })
}

/// Whether `dir` is a lone `synth` clip directory: `clip.json` and
/// `truth.jsonl` present, no `MANIFEST.json`.
fn is_clip_dir(dir: &Path) -> bool {
    dir.is_dir()
        && dir.join("clip.json").is_file()
        && dir.join("truth.jsonl").is_file()
        && !dir.join(suite::MANIFEST).is_file()
}

/// A lone `synth` clip: the scene rebuilt from `clip.json` exactly as
/// `synth` built it (preset, seed, frames, options). A recorded shot that
/// differs from the rebuilt one (a suite clip edited by its recipe, or a
/// file from another generator version) is an integrity problem.
pub(crate) fn clip_job(dir: &Path, contact_sheet: bool) -> Result<Job, String> {
    let clip_path = dir.join("clip.json");
    let text =
        std::fs::read_to_string(&clip_path).map_err(|e| format!("{}: {e}", clip_path.display()))?;
    let clip: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", clip_path.display()))?;
    if clip["format"].as_str() != Some(truth::FORMAT)
        || clip["format_version"].as_u64() != Some(u64::from(truth::FORMAT_VERSION))
    {
        return Err(format!(
            "{}: not a {} v{} clip",
            clip_path.display(),
            truth::FORMAT,
            truth::FORMAT_VERSION
        ));
    }
    let bad = |what: &str| format!("{}: unreadable {what}", clip_path.display());
    let preset = clip["preset"]["name"]
        .as_str()
        .ok_or_else(|| bad("preset.name"))?;
    let seed = clip["seed"].as_u64().ok_or_else(|| bad("seed"))?;
    let frames = clip["frames"]
        .as_u64()
        .and_then(|f| u32::try_from(f).ok())
        .filter(|f| *f > 0)
        .ok_or_else(|| bad("frames"))?;
    let options = options_from_clip(&clip)?;
    // `--param` overrides recorded by synth (M2-11); older clips have none.
    let params: Vec<(String, String)> = clip["preset"]["params"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|p| {
                    Some((
                        p["name"].as_str()?.to_owned(),
                        p["value"].as_str()?.to_owned(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let (_, path) = resolve_preset_with(preset, &params)?;
    let sport = load_sport(&path)?;
    let (spec, field) = prepare(&sport, seed, frames, &options);
    let mut problems = Vec::new();
    if truth::shot_json(&spec) != clip["shot"] {
        problems.push(format!(
            "{}: the recorded shot differs from the one rebuilt from preset {preset}, seed {seed}, {frames} frames and its options",
            clip_path.display()
        ));
    }
    if clip["preset"]["sport"].as_str() != Some(sport.id()) {
        problems.push(format!(
            "{}: preset.sport {} is not {}",
            clip_path.display(),
            clip["preset"]["sport"],
            sport.id()
        ));
    }
    let id = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "clip".into());
    let summary: Value = std::fs::read_to_string(dir.join("summary.json"))
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or(Value::Null);
    let sheet = if contact_sheet {
        sheet::select_frames(frames)
            .into_iter()
            .enumerate()
            .map(|(slot, f)| (f, slot))
            .collect()
    } else {
        Vec::new()
    };
    Ok(Job {
        id: id.clone(),
        group: id,
        dir: dir.to_path_buf(),
        spec,
        field,
        frames,
        wrong_limit_m: sport.wrong_limit_m(),
        unusable_px: summary["unusable_px"].as_u64().unwrap_or(0),
        fallback_px: summary["fallback_px"].as_u64().unwrap_or(0),
        problems,
        sheet,
    })
}

fn eval_clip(
    gpu: &GpuContext,
    renderer: &mut Option<FieldGraphicsRenderer>,
    job: &Job,
    threads: usize,
    integrity: &mut Integrity,
    log: &mut dyn Write,
) -> Result<(Tally, Vec<(usize, Tile)>), String> {
    let id = &job.id;
    let mut t = Tally {
        clips: 1,
        unusable_px: job.unusable_px,
        fallback_px: job.fallback_px,
        has_arcs: field_has_arcs(&job.field),
        ..Default::default()
    };
    for p in &job.problems {
        let _ = writeln!(log, "eval synline: {p}");
    }
    integrity.file_mismatches += job.problems.len() as u64;

    let spec = &job.spec;
    let scene = Scene::new(spec, &job.field);
    let graphics = marking_graphics(&scene);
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
    let truth_path = job.dir.join("truth.jsonl");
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
    let mut tiles = Vec::new();

    for n in 0..job.frames {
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
                "eval synline: {id} frame {n}: re-rendered clean pass differs from the clip's ({want})"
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
                        "eval synline: {id} frame {n}: GPU has no view region but {} marking samples exist",
                        secs.len()
                    );
                }
                continue;
            }
            Err(e) => return Err(format!("{id} frame {n}: draw: {e}")),
        };
        for (_, slot) in job.sheet.iter().filter(|(f, _)| *f == n) {
            let full = raster::render_frame(&scene, n, Shading::Full, window, threads)?;
            let pic = colour::to_planar(&full.rgb, raster.width, raster.height, None);
            tiles.push((*slot, sheet_tile(&pic, &layer)));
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
                    other_paint_touches(&scene, &clean.touches, (v * w + u) as u32, own)
                },
                &mut t,
            );
        }
    }
    let all = t.all();
    let arcs_note = if t.has_arcs {
        let a = t.arc_all();
        format!(
            "; arcs n={} max {:.4} px rms {:.4} px (wide n={} max {:.4}; thin n={} max {:.4})",
            a.count,
            a.max,
            a.rms(),
            t.arc_wide.count,
            t.arc_wide.max,
            t.arc_thin.count,
            t.arc_thin.max
        )
    } else {
        String::new()
    };
    let _ = writeln!(
        log,
        "eval synline: {id}: {} frames, n={} max {:.4} px rms {:.4} px (wide n={} max {:.4}; thin n={} max {:.4}; mixed {}); other paint {} near end {} off raster {} off radius {}{arcs_note}",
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
    Ok((t, tiles))
}

/// Colour of the GPU-drawn markings on the contact sheet.
const DRAWN_RGB: [f64; 3] = [1.0, 0.1, 0.1];

/// A contact-sheet tile: the generator's full picture of the frame, box
/// filtered to the tile size, with the GPU-drawn stripes and arcs over it
/// in red at 70 % of their alpha.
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
    let mut v = json!({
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
    });
    // Arc tallies appear only where the sport has arcs, so a suite without
    // them reads exactly as before card M2-08.
    if t.has_arcs {
        v["arcs"] = json!({
            "all": stats_json(&t.arc_all()),
            "wide": stats_json(&t.arc_wide),
            "thin": stats_json(&t.arc_thin),
        });
    }
    v
}

/// What `eval synline` was pointed at.
enum Input {
    Suite(Manifest),
    Clip(PathBuf),
}

fn input(path: &Path) -> Result<Input, String> {
    if is_clip_dir(path) {
        return Ok(Input::Clip(path.to_path_buf()));
    }
    suite::load_manifest(path).map(Input::Suite)
}

fn synline_main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let src = input(&a.path)?;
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
    let mut log = std::io::stderr();
    let mut renderer = None;
    let mut integrity = Integrity::default();
    let mut by_group: BTreeMap<String, Tally> = BTreeMap::new();
    let mut clips_json = Vec::new();
    // Suite: one tile per sub-suite, the middle frame of its first clip
    // that shows paint (clips built to show none are skipped). Clip: six
    // evenly spaced frames, as synth's own sheet.
    let mut tiles: Vec<Option<Tile>> = vec![None; sheet::TILES];
    let t0 = std::time::Instant::now();
    let mut run = |job: &Job, tiles: &mut Vec<Option<Tile>>| -> Result<(), String> {
        let (t, got) = eval_clip(
            &gpu,
            &mut renderer,
            job,
            a.threads,
            &mut integrity,
            &mut log,
        )?;
        for (slot, tile) in got {
            if let Some(s) = tiles.get_mut(slot) {
                *s = Some(tile);
            }
        }
        clips_json.push(json!({ "id": job.id, "sub_suite": job.group, "result": tally_json(&t) }));
        by_group.entry(job.group.clone()).or_default().merge(&t);
        Ok(())
    };
    let tile_order: String;
    let (dataset, out, notes_dataset, header) = match &src {
        Input::Suite(m) => {
            let scope = suite::host_scope();
            let same_scope = m.value["host_scope"] == scope;
            let mut sports = BTreeMap::new();
            for clip in m.clips() {
                let id = clip["id"].as_str().unwrap_or_default();
                if !a.clips.is_empty() && !a.clips.iter().any(|c| c == id) {
                    continue;
                }
                let sub = clip["sub_suite"].as_str().unwrap_or_default();
                let slot = m.suite.sub_suites().iter().position(|s| *s == sub);
                let sheet_frame = slot
                    .filter(|k| {
                        a.contact_sheet.is_some()
                            && tiles[*k].is_none()
                            && clip["expect"]["check"] != "NoPaint"
                    })
                    .map(|k| (clip["frames"].as_u64().map_or(0, |f| (f / 2) as u32), k));
                let job = suite_job(m, clip, &mut sports, sheet_frame)?;
                run(&job, &mut tiles)?;
            }
            if by_group.is_empty() {
                return Err("eval synline: no clips matched".into());
            }
            let manifest_sum = suite::file_checksum(&m.path)?.0;
            let set = m.set.as_str();
            let frames: u64 = by_group.values().map(|t| t.frames).sum();
            let clips: u64 = by_group.values().map(|t| t.clips).sum();
            tile_order = m.suite.sub_suites().join(", ");
            (
                Dataset {
                    id: format!("{}-{set}", m.suite.as_str()),
                    checksum: format!("fnv1a64:{manifest_sum:016x}"),
                },
                m.root.join(RESULTS),
                format!(
                    "dataset: {} set {set}, {clips} clips, {frames} frames; manifest host scope {} ({})",
                    m.suite.as_str(),
                    m.value["host_scope"],
                    if same_scope {
                        "this host's"
                    } else {
                        "NOT this host's"
                    }
                ),
                json!({ "suite_set": set, "manifest_fnv1a64": format!("{manifest_sum:016x}") }),
            )
        }
        Input::Clip(dir) => {
            if !a.clips.is_empty() {
                return Err(
                    "eval synline: --clip selects suite clips; a clip directory is one clip".into(),
                );
            }
            let job = clip_job(dir, a.contact_sheet.is_some())?;
            run(&job, &mut tiles)?;
            let clip_sum = suite::file_checksum(&dir.join("clip.json"))?.0;
            tile_order = job
                .sheet
                .iter()
                .map(|(f, _)| f.to_string())
                .collect::<Vec<_>>()
                .join(", ");
            (
                Dataset {
                    id: job.id.clone(),
                    checksum: format!("fnv1a64:{clip_sum:016x}"),
                },
                dir.join(RESULTS),
                format!(
                    "dataset: synth clip {} (sport {}, seed {}, {} frames), rebuilt from clip.json and checked frame by frame against truth.jsonl",
                    job.id, job.field.sport, job.spec.seed, job.frames
                ),
                json!({ "clip": job.id, "clip_json_fnv1a64": format!("{clip_sum:016x}") }),
            )
        }
    };
    let mut total = Tally::default();
    for t in by_group.values() {
        total.merge(t);
    }
    let all = total.all();
    let elapsed = t0.elapsed().as_secs_f64();

    let mut judged = vec![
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
    if total.has_arcs {
        judged.push((
            "arc_samples",
            total.arc_all().count as f64,
            "count",
            Op::Ge,
            MIN_ARC_SAMPLES as f64,
        ));
    }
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
    if total.has_arcs {
        let arcs = total.arc_all();
        info.push(("arc_max".into(), arcs.max, "px"));
        info.push(("arc_rms".into(), arcs.rms(), "px"));
        info.push(("arc_wide_n".into(), total.arc_wide.count as f64, "count"));
        info.push(("arc_wide_max".into(), total.arc_wide.max, "px"));
        info.push(("arc_thin_n".into(), total.arc_thin.count as f64, "count"));
        info.push(("arc_thin_max".into(), total.arc_thin.max, "px"));
    }
    for (sub, t) in &by_group {
        let s = sub.to_ascii_lowercase();
        let tall = t.all();
        info.push((format!("{s}.max"), tall.max, "px"));
        info.push((format!("{s}.rms"), tall.rms(), "px"));
        info.push((format!("{s}.n"), tall.count as f64, "count"));
        info.push((format!("{s}.thin_n"), t.thin.count as f64, "count"));
        info.push((format!("{s}.thin_max"), t.thin.max, "px"));
        info.push((format!("{s}.unusable_px"), t.unusable_px as f64, "count"));
        info.push((format!("{s}.fallback_px"), t.fallback_px as f64, "count"));
        if t.has_arcs {
            let arcs = t.arc_all();
            info.push((format!("{s}.arc_max"), arcs.max, "px"));
            info.push((format!("{s}.arc_rms"), arcs.rms(), "px"));
            info.push((format!("{s}.arc_n"), arcs.count as f64, "count"));
        }
    }
    for (name, value, unit) in &info {
        metrics.push(Metric::info(name, *value, unit));
    }

    let mut notes = vec![
        format!("adapter: {adapter}"),
        notes_dataset,
        "GPU stripes (edge ramp 1 px) vs the generator's clean pass, edge midpoint vs edge midpoint; thin lines (no fully covered pixel on either side) by centroid on both sides, included in max (D-024)".into(),
    ];
    if total.has_arcs {
        notes.push("arc markings drawn as Shape::Arc and sampled every 8 px along the projected centre-line arc (card M2-08); their samples are in max and reported again as arc_*".into());
    }
    if ctx.git.dirty {
        notes.push("working tree differs from the commit".into());
    }
    for v in &violations {
        eprintln!("{TEST_ID}: {v}");
    }
    let arcs_line = if total.has_arcs {
        let arcs = total.arc_all();
        format!(
            "; arcs n {} max {:.4} rms {:.4}",
            arcs.count,
            arcs.max,
            arcs.rms()
        )
    } else {
        String::new()
    };
    match &src {
        Input::Suite(m) => println!(
            "T-SYNLINE: {} set {}: {} clips {} frames: max {:.4} px rms {:.4} px n {} (wide n {} max {:.4}; thin n {} max {:.4}){arcs_line} in {elapsed:.1} s",
            m.suite.as_str(),
            m.set.as_str(),
            total.clips,
            total.frames,
            all.max,
            all.rms(),
            all.count,
            total.wide.count,
            total.wide.max,
            total.thin.count,
            total.thin.max,
        ),
        Input::Clip(_) => println!(
            "T-SYNLINE: clip {}: {} frames: max {:.4} px rms {:.4} px n {} (wide n {} max {:.4}; thin n {} max {:.4}){arcs_line} in {elapsed:.1} s",
            dataset.id,
            total.frames,
            all.max,
            all.rms(),
            all.count,
            total.wide.count,
            total.wide.max,
            total.thin.count,
            total.thin.max,
        ),
    }
    for (sub, t) in &by_group {
        let tall = t.all();
        let arcs = if t.has_arcs {
            let a = t.arc_all();
            format!("; arcs n {} max {:.4}", a.count, a.max)
        } else {
            String::new()
        };
        println!(
            "T-SYNLINE: {sub}: {} clips {} frames: max {:.4} px rms {:.4} px n {}; thin n {} max {:.4}; unusable_px {} fallback_px {}{arcs}",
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
    let mut results = json!({
        "format": "notele-eval-synline",
        "format_version": 1,
        "test": TEST_ID,
        "limit_px": LIMIT_PX,
        "edge_px": EDGE_PX,
        "adapter": adapter,
        "evidence_class": ctx.class.as_str(),
        "integrity": {
            "file_mismatches": integrity.file_mismatches,
            "camera_mismatches": integrity.camera_mismatches,
            "clean_pass_mismatches": integrity.clean_mismatches,
            "truth_problems": integrity.truth_problems,
        },
        "total": tally_json(&total),
        "sub_suites": by_group.iter().map(|(k, v)| (k.clone(), tally_json(v))).collect::<serde_json::Map<_, _>>(),
        "clips": clips_json,
        "elapsed_s_informational": elapsed,
    });
    if let (Some(r), Some(h)) = (results.as_object_mut(), header.as_object()) {
        for (k, v) in h {
            r.insert(k.clone(), v.clone());
        }
    }
    let text = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
    std::fs::write(&out, text + "\n").map_err(|e| format!("{}: {e}", out.display()))?;
    println!("eval synline: results {}", out.display());
    if let Some(p) = &a.contact_sheet {
        sheet::write_ppm(p, &tiles).map_err(|e| format!("{}: {e}", p.display()))?;
        println!(
            "eval synline: contact sheet {} (tiles in order {tile_order})",
            p.display()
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
        assert_eq!(t.arc_wide.count, 0, "a stripe section is not an arc one");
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
        // An arc section lands in the arc tallies as well as the totals.
        let arc = Section { curved: true, ..s };
        let mut t = Tally::default();
        compare_section(&arc, &cam, &gen_at, &shifted, &|_| false, &mut t);
        assert_eq!((t.wide.count, t.arc_wide.count), (1, 1));
        assert_eq!(t.arc_all().max, t.all().max);
        let arc_thin = Section { curved: true, ..s2 };
        compare_section(&arc_thin, &cam, &thin, &thin_shift, &|_| false, &mut t);
        assert_eq!((t.thin.count, t.arc_thin.count), (1, 1));
        let mut merged = Tally::default();
        merged.merge(&t);
        assert_eq!(merged.arc_all().count, 2);
        assert!(!merged.has_arcs);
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

    /// A `clip.json` written by `synth` rebuilds the very shot it records,
    /// for every option synth exposes; a clip edited by a suite recipe does
    /// not.
    #[test]
    fn clip_json_rebuilds_the_recorded_shot() {
        let root = crate::workspace::root().unwrap();
        let sport = load_sport(&crate::synth::SportRef::file(
            root.join("data/sports/toy.toml"),
        ))
        .unwrap();
        for (seed, options) in [
            (3u64, Options::default()),
            (
                11,
                Options {
                    motion: Motion::Static,
                    occluders: 0,
                    surface: SurfaceChoice::Flat,
                    noise_sigma_y: 0.0,
                    blur: false,
                    shadows: false,
                    ..Options::default()
                },
            ),
            (
                12,
                Options {
                    motion: Motion::Whip,
                    occluders: 3,
                    surface: SurfaceChoice::Crown(Some(0.2)),
                    noise_sigma_y: 1.5,
                    blur: true,
                    shadows: true,
                    ..Options::default()
                },
            ),
        ] {
            let (spec, field) = prepare(&sport, seed, 5, &options);
            let scene = Scene::new(&spec, &field);
            let text =
                serde_json::to_string_pretty(&truth::clip_json(&scene, "toy", sport.id(), "fnv"))
                    .unwrap();
            let clip: Value = serde_json::from_str(&text).unwrap();
            let back = options_from_clip(&clip).unwrap();
            // A seed-drawn crown comes back as its drawn height; everything
            // else as given.
            assert_eq!(
                (back.motion, back.occluders),
                (options.motion, options.occluders)
            );
            assert_eq!(back.noise_sigma_y, options.noise_sigma_y);
            assert_eq!((back.blur, back.shadows), (options.blur, options.shadows));
            match (options.surface, back.surface) {
                (SurfaceChoice::Flat, SurfaceChoice::Flat) => {}
                (SurfaceChoice::Crown(_), SurfaceChoice::Crown(Some(_))) => {}
                other => panic!("{other:?}"),
            }
            let (rebuilt, _) = prepare(&sport, seed, 5, &back);
            assert_eq!(rebuilt, spec, "seed {seed}");
            assert_eq!(truth::shot_json(&rebuilt), clip["shot"]);
        }
        // A suite clip has an edited shot: its recorded shot differs.
        let d = suite::clip_defs(suite::Suite::P1, suite::Set::Ci)
            .into_iter()
            .find(|d| d.kind == suite::Kind::MountShift)
            .unwrap();
        let (_, path) = resolve_preset(d.preset).unwrap();
        let s = load_sport(&path).unwrap();
        let built = suite::build(&d, &s).unwrap();
        let scene = Scene::new(&built.spec, &built.field);
        let clip = truth::clip_json(&scene, d.preset, s.id(), "fnv");
        let back = options_from_clip(&clip).unwrap();
        let (rebuilt, _) = prepare(&s, d.seed, d.frames, &back);
        assert_ne!(truth::shot_json(&rebuilt), clip["shot"]);
        assert!(options_from_clip(&json!({ "shot": {} })).is_err());
    }

    #[test]
    fn a_clip_directory_is_told_from_a_suite() {
        let dir = std::env::temp_dir().join(format!("notele-eval-clipdir-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_clip_dir(&dir));
        std::fs::write(dir.join("clip.json"), "{}").unwrap();
        assert!(!is_clip_dir(&dir));
        std::fs::write(dir.join("truth.jsonl"), "").unwrap();
        assert!(is_clip_dir(&dir));
        std::fs::write(dir.join(suite::MANIFEST), "{}").unwrap();
        assert!(!is_clip_dir(&dir));
        // A clip.json of another format is refused, not treated as a suite.
        std::fs::remove_file(dir.join(suite::MANIFEST)).unwrap();
        let err = clip_job(&dir, false).err().unwrap_or_default();
        assert!(err.contains("not a notele-synth"), "{err}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn marking_graphics_cover_stripes_and_arcs() {
        let root = crate::workspace::root().unwrap();
        let sport = load_sport(&crate::synth::SportRef::file(
            root.join("data/sports/toy.toml"),
        ))
        .unwrap();
        let (spec, field) = prepare(&sport, 1, 2, &Options::default());
        let scene = Scene::new(&spec, &field);
        let g = marking_graphics(&scene);
        assert_eq!(g.len(), field.markings.len());
        let arcs = g
            .iter()
            .filter(|g| matches!(g.shape, Shape::Arc { .. }))
            .count();
        assert_eq!(arcs, 2);
        assert!(field_has_arcs(&field));
        let ncaa = load_sport(&crate::synth::SportRef::file(
            root.join("data/sports/ncaa.toml"),
        ))
        .unwrap();
        assert!(!field_has_arcs(
            &ncaa.field_model(notele_core::field::SurfaceModel::Flat, 0)
        ));
    }
}
