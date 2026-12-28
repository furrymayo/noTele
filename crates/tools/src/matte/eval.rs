//! `notele-tools eval matte`: T-MATTE on synthetic clips (docs/ACCEPTANCE.md
//! T-MATTE; docs/DECISIONS.md D-027 item 9).
//!
//! Input: one synthetic clip directory, a directory of clip directories (a
//! sub-suite such as `SYN-P1/SYN-OCCL`), or a suite root with
//! `MANIFEST.json` (then its `SYN-OCCL` clips). Every frame of every clip.
//!
//! Per frame: the frame is read natively and its hash checked against
//! `truth.jsonl`; the exact matte gives the occluder weight `m` per pixel
//! (paintable truth `t = 1 - m`); the **footprint** is the set of pixels
//! whose centre ray through the truth camera meets the surface inside the
//! field extent ([`footprint`]); on hardwood this is intersected with the
//! union of the resolved logo-area bounds grown by 0.5 m. The GPU keyer runs with that footprint as
//! its mask and gives the key `k` per pixel (filtered matte / 65535) and
//! `MatteStats`, which are checked against a CPU recount of the GPU's own
//! matte (exact).
//!
//! Metrics over all footprint pixels of all frames (per clip, total, and
//! the worst frame), `F` = footprint pixel count:
//!
//! - gate: `occluder_painted = Σ m k / F <= 0.005`,
//!   `field_holes = Σ (1 - m)(1 - k) / F <= 0.02`; on courts this sum
//!   excludes nonzero reflection-mask pixels, keeping the same F, and the
//!   reflection-weight hole ratio is reported ungated (provisional, D-050). The old
//!   all-pixel holes and the whole court are reported separately;
//! - effective output on courts (D-059, Caleb's rule (a)): P/H over the frames
//!   with the logo on air gate at the same limits, and footprint availability
//!   gates separately at >= 0.90 per court league (NBA reported only). The
//!   complete-footprint output P/H (suppressed floor counted as holes) is still
//!   reported. Off courts the complete-footprint output P/H keeps gating;
//! - reported: `occluder_painted_of_occluder = Σ m k / Σ m`,
//!   `field_holes_of_field = Σ (1 - m)(1 - k) / Σ (1 - m)`, hard counts on
//!   pure pixels (`m` exactly 0 or 1) with `k >= 0.5` / `k < 0.5`,
//!   `occluder_px = Σ m`, and `occluder_painted` split by the colour of the
//!   nearest occluder body or head (truth occluder states and colours), a
//!   cheap attribution for the known jersey-versus-paint limitation;
//! - the keyer's rough GPU cost per frame (wall time of the keyer
//!   submission, mean and max), not a timing result.
//!
//! Integrity failures fail the run whatever the numbers: a decoded-frame
//! hash differing from the truth, a missing truth or matte file, a size
//! mismatch, an invalid preset, stats that differ from the recount, fewer
//! than one footprint pixel in total. CI evidence needs a software adapter
//! (as `render-check`). Exit 0 pass, 1 fail, 2 usage error.

use super::clip::{OccluderShape, SynthClip};
use super::footprint::{self, Footprint};
use super::regions::{self, RegionRect};
use super::sheet::{self, Tile};
use super::{GpuKeyer, Keyed};
use crate::report::context::{Context, ProcessEnv};
use crate::report::{Dataset, EvidenceClass, Metric, Op};
use crate::synth::colour::Planar;
use crate::synth::hash;
use crate::synth::suite;
use notele_core::camera::{CameraModel, Projection};
use notele_core::geometry::{FieldPoint, ImagePoint};
use notele_matte::reference::recount;
use notele_render::GpuContext;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const TEST_ID: &str = "T-MATTE";
/// ACCEPTANCE T-MATTE: occluder pixels keyed paintable, of footprint pixels.
pub const OCCLUDER_PAINTED_LIMIT: f64 = 0.005;
/// ACCEPTANCE T-MATTE: field pixels keyed foreground, of footprint pixels.
pub const FIELD_HOLES_LIMIT: f64 = 0.02;
/// Provisional reflection-hole reference only, not a gate (D-050, ACCEPTANCE §10.3).
pub const REFLECTION_HOLES_LIMIT: f64 = 0.05;
/// D-059 (Caleb's rule (a)): minimum footprint availability of the effective
/// output per court league; quality is judged on the on-air frames.
pub const AVAILABILITY_LIMIT: f64 = 0.90;
/// Court leagues whose availability is reported, not gated (D-036, D-059).
/// Any other league, including an unrecognised one, is gated.
pub const AVAILABILITY_REPORTED_ONLY: &[&str] = &["nba"];
/// Rows of the contact sheet.
pub const SHEET_FRAMES: usize = 6;
/// Half width of the preview stripe, metres.
pub const STRIPE_HALF_WIDTH_M: f64 = 0.15;
pub const RESULTS: &str = "eval-matte.json";

pub const USAGE: &str = "\
eval matte <clip dir | dir of clip dirs | suite dir or MANIFEST.json> [--preset <file>]
           [--plates <dir> | --venue <file> --shot <name>] [--draw-offset-px <p>]
           [--contact-sheet <file.ppm>] [--threads <n>] [--graphics <file>] [--out <file>]";

struct Args {
    path: PathBuf,
    preset: Option<PathBuf>,
    plates: Option<PathBuf>,
    venue: Option<PathBuf>,
    shot: Option<String>,
    draw_offset_px: f64,
    graphics: Option<PathBuf>,
    out: Option<PathBuf>,
    contact_sheet: Option<PathBuf>,
    threads: usize,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut path = None;
    let mut preset = None;
    let (mut plates, mut venue, mut shot) = (None, None, None);
    let mut draw_offset_px = 0.0;
    let mut graphics = None;
    let mut out = None;
    let mut contact_sheet = None;
    let mut threads = 0usize;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--plates" => {
                plates = Some(PathBuf::from(
                    it.next().ok_or("eval matte: --plates needs a value")?,
                ))
            }
            "--venue" => {
                venue = Some(PathBuf::from(
                    it.next().ok_or("eval matte: --venue needs a value")?,
                ))
            }
            "--shot" => shot = Some(it.next().ok_or("eval matte: --shot needs a value")?.clone()),
            "--draw-offset-px" => {
                let value = it
                    .next()
                    .ok_or("eval matte: --draw-offset-px needs a value")?;
                draw_offset_px = value
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or("eval matte: --draw-offset-px must be finite")?;
            }
            "--graphics" | "--out" => {
                let value = PathBuf::from(
                    it.next()
                        .ok_or_else(|| format!("eval matte: {a} needs a value"))?,
                );
                if a == "--graphics" {
                    graphics = Some(value);
                } else {
                    out = Some(value);
                }
            }
            "--preset" => {
                preset = Some(PathBuf::from(
                    it.next().ok_or("eval matte: --preset needs a value")?,
                ));
            }
            "--contact-sheet" => {
                contact_sheet = Some(PathBuf::from(
                    it.next()
                        .ok_or("eval matte: --contact-sheet needs a value")?,
                ));
            }
            "--threads" => {
                let v = it.next().ok_or("eval matte: --threads needs a value")?;
                threads = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("eval matte: --threads: '{v}' must be >= 1"))?;
            }
            p if !p.starts_with("--") && path.is_none() => path = Some(PathBuf::from(p)),
            other => {
                return Err(format!(
                    "eval matte: unexpected argument '{other}'\n{USAGE}"
                ));
            }
        }
    }
    if venue.is_some() != shot.is_some()
        || venue.is_some() && (plates.is_some() || preset.is_some())
    {
        return Err("eval matte: --venue requires --shot and uses venue preset/plates, not --preset or --plates".into());
    }
    Ok(Args {
        path: path.ok_or_else(|| format!("eval matte: name the clips\n{USAGE}"))?,
        preset,
        plates,
        venue,
        shot,
        draw_offset_px,
        graphics,
        out,
        contact_sheet,
        threads,
    })
}

/// The clip directories an input path names, with the dataset id.
pub fn resolve_clips(path: &Path) -> Result<(Vec<PathBuf>, String, Option<PathBuf>), String> {
    let manifest = if path.is_file() && path.file_name().is_some_and(|n| n == suite::MANIFEST) {
        Some(path.to_path_buf())
    } else if path.is_dir() && path.join(suite::MANIFEST).is_file() {
        Some(path.join(suite::MANIFEST))
    } else {
        None
    };
    if let Some(mp) = manifest {
        let m = suite::load_manifest(&mp)?;
        let subs = m.suite.matte_sub_suites();
        let clips: Vec<PathBuf> = m
            .clips()
            .iter()
            .filter(|c| c["sub_suite"].as_str().is_some_and(|s| subs.contains(&s)))
            .map(|c| m.root.join(c["dir"].as_str().unwrap_or_default()))
            .collect();
        if clips.is_empty() {
            return Err(format!(
                "{}: no {} clips in the manifest",
                mp.display(),
                subs.join("/")
            ));
        }
        return Ok((
            clips,
            format!("{}-{}-{}", m.suite.as_str(), m.set.as_str(), subs.join("+")),
            Some(mp),
        ));
    }
    if !path.is_dir() {
        return Err(format!("{}: not a directory", path.display()));
    }
    if super::clip::is_synth_clip(path) {
        let id = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "clip".into());
        return Ok((vec![path.to_path_buf()], id, None));
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(path)
        .map_err(|e| format!("{}: {e}", path.display()))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir() && super::clip::is_synth_clip(p))
        .collect();
    dirs.sort();
    if dirs.is_empty() {
        return Err(format!(
            "{}: no synthetic clip directory here or below (clip.json with format notele-synth)",
            path.display()
        ));
    }
    let id = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "clips".into());
    Ok((dirs, id, None))
}

/// Sums behind the metrics.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sums {
    pub footprint: u64,
    pub output_painted: f64,
    pub output_holes: f64,
    pub ordinary_floor: f64,
    pub suppressed_frames: u64,
    pub suppressed_footprint: u64,
    /// The same output sums over on-air (verified) frames only: R16 gate
    /// option (a), reported for Caleb's decision, never gated here.
    pub on_air_footprint: u64,
    pub on_air_painted: f64,
    pub on_air_holes: f64,
    pub unplated_footprint_px: u64,
    /// Σ m k.
    pub painted: f64,
    /// Σ (1 - m)(1 - k).
    pub holes: f64,
    /// Old all-pixel Σ (1 - m)(1 - k), including reflections.
    pub holes_incl_reflections: f64,
    /// Σ m.
    pub occluder: f64,
    pub pure_occluder: u64,
    pub pure_occluder_painted: u64,
    pub pure_field: u64,
    pub pure_field_holes: u64,
    /// Σ m k by occluder colour name.
    pub painted_by_colour: BTreeMap<String, f64>,
    pub frames: u64,
    /// Reflection pixels (card M2-14, D-038 d; court clips): over
    /// footprint pixels with a non-zero reflection mask `r` and no
    /// occluder (`m = 0`), `Σ r` and `Σ r (1 - k)` (reflection weight the keyer
    /// classified as occluder) and the hard count of such pixels with
    /// `k < 0.5`. Reflections are floor, so these are holes by cause.
    pub reflection: f64,
    pub reflection_as_occluder: f64,
    pub reflection_px: u64,
    pub reflection_px_as_occluder_hard: u64,
}

impl Sums {
    pub fn merge(&mut self, o: &Sums) {
        self.footprint += o.footprint;
        self.output_painted += o.output_painted;
        self.output_holes += o.output_holes;
        self.ordinary_floor += o.ordinary_floor;
        self.suppressed_frames += o.suppressed_frames;
        self.suppressed_footprint += o.suppressed_footprint;
        self.on_air_footprint += o.on_air_footprint;
        self.on_air_painted += o.on_air_painted;
        self.on_air_holes += o.on_air_holes;
        self.unplated_footprint_px += o.unplated_footprint_px;
        self.painted += o.painted;
        self.holes += o.holes;
        self.holes_incl_reflections += o.holes_incl_reflections;
        self.occluder += o.occluder;
        self.pure_occluder += o.pure_occluder;
        self.pure_occluder_painted += o.pure_occluder_painted;
        self.pure_field += o.pure_field;
        self.pure_field_holes += o.pure_field_holes;
        for (k, v) in &o.painted_by_colour {
            *self.painted_by_colour.entry(k.clone()).or_default() += v;
        }
        self.frames += o.frames;
        self.reflection += o.reflection;
        self.reflection_as_occluder += o.reflection_as_occluder;
        self.reflection_px += o.reflection_px;
        self.reflection_px_as_occluder_hard += o.reflection_px_as_occluder_hard;
    }

    /// `Σ r (1 - k) / Σ r`: the share of reflection weight keyed as occluder
    /// (0 when there is no reflection).
    pub fn reflection_as_occluder_of_reflection(&self) -> f64 {
        ratio(self.reflection_as_occluder, self.reflection)
    }

    pub fn occluder_painted(&self) -> f64 {
        ratio(self.painted, self.footprint as f64)
    }

    pub fn field_holes(&self) -> f64 {
        ratio(self.holes, self.footprint as f64)
    }

    pub fn occluder_painted_of_occluder(&self) -> f64 {
        ratio(self.painted, self.occluder)
    }

    pub fn field_holes_of_field(&self) -> f64 {
        ratio(self.holes, self.footprint as f64 - self.occluder)
    }
}

fn ratio(a: f64, b: f64) -> f64 {
    if b > 0.0 { a / b } else { 0.0 }
}

/// Integrity counters; any non-zero one fails the run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Integrity {
    pub hash_mismatches: u64,
    pub missing_files: u64,
    pub size_mismatches: u64,
    pub stats_mismatches: u64,
    pub preset_invalid: u64,
    pub plate_invalid: u64,
    pub plate_missing_in_view: u64,
    pub frames_unreadable: u64,
}

impl Integrity {
    pub fn total(&self) -> u64 {
        self.hash_mismatches
            + self.missing_files
            + self.size_mismatches
            + self.stats_mismatches
            + self.preset_invalid
            + self.plate_invalid
            + self.plate_missing_in_view
            + self.frames_unreadable
    }
}

/// The worst frame of a clip by one metric.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Worst {
    pub frame: u32,
    pub value: f64,
}

/// An occluder in the image: body axis `a` (base) to `b` (shoulder) with
/// radius `r_px`, head centre `h` with `hr_px`.
struct ImageOccluder {
    a: ImagePoint,
    b: ImagePoint,
    r_px: f64,
    h: ImagePoint,
    hr_px: f64,
    body: [f64; 3],
    head: [f64; 3],
}

fn project_occluders(
    cam: &CameraModel,
    shapes: &[OccluderShape],
    states: &Value,
) -> Vec<ImageOccluder> {
    let Some(states) = states.as_array() else {
        return Vec::new();
    };
    let f = cam.pose.ptz.focal_px;
    let mut out = Vec::new();
    for s in states {
        let Some(id) = s["id"].as_u64() else { continue };
        let Some(shape) = shapes.iter().find(|o| o.id == id) else {
            continue;
        };
        let b = &s["base"];
        let (Some(x), Some(y), Some(z)) = (b["x_m"].as_f64(), b["y_m"].as_f64(), b["z_m"].as_f64())
        else {
            continue;
        };
        let base = FieldPoint::new(x, y, z);
        let shoulder = FieldPoint::new(x, y, z + shape.shoulder_height_m);
        let head = FieldPoint::new(x, y, z + shape.shoulder_height_m + shape.head_radius_m);
        let (Some(pa), Some(pb), Some(ph)) =
            (cam.project(base), cam.project(shoulder), cam.project(head))
        else {
            continue;
        };
        let depth = cam.field_to_camera(shoulder).z.max(1e-3);
        out.push(ImageOccluder {
            a: pa,
            b: pb,
            r_px: shape.body_radius_m * f / depth,
            h: ph,
            hr_px: shape.head_radius_m * f / depth,
            body: shape.body_rgb,
            head: shape.head_rgb,
        });
    }
    out
}

fn point_segment_distance(p: ImagePoint, a: ImagePoint, b: ImagePoint) -> f64 {
    let (dx, dy) = (b.u - a.u, b.v - a.v);
    let l2 = dx * dx + dy * dy;
    let t = if l2 > 0.0 {
        (((p.u - a.u) * dx + (p.v - a.v) * dy) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.u - (a.u + t * dx)).hypot(p.v - (a.v + t * dy))
}

/// A rough colour name for an R'G'B' triple (the generator's palette of
/// occluder colours plus skin tones), for the attribution report.
pub fn colour_name(rgb: [f64; 3]) -> &'static str {
    const NAMED: &[(&str, [f64; 3])] = &[
        ("white", [0.95, 0.95, 0.95]),
        ("black", [0.08, 0.08, 0.08]),
        ("red", [0.85, 0.1, 0.1]),
        ("orange", [1.0, 0.5, 0.0]),
        ("yellow", [0.95, 0.8, 0.1]),
        ("green", [0.05, 0.6, 0.3]),
        ("blue", [0.1, 0.2, 0.8]),
        ("purple", [0.5, 0.05, 0.5]),
        ("skin-light", [0.95, 0.8, 0.7]),
        ("skin-mid", [0.85, 0.65, 0.5]),
        ("skin-dark", [0.55, 0.35, 0.22]),
    ];
    NAMED
        .iter()
        .min_by(|a, b| {
            let d = |c: [f64; 3]| {
                (c[0] - rgb[0]).powi(2) + (c[1] - rgb[1]).powi(2) + (c[2] - rgb[2]).powi(2)
            };
            d(a.1).total_cmp(&d(b.1))
        })
        .map_or("other", |n| n.0)
}

/// The colour of the nearest occluder part to pixel `p`, if any.
fn attribute(p: ImagePoint, occs: &[ImageOccluder]) -> Option<&'static str> {
    let mut best: Option<(f64, &'static str)> = None;
    for o in occs {
        let dh = p.distance(o.h) - o.hr_px;
        let db = point_segment_distance(p, o.a, o.b) - o.r_px;
        let (d, c) = if dh < db {
            (dh, colour_name(o.head))
        } else {
            (db, colour_name(o.body))
        };
        if best.is_none_or(|(bd, _)| d < bd) {
            best = Some((d, c));
        }
    }
    // Beyond a generous margin the pixel is not near any occluder (motion
    // blur smears the matte a little past the body).
    best.filter(|(d, _)| *d < 40.0).map(|(_, c)| c)
}

/// Accumulates one frame's sums over the footprint.
fn accumulate(
    sums: &mut Sums,
    fp: &Footprint,
    truth: &[u16],
    matte: &[u16],
    cam: &CameraModel,
    occs: &[ImageOccluder],
    reflection: Option<&[u16]>,
) -> (f64, f64) {
    let w = fp.width as usize;
    let mut painted = 0.0;
    let mut holes = 0.0;
    let mut holes_incl_reflections = 0.0;
    let mut f = 0u64;
    for (i, inside) in fp.mask.iter().enumerate() {
        if *inside == 0 {
            continue;
        }
        f += 1;
        let m = f64::from(truth[i]) / 65535.0;
        let k = f64::from(matte[i]) / 65535.0;
        let mk = m * k;
        let hole = (1.0 - m) * (1.0 - k);
        painted += mk;
        holes_incl_reflections += hole;
        if reflection.is_none_or(|r| r[i] == 0) {
            holes += hole;
        }
        sums.occluder += m;
        if truth[i] == 65535 {
            sums.pure_occluder += 1;
            if matte[i] >= 32768 {
                sums.pure_occluder_painted += 1;
            }
        } else if truth[i] == 0 {
            sums.pure_field += 1;
            if matte[i] < 32768 {
                sums.pure_field_holes += 1;
            }
        }
        if mk > 0.0 {
            let p = ImagePoint::new((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
            let name = attribute(p, occs).unwrap_or("unattributed");
            *sums.painted_by_colour.entry(name.to_owned()).or_default() += mk;
        }
        // Reflection pixels (floor, D-038 d) the keyer called occluder.
        if let Some(r) = reflection
            && r[i] > 0
            && truth[i] == 0
        {
            let r = f64::from(r[i]) / 65535.0;
            sums.reflection += r;
            sums.reflection_as_occluder += r * (1.0 - k);
            sums.reflection_px += 1;
            if matte[i] < 32768 {
                sums.reflection_px_as_occluder_hard += 1;
            }
        }
    }
    let _ = cam;
    sums.footprint += f;
    sums.painted += painted;
    sums.holes += holes;
    sums.holes_incl_reflections += holes_incl_reflections;
    sums.frames += 1;
    (ratio(painted, f as f64), ratio(holes, f as f64))
}

fn accumulate_output(
    sums: &mut Sums,
    fp: &Footprint,
    truth: &[u16],
    matte: &[u16],
    reflection: Option<&[u16]>,
    confidence: f32,
) {
    let verified = confidence == 1.0;
    if !verified {
        sums.suppressed_frames += 1;
        sums.suppressed_footprint += fp.mask.iter().filter(|m| **m != 0).count() as u64;
    }
    for (i, inside) in fp.mask.iter().enumerate() {
        if *inside == 0 {
            continue;
        }
        let m = f64::from(truth[i]) / 65535.0;
        let k = if verified {
            f64::from(matte[i]) / 65535.0
        } else {
            0.0
        };
        sums.output_painted += m * k;
        let ordinary = reflection.is_none_or(|r| r[i] == 0);
        if ordinary {
            sums.ordinary_floor += 1.0 - m;
            sums.output_holes += (1.0 - m) * (1.0 - k);
        }
        if verified {
            sums.on_air_footprint += 1;
            sums.on_air_painted += m * k;
            if ordinary {
                sums.on_air_holes += (1.0 - m) * (1.0 - k);
            }
        }
    }
}

/// One clip's results.
pub struct ClipResult {
    pub id: String,
    /// The unfiltered field footprint, informational on court clips.
    pub field: Option<Sums>,
    pub regions: Option<Vec<RegionRect>>,
    pub sums: Sums,
    pub worst_painted: Worst,
    pub worst_holes: Worst,
    pub gpu_ms: Vec<f64>,
    pub plate_stats: Option<Value>,
    pub preset: Value,
    /// League of a court clip from its own `clip.json` (D-059); `None` on turf.
    pub court: Option<String>,
}

/// The league of a court clip from the preset name in its own `clip.json`
/// (`bb-ncaa` -> `ncaa`), independent of any `--preset` override; `None` on
/// turf. A missing name gives `unknown`, which is gated (D-059).
fn court_league(clip: &Value) -> Option<String> {
    if clip["shot"]["court"].is_null() {
        return None;
    }
    let name = clip["preset"]["name"].as_str().unwrap_or("");
    let league = name.rsplit('-').next().unwrap_or("").to_ascii_lowercase();
    Some(if league.is_empty() {
        "unknown".into()
    } else {
        league
    })
}

/// Footprint availability of the effective output per court league:
/// (available px, footprint px) over the complete denominator.
fn availability_by_court<'a>(
    clips: impl IntoIterator<Item = (&'a str, &'a Sums)>,
) -> BTreeMap<String, (u64, u64)> {
    let mut by = BTreeMap::new();
    for (court, s) in clips {
        let e = by.entry(court.to_string()).or_insert((0u64, 0u64));
        e.0 += s.footprint - s.suppressed_footprint;
        e.1 += s.footprint;
    }
    by
}

/// A judged gate: name, value, unit, comparison, limit.
type JudgedGate = (String, f64, &'static str, Op, f64);

/// D-059 (Caleb's rule (a)) effective-output gates on court runs: P/H over
/// on-air frames at the unchanged limits, and availability >= 0.90 for every
/// league not reported-only. Both are gates; neither alone is a pass.
fn court_output_gates(total: &Sums, by_court: &BTreeMap<String, (u64, u64)>) -> Vec<JudgedGate> {
    let mut gates = vec![
        (
            "output_on_air_occluder_painted".to_string(),
            ratio(total.on_air_painted, total.on_air_footprint as f64),
            "ratio",
            Op::Le,
            OCCLUDER_PAINTED_LIMIT,
        ),
        (
            "output_on_air_field_holes".to_string(),
            ratio(total.on_air_holes, total.on_air_footprint as f64),
            "ratio",
            Op::Le,
            FIELD_HOLES_LIMIT,
        ),
    ];
    for (court, (available, footprint)) in by_court {
        if AVAILABILITY_REPORTED_ONLY.contains(&court.as_str()) || *footprint == 0 {
            continue;
        }
        gates.push((
            format!("output_availability.{court}"),
            ratio(*available as f64, *footprint as f64),
            "ratio",
            Op::Ge,
            AVAILABILITY_LIMIT,
        ));
    }
    gates
}

/// Which frames of a clip go on the contact sheet.
fn sheet_frames(frames: u32, count: usize) -> Vec<u32> {
    (0..count)
        .map(|k| {
            (((k as f64 + 0.5) * f64::from(frames) / count as f64).floor() as u32)
                .min(frames.saturating_sub(1))
        })
        .collect()
}

fn sheet_row(planar: &Planar, keyed: &Keyed, truth: &[u16], fp: &Footprint) -> Vec<Tile> {
    let (w, h) = (planar.width as usize, planar.height as usize);
    let stripe = match sheet::stripe_position(fp) {
        Some(x0) => sheet::field_stripe(fp, x0, STRIPE_HALF_WIDTH_M),
        None => vec![0.0; w * h],
    };
    vec![
        sheet::picture_tile(planar),
        sheet::matte_tile(&keyed.matte, w, h),
        sheet::stripe_tile(planar, &keyed.output_matte(), &stripe),
        sheet::error_tile(planar, &keyed.matte, truth, &fp.mask),
    ]
}

pub(crate) fn clip_regions(
    clip: &Value,
    graphics: &Path,
) -> Result<Option<Vec<RegionRect>>, String> {
    if clip["shot"]["court"].is_null() {
        return Ok(None);
    }
    if clip["shot"]["court"]["floor"] != "hardwood" {
        return Err("clip.json: shot.court.floor must be hardwood".into());
    }
    let preset = clip["preset"]["name"]
        .as_str()
        .ok_or("clip.json: preset.name missing")?;
    let params = clip["preset"]["params"]
        .as_array()
        .ok_or("clip.json: preset.params missing")?
        .iter()
        .map(|p| {
            Ok((
                p["name"]
                    .as_str()
                    .ok_or("clip.json: preset.params.name must be a string")?
                    .to_owned(),
                p["value"]
                    .as_str()
                    .ok_or("clip.json: preset.params.value must be a string")?
                    .to_owned(),
            ))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let (_, reference) = crate::synth::resolve_preset_with(preset, &params)?;
    let sport = crate::synth::load_sport(&reference)?;
    Ok(Some(regions::plate_regions(graphics, &sport)?))
}

fn default_clip_preset(clip: &Value) -> Result<PathBuf, String> {
    if clip["shot"]["court"].is_null() {
        return super::default_preset_path();
    }
    let name = clip["preset"]["name"]
        .as_str()
        .ok_or("clip.json: missing preset.name")?;
    let id = name
        .strip_prefix("bb-")
        .filter(|s| notele_matte::palette::is_slug(s))
        .ok_or("clip.json: invalid court preset.name")?;
    Ok(crate::workspace::root()?.join(format!("data/keyer/syn-bb-{id}.toml")))
}

fn selected_preset(dir: &Path, args: &Args) -> Result<PathBuf, String> {
    if let Some(path) = &args.venue {
        let evidence = crate::calibrate::evidence::EvidenceSet::open(path, Path::new("."))?;
        return crate::plate::live::venue_preset(path, &evidence);
    }
    if let Some(path) = &args.preset {
        return Ok(path.clone());
    }
    let path = dir.join("clip.json");
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let clip = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    default_clip_preset(&clip)
}

struct Prepared {
    session: Option<crate::plate::live::Session>,
    fixed: Option<CameraModel>,
    surface: Option<notele_core::field::SurfaceModel>,
}

fn prepare_plates(
    dir: &Path,
    regions: Option<&[RegionRect]>,
    preset: &notele_matte::KeyerPreset,
    args: &Args,
) -> Result<Prepared, String> {
    let mut prepared = Prepared {
        session: None,
        fixed: None,
        surface: None,
    };
    if preset.difference.is_none() {
        return Ok(prepared);
    }
    let regions = regions.ok_or("difference presets require court area regions")?;
    if let Some(path) = &args.venue {
        let evidence = crate::calibrate::evidence::EvidenceSet::open(path, Path::new("."))?;
        let shot = args.shot.as_deref().ok_or("venue needs --shot")?;
        prepared.fixed = Some(evidence.fixed_camera_for_shot(shot)?);
        prepared.surface = Some(evidence.venue.surface.clone());
        let session = crate::plate::live::Session::from_venue(path, &evidence, shot, preset)?;
        if !session.matches_regions(regions) {
            return Err("venue plates differ from resolved graphic regions".into());
        }
        prepared.session = Some(session);
    } else {
        let root = args.plates.as_deref().ok_or(
            "court [difference] preset requires --plates (missing plates are an integrity failure)",
        )?;
        let id = dir.file_name().ok_or("clip has no id")?;
        let mut target = root.to_path_buf();
        if let Some(sub) = dir.parent().and_then(Path::file_name)
            && sub.to_string_lossy().starts_with("SYN-")
        {
            target.push(sub);
        }
        target.push(id);
        prepared.session = Some(crate::plate::live::Session::from_dir(
            &target, regions, preset,
        )?);
    }
    Ok(prepared)
}

fn check_plate_coverage(
    fp: &Footprint,
    regions: &[RegionRect],
    captured: &[RegionRect],
    integrity: &mut Integrity,
) {
    for region in regions {
        if captured.iter().any(|r| r.graphic_id == region.graphic_id) {
            continue;
        }
        if fp.mask.iter().zip(&fp.field_xy).any(|(m, xy)| {
            *m != 0
                && (region.region[0]..=region.region[1]).contains(&f64::from(xy[0]))
                && (region.region[2]..=region.region[3]).contains(&f64::from(xy[1]))
        }) {
            integrity.plate_missing_in_view += 1;
        }
    }
}

fn eval_clip(
    dir: &Path,
    keyer: &mut GpuKeyer,
    settings: (&Args, &Path),
    sheet_at: &[u32],
    integrity: &mut Integrity,
    rows: &mut Vec<Vec<Tile>>,
) -> Result<ClipResult, String> {
    let id = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut clip = match SynthClip::open(dir) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("eval matte: {id}: {e}");
            integrity.missing_files += 1;
            return Ok(ClipResult {
                id,
                field: None,
                regions: None,
                sums: Sums::default(),
                worst_painted: Worst::default(),
                worst_holes: Worst::default(),
                gpu_ms: Vec::new(),
                plate_stats: None,
                preset: Value::Null,
                court: None,
            });
        }
    };
    let (args, graphics) = settings;
    let threads = args.threads;
    let regions = clip_regions(&clip.clip, graphics)?;
    let mut prepared = prepare_plates(dir, regions.as_deref(), &keyer.preset, args)?;
    let mut field = regions.as_ref().map(|_| Sums::default());
    let mut sums = Sums::default();
    let mut worst_painted = Worst::default();
    let mut worst_holes = Worst::default();
    let mut gpu_ms = Vec::with_capacity(clip.frames as usize);
    for n in 0..clip.frames {
        let line = match clip.truth(n) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("eval matte: {id} frame {n}: {e}");
                integrity.missing_files += 1;
                continue;
            }
        };
        let (planar, hash_ok) = match clip.read_frame(n, &line) {
            Ok(r) => r,
            Err(e) => {
                eprintln!("eval matte: {id} frame {n}: {e}");
                integrity.frames_unreadable += 1;
                continue;
            }
        };
        if !hash_ok {
            eprintln!(
                "eval matte: {id} frame {n}: hash mismatch (decoded frame differs from truth.jsonl)"
            );
            integrity.hash_mismatches += 1;
            continue;
        }
        let truth = match clip.matte(n) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("eval matte: {id} frame {n}: {e}");
                if e.contains("is ") && e.contains("the picture is") {
                    integrity.size_mismatches += 1;
                } else {
                    integrity.missing_files += 1;
                }
                continue;
            }
        };
        let Some(cam) = clip.camera(&line) else {
            eprintln!("eval matte: {id} frame {n}: truth line has no usable camera");
            integrity.missing_files += 1;
            continue;
        };
        if cam.raster.width != planar.width || cam.raster.height != planar.height {
            eprintln!("eval matte: {id} frame {n}: camera raster differs from the picture");
            integrity.size_mismatches += 1;
            continue;
        }
        let fp = footprint::footprint_regions(
            &cam,
            &clip.surface,
            &clip.extent,
            regions.as_deref(),
            threads,
        );
        let keyed = if let Some(session) = &mut prepared.session {
            check_plate_coverage(
                &fp,
                regions.as_deref().unwrap_or(&[]),
                &session.regions(),
                integrity,
            );
            let mut draw_view = prepared.fixed.as_ref().unwrap_or(&cam).clone();
            draw_view.pose.ptz.pan_rad += args.draw_offset_px / draw_view.pose.ptz.focal_px;
            let keyed = session.key(
                keyer,
                &planar,
                Some(&fp.mask),
                u64::from(n),
                &draw_view,
                prepared.surface.as_ref().unwrap_or(&clip.surface),
            )?;
            let valid = session.drawn_validity();
            sums.unplated_footprint_px += fp
                .mask
                .iter()
                .enumerate()
                .filter(|(i, m)| **m != 0 && valid.get(*i).copied().unwrap_or(0) == 0)
                .count() as u64;
            keyed
        } else {
            keyer.key(&planar, Some(&fp.mask), u64::from(n))?
        };
        let cpu = recount(&keyed.matte, Some(&fp.mask));
        if cpu != keyed.counts {
            eprintln!(
                "eval matte: {id} frame {n}: GPU stats {:?} differ from the CPU recount {:?}",
                keyed.counts, cpu
            );
            integrity.stats_mismatches += 1;
        }
        let occs = project_occluders(&cam, &clip.occluders, &line["occluders"]);
        // The reflection mask of a court clip (D-038 d): a missing or
        // misshapen file is an integrity failure, not a skip.
        let reflection = if regions.is_some() {
            let read = if clip.has_reflection() {
                clip.reflection(n)
            } else {
                Err("court clip is missing its reflection directory".into())
            };
            match read {
                Ok(r) => Some(r),
                Err(e) => {
                    eprintln!("eval matte: {id} frame {n}: {e}");
                    integrity.missing_files += 1;
                    continue;
                }
            }
        } else {
            None
        };
        let (fp_painted, fp_holes) = accumulate(
            &mut sums,
            &fp,
            &truth,
            &keyed.matte,
            &cam,
            &occs,
            reflection.as_deref(),
        );
        accumulate_output(
            &mut sums,
            &fp,
            &truth,
            &keyed.matte,
            reflection.as_deref(),
            keyed.lighting_confidence,
        );
        if let Some(field) = &mut field {
            let full = footprint::footprint(&cam, &clip.surface, &clip.extent, threads);
            accumulate(
                field,
                &full,
                &truth,
                &keyed.matte,
                &cam,
                &occs,
                reflection.as_deref(),
            );
            accumulate_output(
                field,
                &full,
                &truth,
                &keyed.matte,
                reflection.as_deref(),
                keyed.lighting_confidence,
            );
        }
        if fp_painted > worst_painted.value || n == 0 {
            worst_painted = Worst {
                frame: n,
                value: fp_painted,
            };
        }
        if fp_holes > worst_holes.value || n == 0 {
            worst_holes = Worst {
                frame: n,
                value: fp_holes,
            };
        }
        if keyed.gpu_ms.is_finite() {
            gpu_ms.push(keyed.gpu_ms);
        }
        if sheet_at.contains(&n) {
            rows.push(sheet_row(&planar, &keyed, &truth, &fp));
            let reflection_weight: f64 = fp
                .mask
                .iter()
                .enumerate()
                .filter(|(i, m)| **m != 0 && truth[*i] == 0)
                .map(|(i, _)| {
                    reflection
                        .as_ref()
                        .map_or(0.0, |r| f64::from(r[i]) / 65535.0)
                })
                .sum();
            let player_logo_px = fp
                .mask
                .iter()
                .enumerate()
                .filter(|(i, m)| {
                    let [x, y] = fp.field_xy[*i].map(f64::from);
                    **m != 0
                        && truth[*i] > 0
                        && regions.as_ref().is_some_and(|rs| {
                            rs.iter().any(|r| {
                                (r.graphic[0]..=r.graphic[1]).contains(&x)
                                    && (r.graphic[2]..=r.graphic[3]).contains(&y)
                            })
                        })
                })
                .count();
            eprintln!(
                "CONTACT_ROW {}",
                json!({"clip":id,"frame":n,"reflection_weight":reflection_weight,"player_logo_px":player_logo_px})
            );
        }
        if n % 30 == 29 || n + 1 == clip.frames {
            eprintln!(
                "eval matte: {id}: frame {}/{}: footprint {} px, occluder_painted {:.5}, field_holes {:.5}, keyer {:.2} ms",
                n + 1,
                clip.frames,
                fp.count,
                sums.occluder_painted(),
                sums.field_holes(),
                keyed.gpu_ms
            );
        }
    }
    Ok(ClipResult {
        id,
        field,
        regions,
        sums,
        worst_painted,
        worst_holes,
        gpu_ms,
        plate_stats: prepared.session.as_ref().map(|p| p.stats.json()),
        preset: Value::Null,
        court: court_league(&clip.clip),
    })
}

fn mean_max(v: &[f64]) -> (f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0);
    }
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    let max = v.iter().copied().fold(0.0, f64::max);
    (mean, max)
}

fn sums_json(
    s: &Sums,
    worst_painted: Option<Worst>,
    worst_holes: Option<Worst>,
    court: bool,
) -> Value {
    let by_colour: serde_json::Map<String, Value> = s
        .painted_by_colour
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                json!({
                    "sum_mk": v,
                    "of_footprint": ratio(*v, s.footprint as f64),
                    "of_occluder_painted": ratio(*v, s.painted),
                }),
            )
        })
        .collect();
    let mut result = json!({
        "frames": s.frames,
        "footprint_px": s.footprint,
        "output": {
            "occluder_painted": ratio(s.output_painted, s.footprint as f64),
            "field_holes": ratio(s.output_holes, s.footprint as f64),
            "suppressed_frames": s.suppressed_frames,
            "suppressed_footprint_px": s.suppressed_footprint,
            "available_footprint_fraction": ratio((s.footprint - s.suppressed_footprint) as f64, s.footprint as f64),
            "ordinary_floor_weight": s.ordinary_floor,
            "ordinary_floor_fraction": ratio(s.ordinary_floor, s.footprint as f64),
            "denominator": "same complete footprint as raw; suppressed frames are not dropped",
            "on_air": {
                "occluder_painted": ratio(s.on_air_painted, s.on_air_footprint as f64),
                "field_holes": ratio(s.on_air_holes, s.on_air_footprint as f64),
                "footprint_px": s.on_air_footprint,
                "rule": "D-059 rule (a): P/H over frames with the logo on air; gated on court runs together with availability >= 0.90 per league (NBA reported)",
            },
        },
        "unplated_footprint_px": s.unplated_footprint_px,
        "unplated_footprint_fraction": ratio(s.unplated_footprint_px as f64, s.footprint as f64),
        "occluder_px": s.occluder,
        "occluder_painted": s.occluder_painted(),
        "field_holes": s.field_holes(),
        "occluder_painted_of_occluder": s.occluder_painted_of_occluder(),
        "field_holes_of_field": s.field_holes_of_field(),
        "pure_occluder_px": s.pure_occluder,
        "pure_occluder_px_painted_hard": s.pure_occluder_painted,
        "pure_field_px": s.pure_field,
        "pure_field_px_holes_hard": s.pure_field_holes,
        "occluder_painted_by_colour": by_colour,
        "reflection": {
            "px": s.reflection_px,
            "weight": s.reflection,
            "as_occluder": s.reflection_as_occluder,
            "as_occluder_of_reflection": s.reflection_as_occluder_of_reflection(),
            "px_as_occluder_hard": s.reflection_px_as_occluder_hard,
        },
        "worst_frame_occluder_painted": worst_painted.map(|w| json!({ "frame": w.frame, "value": w.value })),
        "worst_frame_field_holes": worst_holes.map(|w| json!({ "frame": w.frame, "value": w.value })),
    });
    if court {
        result["field_holes_incl_reflections"] =
            json!(ratio(s.holes_incl_reflections, s.footprint as f64));
    } else if let Some(object) = result.as_object_mut() {
        object.remove("reflection");
    }
    result
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let (dirs, dataset_id, manifest) = resolve_clips(&a.path)?;
    let preset_path = selected_preset(dirs.first().ok_or("eval matte: no clips")?, &a)?;
    let graphics = match &a.graphics {
        Some(path) => path.clone(),
        None => crate::workspace::root()?.join(regions::DEFAULT_GRAPHICS),
    };
    let ctx = Context::from_env(&ProcessEnv)?;
    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let adapter = gpu.describe();
    println!("eval matte: adapter {adapter}");
    let mut violations = Vec::new();
    if ctx.class == EvidenceClass::Ci && !gpu.is_software() {
        violations.push(format!(
            "CI evidence needs the software rasterizer, got {adapter}"
        ));
    }
    let mut integrity = Integrity::default();
    let preset = match super::load_preset(&preset_path) {
        Ok(p) => Some(p),
        Err(e) => {
            eprintln!("eval matte: {e}");
            integrity.preset_invalid = 1;
            None
        }
    };
    let preset_sum = std::fs::read(&preset_path)
        .map(|b| format!("{:016x}", hash::fnv1a64(&b)))
        .unwrap_or_else(|_| "missing".into());
    let t0 = std::time::Instant::now();
    let mut clips = Vec::new();
    let mut rows: Vec<Vec<Tile>> = Vec::new();
    let mut total = Sums::default();
    let mut all_ms = Vec::new();
    if let Some(preset) = preset {
        println!(
            "eval matte: preset {} (name {}, revision {}, {} include, {} exclude, fnv1a64 {preset_sum})",
            preset_path.display(),
            preset.name,
            preset.revision,
            preset.include.len(),
            preset.exclude.len()
        );
        let mut keyer = GpuKeyer::new(gpu, preset);
        let per_clip = if a.contact_sheet.is_some() {
            SHEET_FRAMES.div_ceil(dirs.len().max(1))
        } else {
            0
        };
        for (ci, dir) in dirs.iter().enumerate() {
            let selected = selected_preset(dir, &a)?;
            let preset = match super::load_preset(&selected) {
                Ok(preset) => preset,
                Err(e) => {
                    eprintln!("eval matte: {}: {e}", dir.display());
                    integrity.preset_invalid += 1;
                    continue;
                }
            };
            keyer.set_preset(preset)?;
            let preset_info = json!({ "path": selected.to_string_lossy(), "sha256": crate::fileio::sha256(&selected)?, "name": keyer.preset.name, "revision": keyer.preset.revision });
            let remaining = SHEET_FRAMES.saturating_sub(rows.len());
            let take = per_clip.min(remaining);
            let frames = SynthClip::open(dir).map(|c| c.frames).unwrap_or(0);
            let at = sheet_frames(frames, take);
            let mut r = match eval_clip(
                dir,
                &mut keyer,
                (&a, &graphics),
                &at,
                &mut integrity,
                &mut rows,
            ) {
                Ok(result) => result,
                Err(e) => {
                    eprintln!("eval matte: {}: integrity failure: {e}", dir.display());
                    integrity.plate_invalid += 1;
                    continue;
                }
            };
            r.preset = preset_info;
            if let Some(stats) = &r.plate_stats {
                println!("PlateStats: {}: {stats}", r.id);
            }
            let (mean, max) = mean_max(&r.gpu_ms);
            println!(
                "T-MATTE: {} ({}/{}): {} frames, footprint {} px, occluder_px {:.1}: occluder_painted {:.5} (of occluder {:.4}), field_holes {:.5} (of field {:.4}); hard: {} of {} pure occluder px painted, {} of {} pure field px holes; worst frame painted {} ({:.5}) holes {} ({:.5}); keyer {:.2} ms mean {:.2} max (rough)",
                r.id,
                ci + 1,
                dirs.len(),
                r.sums.frames,
                r.sums.footprint,
                r.sums.occluder,
                r.sums.occluder_painted(),
                r.sums.occluder_painted_of_occluder(),
                r.sums.field_holes(),
                r.sums.field_holes_of_field(),
                r.sums.pure_occluder_painted,
                r.sums.pure_occluder,
                r.sums.pure_field_holes,
                r.sums.pure_field,
                r.worst_painted.frame,
                r.worst_painted.value,
                r.worst_holes.frame,
                r.worst_holes.value,
                mean,
                max
            );
            total.merge(&r.sums);
            all_ms.extend_from_slice(&r.gpu_ms);
            clips.push(r);
        }
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let (gpu_mean, gpu_max) = mean_max(&all_ms);

    let has_court = clips.iter().any(|c| c.regions.is_some());
    let mut field_total = Sums::default();
    for field in clips.iter().filter_map(|c| c.field.as_ref()) {
        field_total.merge(field);
    }
    let complete_output = [
        (
            "output_occluder_painted",
            ratio(total.output_painted, total.footprint as f64),
            "ratio",
            Op::Le,
            OCCLUDER_PAINTED_LIMIT,
        ),
        (
            "output_field_holes",
            ratio(total.output_holes, total.footprint as f64),
            "ratio",
            Op::Le,
            FIELD_HOLES_LIMIT,
        ),
    ];
    let by_court = availability_by_court(
        clips
            .iter()
            .filter_map(|c| c.court.as_deref().map(|court| (court, &c.sums))),
    );
    // D-059: on courts rule (a) gates the effective output; the
    // complete-footprint figures stay reported (info) so the change is visible.
    let mut judged: Vec<JudgedGate> = if has_court {
        court_output_gates(&total, &by_court)
    } else {
        complete_output
            .iter()
            .map(|(n, v, u, o, l)| (n.to_string(), *v, *u, *o, *l))
            .collect()
    };
    let base = vec![
        (
            "occluder_painted",
            total.occluder_painted(),
            "ratio",
            Op::Le,
            OCCLUDER_PAINTED_LIMIT,
        ),
        (
            "field_holes",
            total.field_holes(),
            "ratio",
            Op::Le,
            FIELD_HOLES_LIMIT,
        ),
        ("footprint_px", total.footprint as f64, "count", Op::Ge, 1.0),
        (
            "hash_mismatches",
            integrity.hash_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "missing_files",
            integrity.missing_files as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "size_mismatches",
            integrity.size_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "stats_mismatches",
            integrity.stats_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "frames_unreadable",
            integrity.frames_unreadable as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "plate_invalid",
            integrity.plate_invalid as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "plate_missing_in_view",
            integrity.plate_missing_in_view as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "preset_invalid",
            integrity.preset_invalid as f64,
            "count",
            Op::Eq,
            0.0,
        ),
    ];
    judged.extend(
        base.into_iter()
            .map(|(n, v, u, o, l)| (n.to_string(), v, u, o, l)),
    );
    let mut metrics = Vec::new();
    if has_court {
        let support_min = clips
            .iter()
            .filter(|c| c.regions.is_some())
            .map(|c| ratio(c.sums.ordinary_floor, c.sums.footprint as f64))
            .fold(f64::INFINITY, f64::min);
        judged.push((
            "ordinary_floor_fraction_min".to_string(),
            support_min,
            "ratio",
            Op::Ge,
            0.10,
        ));
        metrics.push(reflection_metric(&total));
    }
    for (name, value, unit, op, limit) in judged {
        if !op.holds(value, limit) {
            violations.push(format!(
                "{name} = {value:e} {unit} fails {} {limit:e}",
                op.as_str()
            ));
        }
        metrics.push(Metric::judged(&name, value, unit, op, limit));
    }
    let mut info: Vec<(String, f64, &str)> = Vec::new();
    if has_court {
        for (name, value, unit, _, _) in complete_output {
            info.push((name.into(), value, unit));
        }
        for (court, (available, footprint)) in &by_court {
            if AVAILABILITY_REPORTED_ONLY.contains(&court.as_str()) {
                info.push((
                    format!("output_availability.{court}"),
                    ratio(*available as f64, *footprint as f64),
                    "ratio",
                ));
            }
        }
    }
    info.extend(vec![
        (
            "suppressed_frames".into(),
            total.suppressed_frames as f64,
            "count",
        ),
        (
            "suppressed_footprint_px".into(),
            total.suppressed_footprint as f64,
            "count",
        ),
        (
            "unplated_footprint_px".into(),
            total.unplated_footprint_px as f64,
            "count",
        ),
        (
            "unplated_footprint_fraction".into(),
            ratio(total.unplated_footprint_px as f64, total.footprint as f64),
            "ratio",
        ),
        (
            "occluder_painted_of_occluder".into(),
            total.occluder_painted_of_occluder(),
            "ratio",
        ),
        (
            "field_holes_of_field".into(),
            total.field_holes_of_field(),
            "ratio",
        ),
        ("occluder_px".into(), total.occluder, "px"),
        (
            "pure_occluder_px".into(),
            total.pure_occluder as f64,
            "count",
        ),
        (
            "pure_occluder_px_painted_hard".into(),
            total.pure_occluder_painted as f64,
            "count",
        ),
        ("pure_field_px".into(), total.pure_field as f64, "count"),
        (
            "pure_field_px_holes_hard".into(),
            total.pure_field_holes as f64,
            "count",
        ),
        ("clips".into(), clips.len() as f64, "count"),
        ("frames".into(), total.frames as f64, "count"),
        (
            "keyer_gpu_ms_mean_not_a_timing_result".into(),
            gpu_mean,
            "ms",
        ),
        ("keyer_gpu_ms_max_not_a_timing_result".into(), gpu_max, "ms"),
        // Reflection cause figures on court clips; the ratio is explicitly
        // reported separately, ungated and provisional under D-050.
        ("reflection_px".into(), total.reflection_px as f64, "count"),
        ("reflection_weight".into(), total.reflection, "px"),
        (
            "reflection_as_occluder".into(),
            total.reflection_as_occluder,
            "px",
        ),
        (
            "reflection_as_occluder_of_reflection".into(),
            total.reflection_as_occluder_of_reflection(),
            "ratio",
        ),
        (
            "reflection_px_as_occluder_hard".into(),
            total.reflection_px_as_occluder_hard as f64,
            "count",
        ),
    ]);
    // Reflection totals are meaningful only on hardwood; the ratio is
    // already reported above, never emitted a second time.
    info.retain(|(name, _, _)| {
        !name.starts_with("reflection_")
            || (has_court && name != "reflection_as_occluder_of_reflection")
    });
    if has_court {
        info.push((
            "field_holes_incl_reflections".into(),
            ratio(total.holes_incl_reflections, total.footprint as f64),
            "ratio",
        ));
    }
    for (name, v) in &total.painted_by_colour {
        info.push((
            format!("occluder_painted_by_colour.{name}"),
            ratio(*v, total.footprint as f64),
            "ratio",
        ));
    }
    for c in &clips {
        let s = c.id.to_ascii_lowercase();
        info.push((
            format!("{s}.occluder_painted"),
            c.sums.occluder_painted(),
            "ratio",
        ));
        info.push((format!("{s}.field_holes"), c.sums.field_holes(), "ratio"));
        info.push((
            format!("{s}.output_occluder_painted"),
            ratio(c.sums.output_painted, c.sums.footprint as f64),
            "ratio",
        ));
        info.push((
            format!("{s}.output_field_holes"),
            ratio(c.sums.output_holes, c.sums.footprint as f64),
            "ratio",
        ));
        info.push((
            format!("{s}.suppressed_frames"),
            c.sums.suppressed_frames as f64,
            "count",
        ));
        info.push((
            format!("{s}.occluder_painted_of_occluder"),
            c.sums.occluder_painted_of_occluder(),
            "ratio",
        ));
        info.push((
            format!("{s}.field_holes_of_field"),
            c.sums.field_holes_of_field(),
            "ratio",
        ));
        info.push((
            format!("{s}.footprint_px"),
            c.sums.footprint as f64,
            "count",
        ));
        if c.regions.is_some() {
            info.push((
                format!("{s}.field_holes_incl_reflections"),
                ratio(c.sums.holes_incl_reflections, c.sums.footprint as f64),
                "ratio",
            ));
            info.push((
                format!("{s}.reflection_px"),
                c.sums.reflection_px as f64,
                "count",
            ));
            info.push((
                format!("{s}.reflection_as_occluder_of_reflection"),
                c.sums.reflection_as_occluder_of_reflection(),
                "ratio",
            ));
            info.push((
                format!("{s}.reflection_px_as_occluder_hard"),
                c.sums.reflection_px_as_occluder_hard as f64,
                "count",
            ));
        }
        info.push((
            format!("{s}.worst_frame_occluder_painted"),
            c.worst_painted.value,
            "ratio",
        ));
        info.push((
            format!("{s}.worst_frame_field_holes"),
            c.worst_holes.value,
            "ratio",
        ));
    }
    for (name, value, unit) in &info {
        metrics.push(Metric::info(name, *value, unit));
    }
    let checksum = match &manifest {
        Some(mp) => format!("fnv1a64:{:016x}", suite::file_checksum(mp)?.0),
        None => {
            let mut h = 0xCBF2_9CE4_8422_2325_u64;
            for d in &dirs {
                if let Ok(b) = std::fs::read(d.join("clip.json")) {
                    h = hash::fnv1a64_continue(h, &b);
                }
            }
            format!("fnv1a64:{h:016x}")
        }
    };
    let mut notes = vec![
        format!("adapter: {adapter}"),
        format!("preset: {} fnv1a64 {preset_sum}", preset_path.display()),
        "footprint = pixels whose centre ray through the truth camera meets the surface inside the field extent; m = truth occluder weight, k = GPU filtered key; occluder_painted = sum(m k) / F, field_holes = sum((1-m)(1-k)) / F (D-027)".into(),
        "keyer_gpu_ms is the wall time of the keyer submission (lookup + median + stats), upload and readback excluded: a rough cost, not a timing result".into(),
        "Raw P/H gate at unchanged limits; unverified lighting suppresses output immediately. Courts (D-059, rule (a)): effective-output P/H over on-air frames gate at the same limits, and footprint availability over the complete denominator gates at >=0.90 per league (NBA reported); the complete-footprint output P/H (suppressed ordinary floor counted as holes) is reported. Off courts the complete-footprint output P/H gates. Every court row needs ordinary floor support >=0.10.".into(),
    ];
    if ctx.git.dirty {
        notes.push("working tree differs from the commit".into());
    }
    for v in &violations {
        eprintln!("{TEST_ID}: {v}");
    }
    println!(
        "T-MATTE: {dataset_id}: {} clips {} frames, footprint {} px, occluder_px {:.1}: occluder_painted {:.5} (limit {OCCLUDER_PAINTED_LIMIT}; of occluder {:.4}), field_holes {:.5} (limit {FIELD_HOLES_LIMIT}; of field {:.4}); hard: {} of {} pure occluder px painted, {} of {} pure field px holes; integrity failures {}; keyer {:.2} ms mean {:.2} max (rough, not a timing result); {elapsed:.1} s",
        clips.len(),
        total.frames,
        total.footprint,
        total.occluder,
        total.occluder_painted(),
        total.occluder_painted_of_occluder(),
        total.field_holes(),
        total.field_holes_of_field(),
        total.pure_occluder_painted,
        total.pure_occluder,
        total.pure_field_holes,
        total.pure_field,
        integrity.total(),
        gpu_mean,
        gpu_max
    );
    if has_court {
        println!(
            "T-MATTE: {dataset_id}: reflection (floor, D-038 d): {} px with a reflection mask, {} of them keyed occluder (hard); reflection weight {:.1} px of which keyed occluder {:.1} px ({:.4}); reported (ungated, provisional, D-050); provisional reference {REFLECTION_HOLES_LIMIT}",
            total.reflection_px,
            total.reflection_px_as_occluder_hard,
            total.reflection,
            total.reflection_as_occluder,
            total.reflection_as_occluder_of_reflection()
        );
        println!(
            "T-MATTE: {dataset_id}: output (D-059 rule a): on-air occluder_painted {:.5}, field_holes {:.5} over {} on-air px; availability {}; complete-footprint (reported) occluder_painted {:.5}, field_holes {:.5}",
            ratio(total.on_air_painted, total.on_air_footprint as f64),
            ratio(total.on_air_holes, total.on_air_footprint as f64),
            total.on_air_footprint,
            by_court
                .iter()
                .map(|(c, (a, f))| format!(
                    "{c} {:.4}{}",
                    ratio(*a as f64, *f as f64),
                    if AVAILABILITY_REPORTED_ONLY.contains(&c.as_str()) {
                        " (reported)"
                    } else {
                        ""
                    }
                ))
                .collect::<Vec<_>>()
                .join(", "),
            ratio(total.output_painted, total.footprint as f64),
            ratio(total.output_holes, total.footprint as f64),
        );
    }
    if !total.painted_by_colour.is_empty() {
        let mut parts: Vec<(f64, String)> = total
            .painted_by_colour
            .iter()
            .map(|(k, v)| {
                (
                    *v,
                    format!(
                        "{k} {:.5} ({:.0} %)",
                        ratio(*v, total.footprint as f64),
                        100.0 * ratio(*v, total.painted)
                    ),
                )
            })
            .collect();
        parts.sort_by(|a, b| b.0.total_cmp(&a.0));
        println!(
            "T-MATTE: occluder_painted by nearest occluder colour (of footprint px; share of occluder_painted): {}",
            parts
                .into_iter()
                .map(|p| p.1)
                .collect::<Vec<_>>()
                .join(", ")
        );
    }
    let limits =
        json!({ "occluder_painted": OCCLUDER_PAINTED_LIMIT, "field_holes": FIELD_HOLES_LIMIT });
    if has_court {
        notes.push("court footprint intersects the field with the union of resolved area bounds + 0.5 m; field_holes excludes nonzero reflection-mask pixels, with F unchanged; field_holes_incl_reflections retains the old sum; reflection_as_occluder_of_reflection is reported (ungated, provisional, D-050); ungated: provisional pending real clips (D-050)".into());
    }
    let results = json!({
        "format": "notele-eval-matte",
        "format_version": 1,
        "test": TEST_ID,
        "limits": limits,
        "gate_rule": if has_court {
            json!({
                "rule": "D-059 rule (a): raw P/H; output P/H over on-air frames; availability per league (complete denominator)",
                "availability_limit": AVAILABILITY_LIMIT,
                "availability_reported_only": AVAILABILITY_REPORTED_ONLY,
                "availability_by_court": by_court.iter().map(|(c, (a, f))| (c.clone(), json!({
                    "available_footprint_px": a,
                    "footprint_px": f,
                    "availability": ratio(*a as f64, *f as f64),
                    "gated": !AVAILABILITY_REPORTED_ONLY.contains(&c.as_str()),
                }))).collect::<serde_json::Map<String, Value>>(),
            })
        } else {
            json!({ "rule": "raw and complete-footprint output P/H" })
        },
        "adapter": adapter,
        "evidence_class": ctx.class.as_str(),
        "dataset": { "id": dataset_id, "checksum": checksum },
        "draw_offset_px": a.draw_offset_px,
        "plate_draw_view": if a.venue.is_some() { "venue-fixed" } else { "truth" },
        "preset": { "path": preset_path.to_string_lossy(), "fnv1a64": preset_sum },
        "integrity": {
            "hash_mismatches": integrity.hash_mismatches,
            "missing_files": integrity.missing_files,
            "size_mismatches": integrity.size_mismatches,
            "stats_mismatches": integrity.stats_mismatches,
            "frames_unreadable": integrity.frames_unreadable,
            "preset_invalid": integrity.preset_invalid,
            "plate_invalid": integrity.plate_invalid,
            "plate_missing_in_view": integrity.plate_missing_in_view,
        },
        "total": sums_json(&total, None, None, has_court),
        "whole_field_court_only": if has_court { sums_json(&field_total, None, None, true) } else { Value::Null },
        "clips": clips.iter().map(|c| json!({
            "id": c.id,
            "preset": c.preset,
            "plate_stats": c.plate_stats,
            "footprint": if c.regions.is_some() { "court-regions" } else { "field" },
            "regions": c.regions.as_ref().map(|rs| rs.iter().map(|r| json!({ "graphic_id": r.graphic_id, "graphic": r.graphic, "region": r.region })).collect::<Vec<_>>()).unwrap_or_default(),
            "whole_field": c.field.as_ref().map(|s| sums_json(s, None, None, true)),
            "result": sums_json(&c.sums, Some(c.worst_painted), Some(c.worst_holes), c.regions.is_some()),
            "keyer_gpu_ms_not_a_timing_result": { "mean": mean_max(&c.gpu_ms).0, "max": mean_max(&c.gpu_ms).1 },
        })).collect::<Vec<_>>(),
        "keyer_gpu_ms_not_a_timing_result": { "mean": gpu_mean, "max": gpu_max },
        "elapsed_s_informational": elapsed,
    });
    let out_dir = if a.path.is_dir() {
        a.path.clone()
    } else {
        a.path
            .parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    };
    let out = a.out.unwrap_or_else(|| out_dir.join(RESULTS));
    let text = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
    std::fs::write(&out, text + "\n").map_err(|e| format!("{}: {e}", out.display()))?;
    println!("eval matte: results {}", out.display());
    if let Some(p) = &a.contact_sheet {
        sheet::write_ppm(p, &rows, 4).map_err(|e| format!("{}: {e}", p.display()))?;
        println!(
            "eval matte: contact sheet {} ({} rows: picture | keyer matte | magenta stripe under the matte | error map red = occluder painted, blue = field hole)",
            p.display(),
            rows.len()
        );
    }
    let dataset = Dataset {
        id: dataset_id,
        checksum,
    };
    let report = ctx.report(TEST_ID, Some(dataset), metrics, notes)?;
    Ok(ctx.finish(&report)? && violations.is_empty())
}

fn reflection_metric(total: &Sums) -> Metric {
    Metric::info(
        "reflection_as_occluder_of_reflection",
        total.reflection_as_occluder_of_reflection(),
        "ratio",
    )
}

#[cfg(test)]
#[path = "reset_sweep_tests.rs"]
mod reset_sweep_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppressed_frames_keep_full_denominators_and_cannot_become_a_matte_pass() {
        let fp = Footprint {
            width: 4,
            height: 1,
            mask: vec![1; 4],
            field_xy: vec![[0.0; 2]; 4],
            count: 4,
        };
        let cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(1),
        );
        let truth = [65535, 0, 0, 0];
        let reflection = [0, 0, 0, 65535];
        let matte = [0, 65535, 65535, 0];
        let mut sums = Sums::default();
        for confidence in [1.0, 0.0] {
            accumulate(&mut sums, &fp, &truth, &matte, &cam, &[], Some(&reflection));
            accumulate_output(
                &mut sums,
                &fp,
                &truth,
                &matte,
                Some(&reflection),
                confidence,
            );
        }
        assert_eq!(sums.frames, 2);
        assert_eq!(sums.footprint, 8);
        assert_eq!(sums.field_holes(), 0.0, "raw key alone would pass");
        assert_eq!(sums.output_holes / sums.footprint as f64, 0.25);
        assert!(sums.output_holes / sums.footprint as f64 > FIELD_HOLES_LIMIT);
        assert_eq!(sums.suppressed_frames, 1);
        assert_eq!(sums.suppressed_footprint, 4);
        assert_eq!(sums.ordinary_floor, 4.0);
        // D-059 rule (a): the on-air sums cover the verified frame alone and
        // do not change the complete-footprint output figures above.
        assert_eq!(sums.on_air_footprint, 4);
        assert_eq!(sums.on_air_holes, 0.0);
        assert_eq!(sums.on_air_painted, 0.0);
        let mut merged = Sums::default();
        merged.merge(&sums);
        assert_eq!(merged, sums);
    }

    /// Names of the gates that fail.
    fn failing(gates: &[JudgedGate]) -> Vec<String> {
        gates
            .iter()
            .filter(|(_, v, _, op, l)| !op.holds(*v, *l))
            .map(|g| g.0.clone())
            .collect()
    }

    /// A clip's output sums: `footprint` px, of which `suppressed` px in
    /// suppressed frames, and on-air P/H sums over the rest.
    fn output_sums(footprint: u64, suppressed: u64, painted: f64, holes: f64) -> Sums {
        Sums {
            footprint,
            suppressed_footprint: suppressed,
            on_air_footprint: footprint - suppressed,
            on_air_painted: painted,
            on_air_holes: holes,
            ..Sums::default()
        }
    }

    fn rule_a(clips: &[(&str, Sums)]) -> Vec<String> {
        let mut total = Sums::default();
        for (_, s) in clips {
            total.merge(s);
        }
        let by = availability_by_court(clips.iter().map(|(c, s)| (*c, s)));
        failing(&court_output_gates(&total, &by))
    }

    #[test]
    fn rule_a_needs_both_on_air_quality_and_availability() {
        // D-059: a run that suppresses its way to a clean on-air P/H fails on
        // availability; a run that is always up but dirty fails on quality.
        let suppressing = [("ncaa", output_sums(1000, 1000, 0.0, 0.0))];
        assert_eq!(rule_a(&suppressing), ["output_availability.ncaa"]);
        let dirty = [("ncaa", output_sums(1000, 0, 6.0, 25.0))];
        assert_eq!(
            rule_a(&dirty),
            [
                "output_on_air_occluder_painted",
                "output_on_air_field_holes"
            ]
        );
        let good = [
            ("ncaa", output_sums(1000, 100, 4.0, 15.0)),
            ("nfhs", output_sums(1000, 99, 0.0, 0.0)),
        ];
        assert!(rule_a(&good).is_empty());
        // Just under 0.90 fails; availability is per league, not pooled.
        let short = [
            ("ncaa", output_sums(1000, 0, 0.0, 0.0)),
            ("nfhs", output_sums(1000, 101, 0.0, 0.0)),
        ];
        assert_eq!(rule_a(&short), ["output_availability.nfhs"]);
    }

    #[test]
    fn rule_a_reports_nba_availability_and_gates_unknown_leagues() {
        let nba_off = [
            ("nba", output_sums(1000, 1000, 0.0, 0.0)),
            ("ncaa", output_sums(1000, 0, 0.0, 0.0)),
        ];
        assert!(rule_a(&nba_off).is_empty(), "NBA is reported only");
        let unknown = [("unknown", output_sums(1000, 500, 0.0, 0.0))];
        assert_eq!(rule_a(&unknown), ["output_availability.unknown"]);
        // Suppressed footprint is part of the on-air quality denominator
        // nowhere, and part of the availability denominator always.
        let by = availability_by_court([("ncaa", &output_sums(10, 4, 0.0, 0.0))]);
        assert_eq!(by["ncaa"], (6, 10));
    }

    #[test]
    fn court_league_comes_from_the_clip_not_the_preset_override() {
        let court = |name: Value| json!({ "shot": { "court": { "floor": "hardwood" } }, "preset": { "name": name } });
        assert_eq!(
            court_league(&court(json!("bb-ncaa"))).as_deref(),
            Some("ncaa")
        );
        assert_eq!(
            court_league(&court(json!("bb-NFHS"))).as_deref(),
            Some("nfhs")
        );
        assert_eq!(
            court_league(&court(json!("bb-nba"))).as_deref(),
            Some("nba")
        );
        assert_eq!(
            court_league(&court(Value::Null)).as_deref(),
            Some("unknown")
        );
        assert_eq!(court_league(&json!({ "shot": { "court": null } })), None);
    }

    #[test]
    fn court_reflection_is_a_reported_ratio_without_a_gate() {
        let sums = Sums {
            footprint: 100,
            reflection: 10.0,
            reflection_as_occluder: 9.0,
            ..Sums::default()
        };
        let r = reflection_metric(&sums);
        assert_eq!(r.name, "reflection_as_occluder_of_reflection");
        assert_eq!(r.unit, "ratio");
        assert_eq!(r.value, 0.9);
        assert_eq!(r.threshold, None);
        assert_eq!(r.pass(), None);
        assert_eq!(OCCLUDER_PAINTED_LIMIT, 0.005);
        assert_eq!(FIELD_HOLES_LIMIT, 0.02);
    }

    #[test]
    fn missing_in_view_plate_is_judged_and_unplated_pixels_are_information() {
        let regions = vec![RegionRect {
            graphic_id: 1,
            graphic: [-1.0, 1.0, -1.0, 1.0],
            region: [-1.5, 1.5, -1.5, 1.5],
        }];
        let mut fp = Footprint {
            width: 3,
            height: 1,
            mask: vec![1, 1, 0],
            field_xy: vec![[0.0, 0.0], [1.2, 0.0], [9.0, 9.0]],
            count: 2,
        };
        let mut integrity = Integrity::default();
        check_plate_coverage(&fp, &regions, &[], &mut integrity);
        assert_eq!(integrity.plate_missing_in_view, 1);
        assert_eq!(integrity.total(), 1);
        fp.mask.fill(0);
        check_plate_coverage(&fp, &regions, &[], &mut integrity);
        assert_eq!(integrity.plate_missing_in_view, 1);
        let mut sums = Sums {
            footprint: 2,
            unplated_footprint_px: 1,
            ..Sums::default()
        };
        let report = sums_json(&sums, None, None, true);
        assert_eq!(report["unplated_footprint_px"], 1);
        assert_eq!(report["unplated_footprint_fraction"], 0.5);
        let other = sums.clone();
        sums.merge(&other);
        assert_eq!(sums.unplated_footprint_px, 2);
    }

    #[test]
    fn court_ci_captures_before_eval_and_verifies_matte_sub_run() {
        let script = std::fs::read_to_string(
            crate::workspace::root()
                .unwrap()
                .join("scripts/ci-local.sh"),
        )
        .unwrap();
        let twins = script.find("tools_release synth plates").unwrap();
        let capture = script.find("tools_release plate capture --truth").unwrap();
        let eval = script.find("--plates \"$bb_plates/plates\"").unwrap();
        let verify = script
            .find("--run \"$NOTELE_RUN.bb-matte\" --only T-MATTE")
            .unwrap();
        assert!(twins < capture && capture < eval && eval < verify);
        assert!(!script.contains("failed as expected before M2-15"));
    }

    #[test]
    #[ignore = "explicit fresh tuning empty-floor clip via NOTELE_TUNING_CLIP; not acceptance evidence"]
    fn diag_tuning_palette_rectangles() {
        use notele_core::field::{MarkingGeometry, Surface};
        use notele_core::geometry::SurfacePoint;
        use notele_matte::frame::{FrameView, PlanarFrame};
        use notele_matte::sampler::{Rect, sample_rect};
        let dir = PathBuf::from(std::env::var("NOTELE_TUNING_CLIP").unwrap());
        let mut clip = SynthClip::open(&dir).unwrap();
        assert_eq!(clip.clip["empty_floor"], true);
        assert!(
            clip.clip["seed"].as_u64().unwrap() >= 4101,
            "never sample acceptance clips"
        );
        let truth = clip.truth(0).unwrap();
        let cam = clip.camera(&truth).unwrap();
        let (picture, hash_ok) = clip.read_frame(0, &truth).unwrap();
        assert!(hash_ok);
        let frame = FrameView::Planar16(PlanarFrame {
            width: picture.width,
            height: picture.height,
            y: &picture.y,
            cb: &picture.cb,
            cr: &picture.cr,
        });
        let rs = clip_regions(
            &clip.clip,
            &crate::workspace::root()
                .unwrap()
                .join(regions::DEFAULT_GRAPHICS),
        )
        .unwrap()
        .unwrap();
        // Reuse the same core-projected footprint, including surface height.
        // Every sampled pixel is outside the expanded image-logo regions.
        let fp = footprint::footprint(&cam, &clip.surface, &clip.extent, 0);
        let permitted = |x: u32, y: u32| {
            let i = (y * picture.width + x) as usize;
            let [sx, sy] = fp.field_xy[i];
            fp.mask[i] != 0
                && !rs.iter().any(|r| {
                    (r.region[0]..=r.region[1]).contains(&f64::from(sx))
                        && (r.region[2]..=r.region[3]).contains(&f64::from(sy))
                })
        };
        let show = |kind: &str, rect: Rect, number: usize| {
            let entry = sample_rect(&frame, rect, 24.0, kind, "floor").unwrap();
            eprintln!(
                "tuning_rect {}",
                json!({ "clip": dir, "frame": 0, "rect": [rect.x, rect.y, rect.w, rect.h], "kind": kind, "number": number, "group": "floor", "centre": [entry.centre.y, entry.centre.cb, entry.centre.cr], "inner": entry.inner, "outer": entry.outer })
            );
        };
        let mut bins = BTreeMap::<[u16; 3], (usize, Rect)>::new();
        assert!(picture.width >= 4 && picture.height >= 4);
        for y in (0..picture.height - 3).step_by(16) {
            for x in (0..picture.width - 3).step_by(16) {
                if !(y..y + 4).all(|v| (x..x + 4).all(|u| permitted(u, v))) {
                    continue;
                }
                let rect = Rect { x, y, w: 4, h: 4 };
                let entry = sample_rect(&frame, rect, 24.0, "floor", "floor").unwrap();
                if entry.inner.iter().any(|v| *v > 24.0) {
                    continue;
                }
                let c = entry.centre;
                bins.entry([c.y / 16, c.cb / 16, c.cr / 16])
                    .and_modify(|v| v.0 += 1)
                    .or_insert((1, rect));
            }
        }
        let mut material: Vec<_> = bins.into_iter().collect();
        material.sort_by(|a, b| b.1.0.cmp(&a.1.0).then(a.0.cmp(&b.0)));
        assert!(!material.is_empty());
        for (n, (_, (_, rect))) in material.into_iter().take(5).enumerate() {
            show("material", rect, n);
        }
        let mut lines = Vec::new();
        for geometry in tuning_stripes(clip.clip["field"]["markings"].as_array().unwrap()) {
            if let MarkingGeometry::Stripe { a, b, .. } = geometry {
                let surface = SurfacePoint::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0);
                if let Some(pixel) = cam.project(clip.surface.point(surface)) {
                    let (x, y) = ((pixel.u - 0.5).round(), (pixel.v - 0.5).round());
                    if x < 0.0
                        || y < 0.0
                        || x >= f64::from(picture.width)
                        || y >= f64::from(picture.height)
                    {
                        continue;
                    }
                    let (x, y) = (x as u32, y as u32);
                    if permitted(x, y) {
                        let rect = Rect { x, y, w: 1, h: 1 };
                        let entry = sample_rect(&frame, rect, 24.0, "line", "floor").unwrap();
                        lines.push((entry.centre.y, x, y, rect));
                    }
                }
            }
        }
        lines.sort_by_key(|(luma, x, y, _)| (std::cmp::Reverse(*luma), *x, *y));
        assert!(!lines.is_empty());
        for (n, (_, _, _, rect)) in lines.into_iter().take(3).enumerate() {
            show("line", rect, n);
        }
    }

    fn tuning_stripes(
        markings: &[Value],
    ) -> impl Iterator<Item = notele_core::field::MarkingGeometry> + '_ {
        markings
            .iter()
            .filter(|m| m["geometry"]["shape"] == "stripe")
            .map(|m| {
                crate::synth::truth::geometry_from_json(&m["geometry"])
                    .expect("tuning stripe must have valid core geometry")
            })
    }

    #[test]
    fn tuning_stripes_ignore_signed_dressing_without_ignoring_valid_stripes() {
        let markings = json!([
            {"geometry": {"shape": "signed_polygons", "parts": []}},
            {"geometry": {"shape": "stripe", "a": {"x_m": 0.0, "y_m": 0.0},
                "b": {"x_m": 1.0, "y_m": 0.0}, "width_m": 0.05}}
        ]);
        let stripes: Vec<_> = tuning_stripes(markings.as_array().unwrap()).collect();
        assert_eq!(stripes.len(), 1);
        assert!(matches!(
            stripes[0],
            notele_core::field::MarkingGeometry::Stripe { .. }
        ));
    }

    fn footprint_sample_inside(
        mask: &[u8],
        w: u32,
        h: u32,
        rect: notele_matte::sampler::Rect,
    ) -> bool {
        let (Some(x1), Some(y1)) = (rect.x.checked_add(rect.w), rect.y.checked_add(rect.h)) else {
            return false;
        };
        if rect.w == 0
            || rect.h == 0
            || x1 > w
            || y1 > h
            || (w as usize).checked_mul(h as usize) != Some(mask.len())
        {
            return false;
        }
        (rect.y..y1).all(|y| (rect.x..x1).all(|x| mask[y as usize * w as usize + x as usize] != 0))
    }

    #[test]
    #[ignore = "explicit fresh empty tuning clip only; emits actual footprint sampling windows"]
    fn diag_tuning_footprint_windows() {
        use notele_matte::frame::{FrameView, PlanarFrame};
        use notele_matte::sampler::{Rect, sample_rect};
        let dir = PathBuf::from(std::env::var("NOTELE_TUNING_CLIP").unwrap());
        let mut clip = SynthClip::open(&dir).unwrap();
        assert_eq!(clip.clip["empty_floor"], true);
        assert!(
            clip.clip["seed"].as_u64().unwrap() >= 4101,
            "never sample acceptance clips"
        );
        let truth = clip.truth(0).unwrap();
        let cam = clip.camera(&truth).unwrap();
        let (picture, hash_ok) = clip.read_frame(0, &truth).unwrap();
        assert!(hash_ok);
        let frame = FrameView::Planar16(PlanarFrame {
            width: picture.width,
            height: picture.height,
            y: &picture.y,
            cb: &picture.cb,
            cr: &picture.cr,
        });
        let regions = clip_regions(
            &clip.clip,
            &crate::workspace::root()
                .unwrap()
                .join(regions::DEFAULT_GRAPHICS),
        )
        .unwrap()
        .unwrap();
        let fp = footprint::footprint_regions(&cam, &clip.surface, &clip.extent, Some(&regions), 0);
        // Large actual windows inside the measured footprint, including logo
        // paints: do not discard rare chroma bins or force eight-code axes.
        let mut bins = BTreeMap::<[u16; 3], (usize, f32, Rect)>::new();
        for y in (0..picture.height).step_by(8) {
            for x in (0..picture.width).step_by(8) {
                let rect = Rect { x, y, w: 16, h: 16 };
                if !footprint_sample_inside(&fp.mask, picture.width, picture.height, rect) {
                    continue;
                }
                let entry = sample_rect(&frame, rect, 24.0, "footprint", "floor").unwrap();
                let c = entry.centre;
                let spread = entry.inner.iter().sum::<f32>();
                bins.entry([c.y / 64, c.cb / 64, c.cr / 64])
                    .and_modify(|b| {
                        b.0 += 1;
                        if spread > b.1 {
                            b.1 = spread;
                            b.2 = rect;
                        }
                    })
                    .or_insert((1, spread, rect));
            }
        }
        assert!(!bins.is_empty());
        let previous = std::env::var("NOTELE_TUNING_PRESET")
            .ok()
            .map(|p| super::super::load_preset(Path::new(&p)).unwrap());
        for (number, (bin, (population, _, rect))) in bins.into_iter().enumerate() {
            let entry = sample_rect(&frame, rect, 24.0, "footprint", "floor").unwrap();
            let old_score = previous
                .as_ref()
                .map(|p| notele_matte::palette::key_score(entry.centre.codes(), p));
            eprintln!(
                "footprint_rect {}",
                json!({
                    "clip": dir, "frame": 0, "rect": [rect.x,rect.y,rect.w,rect.h],
                    "kind": "footprint", "number": number, "bin": bin,
                    "population": population, "centre": [entry.centre.y,entry.centre.cb,entry.centre.cr],
                    "inner": entry.inner, "outer": entry.outer, "previous_centre_score": old_score,
                })
            );
        }
    }

    #[test]
    fn footprint_sampling_requires_every_pixel_inside_and_nonempty_bounds() {
        use notele_matte::sampler::Rect;
        let mut mask = vec![1; 16];
        let rect = Rect {
            x: 1,
            y: 1,
            w: 2,
            h: 2,
        };
        assert!(footprint_sample_inside(&mask, 4, 4, rect));
        mask[10] = 0;
        assert!(!footprint_sample_inside(&mask, 4, 4, rect));
        assert!(!footprint_sample_inside(&mask, 4, 4, Rect { w: 0, ..rect }));
        assert!(!footprint_sample_inside(
            &mask,
            4,
            4,
            Rect {
                x: u32::MAX,
                ..rect
            }
        ));
        assert!(!footprint_sample_inside(&mask[..15], 4, 4, rect));
    }

    #[test]
    fn plate_eval_arguments_reject_ambiguous_views_and_nonfinite_offsets() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        let a = parse(&s(&[
            "clips",
            "--plates",
            "plates",
            "--draw-offset-px",
            "0.25",
        ]))
        .unwrap();
        assert_eq!(a.draw_offset_px, 0.25);
        assert_eq!(a.plates, Some(PathBuf::from("plates")));
        for extra in [
            vec!["--draw-offset-px", "nan"],
            vec!["--draw-offset-px", "inf"],
            vec!["--venue", "v"],
            vec!["--shot", "wide"],
            vec!["--plates", "p", "--venue", "v", "--shot", "wide"],
        ] {
            let mut args = s(&["clips"]);
            args.extend(s(&extra));
            assert!(parse(&args).is_err(), "{args:?}");
        }
    }

    #[test]
    fn hardwood_default_preset_is_selected_per_clip_and_missing_is_refused() {
        let root = crate::workspace::root().unwrap();
        let clip = json!({ "shot": { "court": { "floor": "hardwood" } }, "preset": { "name": "bb-ncaa" } });
        assert_eq!(
            default_clip_preset(&clip).unwrap(),
            root.join("data/keyer/syn-bb-ncaa.toml")
        );
        assert_eq!(
            default_clip_preset(&json!({})).unwrap(),
            super::super::default_preset_path().unwrap()
        );
        let mut bad = clip.clone();
        bad["preset"]["name"] = json!("../escape");
        assert!(default_clip_preset(&bad).is_err());
        assert!(super::super::load_preset(&root.join("data/keyer/not-a-preset.toml")).is_err());
    }

    #[test]
    fn difference_eval_refuses_missing_plate_before_any_keying() {
        let preset_path = super::super::default_preset_path().unwrap();
        let mut preset = super::super::load_preset(&preset_path).unwrap();
        preset.difference = Some(notele_matte::plate::DifferenceParams::default());
        let args = parse(&["clips".into()]).unwrap();
        let rs = vec![RegionRect {
            graphic_id: 1001,
            graphic: [-1.0, 1.0, -1.0, 1.0],
            region: [-1.5, 1.5, -1.5, 1.5],
        }];
        assert!(prepare_plates(Path::new("clip"), Some(&rs), &preset, &args).is_err());
        preset.difference = None;
        assert!(
            prepare_plates(Path::new("clip"), Some(&rs), &preset, &args)
                .unwrap()
                .session
                .is_none()
        );
    }

    #[test]
    fn all_pixel_holes_preserve_frame_sum_order_without_reflections() {
        let fp = Footprint {
            width: 32,
            height: 1,
            mask: vec![1; 32],
            field_xy: vec![[0.0; 2]; 32],
            count: 32,
        };
        let cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(1),
        );
        let truth: Vec<u16> = (0..32).map(|i| (i * 1237) as u16).collect();
        let key: Vec<u16> = (0..32).map(|i| (i * 937) as u16).collect();
        let mut sums = Sums::default();
        for _ in 0..5 {
            accumulate(&mut sums, &fp, &truth, &key, &cam, &[], Some(&[0; 32]));
        }
        assert_eq!(sums.holes_incl_reflections, sums.holes);
    }

    #[test]
    fn court_holes_exclude_reflections_without_changing_the_denominator() {
        let fp = Footprint {
            width: 4,
            height: 1,
            mask: vec![1, 1, 1, 0],
            field_xy: vec![[0.0; 2]; 4],
            count: 3,
        };
        let cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(1),
        );
        let truth = [0, 0, 32768, 0];
        let key = [0, 32768, 0, 0];
        let mut turf = Sums::default();
        let mut court = Sums::default();
        accumulate(&mut turf, &fp, &truth, &key, &cam, &[], None);
        accumulate(
            &mut court,
            &fp,
            &truth,
            &key,
            &cam,
            &[],
            Some(&[65535, 0, 1, 0]),
        );
        let half = 32768.0 / 65535.0;
        assert_eq!(court.footprint, 3);
        assert!((court.holes - (1.0 - half)).abs() < 1e-12);
        assert_eq!(court.holes_incl_reflections, turf.holes);
        assert_eq!(court.reflection, 1.0);
        assert_eq!(court.reflection_as_occluder_of_reflection(), 1.0);
        assert!(court.reflection_as_occluder_of_reflection() > REFLECTION_HOLES_LIMIT);
        assert_eq!(turf.holes, turf.holes_incl_reflections);
        let mut merged = Sums::default();
        merged.merge(&court);
        merged.merge(&court);
        assert_eq!(
            merged.holes_incl_reflections,
            2.0 * court.holes_incl_reflections
        );
        assert_eq!(merged.field_holes(), court.field_holes());
        assert_eq!(Sums::default().reflection_as_occluder_of_reflection(), 0.0);
    }

    #[test]
    fn sums_and_ratios() {
        let mut s = Sums::default();
        let fp = Footprint {
            width: 4,
            height: 1,
            mask: vec![1, 1, 1, 0],
            field_xy: vec![[0.0; 2]; 4],
            count: 3,
        };
        // Pixels: pure occluder painted, pure field hole, half occluder half key.
        let truth = [65535u16, 0, 32768, 0];
        let matte = [65535u16, 0, 32768, 65535];
        let cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(1),
        );
        let (p, h) = accumulate(&mut s, &fp, &truth, &matte, &cam, &[], None);
        assert_eq!(s.footprint, 3);
        let m2 = 32768.0 / 65535.0;
        assert!((s.painted - (1.0 + m2 * m2)).abs() < 1e-9);
        assert!((s.holes - (1.0 + (1.0 - m2) * (1.0 - m2))).abs() < 1e-9);
        assert_eq!((s.pure_occluder, s.pure_occluder_painted), (1, 1));
        assert_eq!((s.pure_field, s.pure_field_holes), (1, 1));
        assert!((p - s.painted / 3.0).abs() < 1e-12 && (h - s.holes / 3.0).abs() < 1e-12);
        assert_eq!(
            s.painted_by_colour
                .get("unattributed")
                .copied()
                .unwrap_or(0.0),
            s.painted
        );
        let mut t = Sums::default();
        t.merge(&s);
        t.merge(&s);
        assert_eq!(t.footprint, 6);
        assert!((t.occluder_painted() - s.occluder_painted()).abs() < 1e-12);
        assert_eq!(Sums::default().occluder_painted(), 0.0);
        assert_eq!(colour_name([0.95, 0.95, 0.95]), "white");
        assert_eq!(colour_name([0.12, 0.22, 0.78]), "blue");
        assert_eq!(colour_name([0.9, 0.75, 0.65]), "skin-light");
        assert_eq!(sheet_frames(90, 2), vec![22, 67]);
        assert_eq!(sheet_frames(3, 6), vec![0, 0, 1, 1, 2, 2]);
        assert!(sheet_frames(0, 2).iter().all(|f| *f == 0));
    }

    #[test]
    fn court_metadata_and_result_fields_do_not_leak_into_turf() {
        let file = crate::workspace::root()
            .unwrap()
            .join(regions::DEFAULT_GRAPHICS);
        let turf = json!({"shot": {"court": null}});
        assert!(
            clip_regions(&turf, Path::new("missing.toml"))
                .unwrap()
                .is_none()
        );
        let court = json!({"shot": {"court": {"floor": "hardwood"}}, "preset": {"name": "bb-nfhs", "params": [{"name": "court_length", "value": "74 ft"}]}});
        let (_, reference) = crate::synth::resolve_preset_with(
            "bb-nfhs",
            &[("court_length".into(), "74 ft".into())],
        )
        .unwrap();
        let sport = crate::synth::load_sport(&reference).unwrap();
        assert_eq!(
            clip_regions(&court, &file).unwrap().unwrap(),
            regions::plate_regions(&file, &sport).unwrap()
        );
        let mut bad = court.clone();
        bad["preset"]["params"][0]["value"] = json!(74);
        assert!(clip_regions(&bad, &file).unwrap_err().contains("value"));
        bad = court;
        bad["shot"]["court"]["floor"] = json!("unknown");
        assert!(clip_regions(&bad, &file).unwrap_err().contains("floor"));
        let s = Sums {
            footprint: 4,
            holes: 1.0,
            holes_incl_reflections: 3.0,
            ..Sums::default()
        };
        let court = sums_json(&s, None, None, true);
        assert_eq!(court["field_holes"], 0.25);
        assert_eq!(court["field_holes_incl_reflections"], 0.75);
        assert!(court.get("reflection").is_some());
        let turf = sums_json(&s, None, None, false);
        assert!(turf.get("reflection").is_none());
        assert!(turf.get("field_holes_incl_reflections").is_none());
    }

    #[test]
    fn cli_arguments_and_input_resolution() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["d".into(), "--threads".into(), "0".into()]).is_err());
        let a = parse(&[
            "d".into(),
            "--preset".into(),
            "p".into(),
            "--contact-sheet".into(),
            "s.ppm".into(),
        ])
        .unwrap();
        assert!(parse(&["d".into(), "--graphics".into()]).is_err());
        assert!(parse(&["d".into(), "--out".into()]).is_err());
        let options = parse(&[
            "d".into(),
            "--graphics".into(),
            "g.toml".into(),
            "--out".into(),
            "r.json".into(),
        ])
        .unwrap();
        assert_eq!(options.graphics, Some(PathBuf::from("g.toml")));
        assert_eq!(options.out, Some(PathBuf::from("r.json")));
        assert_eq!(a.preset, Some(PathBuf::from("p")));
        assert_eq!(a.contact_sheet, Some(PathBuf::from("s.ppm")));
        assert!(resolve_clips(Path::new("/nonexistent/notele")).is_err());
        let dir = std::env::temp_dir().join(format!("notele-eval-matte-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("x")).unwrap();
        assert!(resolve_clips(&dir).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
