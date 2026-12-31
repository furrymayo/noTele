//! `notele-tools synth motion`: operated-camera motion models over the
//! existing synthetic generator (card MB-06a; docs/ACCEPTANCE.md §11.1
//! `SYN-BSB-OPCAM`; docs/DECISIONS.md D-076). Synthetic: every output is
//! labelled so.
//!
//! - [`model`]: the model file (`data/motion/cf-operated.toml`), the one
//!   source of every range, default and fixed choice.
//! - [`track`]: the fixed head, the timeline, corrections, returns, shake
//!   and the optional whip and cut.
//! - [`shimmer`]: the heat-shimmer warp of the full render.
//! - [`similarity`]: the 4-parameter image motion of SPEC §21.4 (shared
//!   with `eval camera-motion`).
//! - [`clip`]: one clip's shot, render loop and ground truth.
//!
//! **Sweeps.** An axis is one rendered parameter (`shake.amplitude_px`), a
//! motion group (every parameter of the group stepped together, an extra
//! named axis) or `joint-worst` (every rendered parameter at its worst end).
//! `all` is every rendered parameter one at a time, in model file order
//! (the 15 of [`OpcamModel::params`] that [`model::Param::rendered`]; the
//! lighting rows are MB-03a's), then `joint-worst`: 76 clips at the default
//! levels. Levels k = 0..4 are 0, 25, 50, 75 and 100 % of the range; every
//! other parameter is at mid, except values given with `--param`, which stay
//! as given (so is a shortened timeline). The layout is
//! `<out>/<axis>/L<k>/` and `<out>/joint-worst/`, with `MANIFEST.json` at
//! `<out>`. A clip's seed is the FNV-1a 64 of the text `<seed>/<axis>/L<k>`
//! (`<seed>/joint-worst`, `<seed>/stand-in`).
//!
//! **`--plan-only`** builds every clip's plan and track without rendering
//! (no FFmpeg needed) and writes `<out>/PLAN.json` (label `synthetic`): per
//! clip its path, axis, level, seed, requested and realised values, the
//! adjustments, `inside_every_range` and `intended_outside`; the exit code
//! is 0 when every clip not `intended_outside` is inside every range. It
//! also writes each clip's `clip.json`, which depends on the plan only and
//! is byte-identical to a full render's; `truth.jsonl` carries per-frame
//! image hashes and paint visibility from the render, so it is not
//! written.
//!
//! **Stand-in** (MB-06p's first rehearsal): `<out>/inside/` (every parameter
//! at mid, batters L, R, L, three pitches each) and `<out>/outside-shake/`
//! (the same seed and values except a shake of 1.5 times the range's top).
//!
//! Every byte is a function of the command line, the model file and the
//! host scope (D-022): the thread count changes nothing.

pub mod clip;
pub mod model;
pub mod realise;
pub mod shimmer;
pub mod similarity;
pub mod track;

#[cfg(test)]
mod tests;

use crate::synth::hash;
use crate::synth::suite::{file_checksum, host_scope};
use model::{LEVELS, MODEL_NAMES, MOTION_GROUPS, OpcamModel};
use notele_core::geometry::ImageSize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
synth motion --model cf-operated [--model-file <file.toml>] [--param <group>.<name>=<value>]...
             [--sweep all|<axis>[,<axis>...]] [--levels <k>[,<k>...]] [--stand-in]
             [--seed <n>] [--raster full|half|<W>x<H>] [--occluders <n>] [--threads <n>]
             [--plan-only] --out <dir>
  axes: a rendered <group>.<name>, joint-worst, or a group (reframe zoom return corrections
        shake shimmer: its parameters stepped together); all = every rendered <group>.<name>
        one at a time, then joint-worst (76 clips at the default levels)
  --plan-only: build every plan and track, write PLAN.json and each clip.json, render nothing";

/// `MANIFEST.json` format of a motion sweep or stand-in.
pub const MANIFEST_FORMAT: &str = "notele-opcam-manifest";
pub const MANIFEST_VERSION: u32 = 1;
pub const MANIFEST: &str = "MANIFEST.json";
/// `PLAN.json` format of `--plan-only`.
pub const PLAN_FORMAT: &str = "notele-opcam-plan";
pub const PLAN: &str = "PLAN.json";
/// The stand-in's shake, times the range's top (outside by half the top).
pub const STAND_IN_SHAKE_FACTOR: f64 = 1.5;

/// The parsed command line.
#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub model: String,
    pub model_file: Option<PathBuf>,
    pub params: Vec<(String, String)>,
    pub sweep: Option<Vec<String>>,
    pub levels: Vec<u32>,
    pub stand_in: bool,
    pub seed: u64,
    pub raster: Option<ImageSize>,
    pub occluders: u32,
    pub threads: usize,
    pub plan_only: bool,
    pub out: PathBuf,
}

/// `full`, `half` or `<W>x<H>` (16:9, even width).
pub fn parse_raster(v: &str) -> Result<ImageSize, String> {
    let size = match v {
        "full" => ImageSize::HD_1080,
        "half" => ImageSize {
            width: 960,
            height: 540,
        },
        _ => {
            let (w, h) = v
                .split_once('x')
                .ok_or_else(|| format!("synth motion: --raster '{v}' is not full|half|<W>x<H>"))?;
            ImageSize {
                width: w
                    .parse()
                    .map_err(|_| format!("synth motion: --raster '{v}'"))?,
                height: h
                    .parse()
                    .map_err(|_| format!("synth motion: --raster '{v}'"))?,
            }
        }
    };
    if size.width < 96
        || size.width % 2 != 0
        || u64::from(size.width) * 9 != u64::from(size.height) * 16
    {
        return Err(format!(
            "synth motion: --raster {v}: needs a 16:9 raster with an even width of at least 96"
        ));
    }
    Ok(size)
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        model: String::new(),
        model_file: None,
        params: Vec::new(),
        sweep: None,
        levels: (0..LEVELS).collect(),
        stand_in: false,
        seed: 1,
        raster: None,
        occluders: 0,
        threads: 0,
        plan_only: false,
        out: PathBuf::new(),
    };
    let mut out = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("synth motion: {flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--model" => a.model = value()?.clone(),
            "--model-file" => a.model_file = Some(PathBuf::from(value()?)),
            "--param" => a.params.push(crate::synth::parse_param(value()?)?),
            "--sweep" => {
                a.sweep = Some(value()?.split(',').map(|s| s.trim().to_owned()).collect());
            }
            "--levels" => {
                let v = value()?;
                a.levels = v
                    .split(',')
                    .map(|s| {
                        s.trim()
                            .parse::<u32>()
                            .ok()
                            .filter(|k| *k < LEVELS)
                            .ok_or_else(|| format!("synth motion: --levels '{v}': levels are 0..4"))
                    })
                    .collect::<Result<_, _>>()?;
            }
            "--stand-in" => a.stand_in = true,
            "--plan-only" => a.plan_only = true,
            "--seed" => {
                let v = value()?;
                a.seed = v
                    .parse()
                    .map_err(|_| format!("synth motion: --seed '{v}' is not a whole number"))?;
            }
            "--raster" => a.raster = Some(parse_raster(value()?)?),
            "--occluders" => {
                let v = value()?;
                a.occluders = v.parse().map_err(|_| {
                    format!("synth motion: --occluders '{v}' is not a whole number")
                })?;
            }
            "--threads" => {
                let v = value()?;
                a.threads = v.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("synth motion: --threads '{v}' must be a whole number >= 1")
                })?;
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            other => {
                return Err(format!(
                    "synth motion: unexpected argument '{other}'\n{USAGE}"
                ));
            }
        }
    }
    if !MODEL_NAMES.contains(&a.model.as_str()) {
        return Err(format!(
            "synth motion: --model must be one of {}\n{USAGE}",
            MODEL_NAMES.join(", ")
        ));
    }
    if a.sweep.is_some() && a.stand_in {
        return Err("synth motion: --sweep and --stand-in are separate runs".into());
    }
    a.out = out.ok_or_else(|| format!("synth motion: --out <dir> is required\n{USAGE}"))?;
    Ok(a)
}

/// The model the command line names, with its `--param` overrides.
pub fn load_model(a: &Args) -> Result<OpcamModel, String> {
    let mut m = match &a.model_file {
        Some(p) => OpcamModel::load(p)?,
        None => OpcamModel::default_model()?,
    };
    if m.name != a.model {
        return Err(format!(
            "synth motion: the model file is '{}', not --model {}",
            m.name, a.model
        ));
    }
    for (k, v) in &a.params {
        m.apply_override(k, v)?;
    }
    Ok(m)
}

/// One clip a run renders.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipPlan {
    /// Directory under the output root (empty for a single clip).
    pub path: String,
    pub axis: String,
    pub level: Option<u32>,
    pub seed: u64,
    /// The values asked for (the level, mid, `--param`).
    pub requested: OpcamModel,
    /// The values the clip is made with ([`realise::realise`]).
    pub model: OpcamModel,
    /// Parameters the plan adjustments leave alone: the swept axis's and
    /// every `--param`.
    pub protected: Vec<String>,
    /// The plan adjustments made (`requested` to `model`).
    pub adjustments: Vec<Value>,
    /// The ranges the clip is meant to leave: every parameter whose
    /// requested value is outside its range (the stand-in's shake, a
    /// `--param` beyond a range), comma-separated.
    pub intended_outside: Option<String>,
}

impl ClipPlan {
    /// A plan of `requested` with `protected` parameters, its values
    /// realised.
    pub fn new(
        path: String,
        axis: String,
        level: Option<u32>,
        seed: u64,
        requested: OpcamModel,
        protected: Vec<String>,
    ) -> Result<ClipPlan, String> {
        let (model, adjustments) =
            realise::realise(&requested, &protected).map_err(|e| format!("{e} (clip {path})"))?;
        let left: Vec<String> = ranges_left(&requested).into_iter().map(|r| r.0).collect();
        Ok(ClipPlan {
            path,
            axis,
            level,
            seed,
            requested,
            model,
            protected,
            adjustments,
            intended_outside: (!left.is_empty()).then(|| left.join(",")),
        })
    }
}

/// The parameters given with `--param`.
fn param_overrides(m: &OpcamModel) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (k, _) in &m.overrides {
        if m.param(k).is_some() && !out.contains(k) {
            out.push(k.clone());
        }
    }
    out
}

/// A clip's seed: FNV-1a 64 of `<seed>/<position>`.
pub fn clip_seed(seed: u64, position: &str) -> u64 {
    hash::fnv1a64(format!("{seed}/{position}").as_bytes())
}

/// The base of every sweep clip: every rendered parameter at mid, then the
/// `--param` overrides again (they stay as given).
fn sweep_base(m: &OpcamModel) -> Result<OpcamModel, String> {
    let mut b = m.clone();
    for p in &mut b.params {
        if p.rendered() {
            p.value = p.mid;
        }
    }
    let overrides = std::mem::take(&mut b.overrides);
    for (k, v) in &overrides {
        b.apply_override(k, v)?;
    }
    Ok(b)
}

/// The clips of `--sweep`.
pub fn sweep_plans(
    m: &OpcamModel,
    axes: &[String],
    levels: &[u32],
    seed: u64,
) -> Result<Vec<ClipPlan>, String> {
    let mut names: Vec<String> = Vec::new();
    for a in axes {
        if a == "all" {
            names.extend(
                m.params
                    .iter()
                    .filter(|p| p.rendered())
                    .map(model::Param::key),
            );
            names.push("joint-worst".into());
        } else {
            names.push(a.clone());
        }
    }
    let base = sweep_base(m)?;
    let mut plans = Vec::new();
    for axis in names {
        if plans.iter().any(|p: &ClipPlan| p.axis == axis) {
            return Err(format!("synth motion: --sweep names {axis} twice"));
        }
        if axis == "joint-worst" {
            let mut model = base.clone();
            for p in &mut model.params {
                if p.rendered() {
                    p.value = p.worst();
                }
            }
            plans.push(ClipPlan::new(
                "joint-worst".into(),
                axis.clone(),
                None,
                clip_seed(seed, "joint-worst"),
                model,
                param_overrides(m),
            )?);
            continue;
        }
        let keys: Vec<String> = if MOTION_GROUPS.contains(&axis.as_str()) {
            base.params
                .iter()
                .filter(|p| p.group == axis && p.rendered())
                .map(model::Param::key)
                .collect()
        } else if base.param(&axis).is_some_and(model::Param::rendered) {
            vec![axis.clone()]
        } else {
            return Err(format!(
                "synth motion: --sweep axis '{axis}' is not a motion group ({}), a rendered <group>.<name> or joint-worst",
                MOTION_GROUPS.join(", ")
            ));
        };
        let mut protected = keys.clone();
        for k in param_overrides(m) {
            if !protected.contains(&k) {
                protected.push(k);
            }
        }
        for &k in levels {
            let mut model = base.clone();
            for key in &keys {
                let v = model.param(key).map_or(0.0, |p| p.level(k));
                model.set_value(key, v)?;
            }
            plans.push(ClipPlan::new(
                format!("{axis}/L{k}"),
                axis.clone(),
                Some(k),
                clip_seed(seed, &format!("{axis}/L{k}")),
                model,
                protected.clone(),
            )?);
        }
    }
    Ok(plans)
}

/// The two clips of `--stand-in`.
pub fn stand_in_plans(m: &OpcamModel, seed: u64) -> Result<Vec<ClipPlan>, String> {
    let mut inside = m.clone();
    for p in &mut inside.params {
        p.value = p.mid;
    }
    let overrides = std::mem::take(&mut inside.overrides);
    inside.apply_override("timeline.batters", "L,R,L")?;
    inside.apply_override("timeline.pitches_per_batter", "3")?;
    for (k, v) in &overrides {
        inside.apply_override(k, v)?;
    }
    let mut outside = inside.clone();
    let top = outside
        .param("shake.amplitude_px")
        .map(|p| p.hi)
        .ok_or("synth motion: no shake.amplitude_px")?;
    outside.set_value("shake.amplitude_px", STAND_IN_SHAKE_FACTOR * top)?;
    let s = clip_seed(seed, "stand-in");
    let protected = param_overrides(m);
    Ok(vec![
        ClipPlan::new(
            "inside".into(),
            "stand-in".into(),
            None,
            s,
            inside,
            protected.clone(),
        )?,
        ClipPlan::new(
            "outside-shake".into(),
            "stand-in".into(),
            None,
            s,
            outside,
            protected,
        )?,
    ])
}

/// Every judged, rendered range a model's values leave: `(key, value, lo,
/// hi, by)`.
pub fn ranges_left(m: &OpcamModel) -> Vec<(String, f64, f64, f64, f64)> {
    m.params
        .iter()
        .filter_map(|p| {
            p.outside_by(p.value)
                .map(|by| (p.key(), p.value, p.lo, p.hi, by))
        })
        .collect()
}

fn outside_json(m: &OpcamModel) -> Value {
    Value::Array(
        ranges_left(m)
            .iter()
            .map(|(k, v, lo, hi, by)| {
                json!({ "key": k, "value": v, "range": [lo, hi], "outside_by": by })
            })
            .collect(),
    )
}

/// Checksums of a clip directory: `clip.mov`, `clip.json`, `truth.jsonl`
/// (and `matte/` as one digest when present); `summary.json` holds timings
/// and is not checksummed.
pub fn clip_sums(dir: &Path) -> Result<Value, String> {
    let mut out = Vec::new();
    for name in ["clip.mov", "clip.json", "truth.jsonl"] {
        let (h, len) = file_checksum(&dir.join(name))?;
        out.push(json!({ "path": name, "files": 1, "bytes": len, "fnv1a64": format!("{h:016x}") }));
    }
    let mdir = dir.join("matte");
    if mdir.is_dir() {
        let mut names: Vec<String> = std::fs::read_dir(&mdir)
            .map_err(|e| format!("{}: {e}", mdir.display()))?
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>()
            .map_err(|e| format!("{}: {e}", mdir.display()))?;
        names.sort();
        let mut state = hash::fnv1a64(&[]);
        let mut bytes = 0u64;
        for n in &names {
            let (h, len) = file_checksum(&mdir.join(n))?;
            state = hash::fnv1a64_continue(state, n.as_bytes());
            state = hash::fnv1a64_continue(state, &h.to_le_bytes());
            bytes += len;
        }
        out.push(json!({ "path": "matte/", "files": names.len(), "bytes": bytes, "fnv1a64": format!("{state:016x}") }));
    }
    Ok(Value::Array(out))
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(v).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

/// Makes `out` ready for a sweep or stand-in: empty, or a previous run
/// (its `MANIFEST.json` or `PLAN.json` of this format), which is replaced.
fn prepare_root(out: &Path) -> Result<(), String> {
    if out.exists() {
        let mut entries = std::fs::read_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
        if entries.next().is_some() {
            let ours = |name: &str, format: &str| {
                std::fs::read_to_string(out.join(name))
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .is_some_and(|v| v["format"] == format)
            };
            if !(ours(MANIFEST, MANIFEST_FORMAT) || ours(PLAN, PLAN_FORMAT)) {
                return Err(format!(
                    "{}: exists, is not empty and holds no {MANIFEST_FORMAT} MANIFEST.json or {PLAN_FORMAT} PLAN.json; refusing to overwrite",
                    out.display()
                ));
            }
            std::fs::remove_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
        }
    }
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))
}

/// The `opcam.extra` block of a clip's `clip.json`: `outside` lists the
/// values outside their range; with plan adjustments, the requested values
/// and the adjustments too (absent otherwise, so an unadjusted clip keeps
/// its bytes).
fn clip_extra(kind: &str, p: &ClipPlan) -> Value {
    let mut v = if kind == "single" {
        json!({ "kind": kind, "outside": outside_json(&p.model) })
    } else {
        json!({
            "kind": kind,
            "axis": p.axis,
            "level": p.level,
            "inside_every_range": ranges_left(&p.model).is_empty(),
            "outside": outside_json(&p.model),
        })
    };
    if !p.adjustments.is_empty() {
        v["requested"] = p.requested.values_json();
        v["adjustments"] = Value::Array(p.adjustments.clone());
        v["protected"] = json!(p.protected);
    }
    v
}

/// A clip's record in `PLAN.json` and the MANIFEST from its built track:
/// requested and realised values, every adjustment (the plan's, then the
/// draws'), every realised statistic against its range, and
/// `inside_every_range` from those statistics.
fn plan_record(p: &ClipPlan, track: &track::Track) -> Value {
    let stats = realise::realised(&p.model, track);
    let outside: Vec<Value> = stats
        .iter()
        .filter(|r| !r.inside())
        .map(realise::Realised::to_json)
        .collect();
    let adjustments: Vec<Value> = p
        .adjustments
        .iter()
        .cloned()
        .chain(track.adjustments.iter().cloned())
        .collect();
    json!({
        "path": p.path,
        "axis": p.axis,
        "level": p.level,
        "seed": p.seed,
        "label": clip::LABEL,
        "requested": p.requested.values_json(),
        "realised": p.model.values_json(),
        "protected": p.protected,
        "adjustments": adjustments,
        "realised_statistics": stats.iter().map(realise::Realised::to_json).collect::<Vec<_>>(),
        "inside_every_range": outside.is_empty(),
        "outside": outside,
        "intended_outside": p.intended_outside,
    })
}

/// `--plan-only`: every plan's track and `clip.json`, and `PLAN.json`.
fn main_plan_only(
    a: &Args,
    kind: &str,
    plans: &[ClipPlan],
    raster: ImageSize,
    sport: &notele_core::sport::SportDefinition,
) -> Result<bool, String> {
    if kind == "single" {
        std::fs::create_dir_all(&a.out).map_err(|e| format!("{}: {e}", a.out.display()))?;
    } else {
        prepare_root(&a.out)?;
    }
    let mut clips = Vec::new();
    let mut all_inside = true;
    for p in plans {
        let track = clip::plan_clip(
            &a.out.join(&p.path),
            &p.model,
            p.seed,
            raster,
            a.occluders,
            sport,
            &clip_extra(kind, p),
        )?;
        let rec = plan_record(p, &track);
        if p.intended_outside.is_none() && rec["inside_every_range"] != true {
            all_inside = false;
            eprintln!(
                "synth motion: {}: leaves a range it is not meant to leave",
                p.path
            );
        }
        clips.push(rec);
    }
    write_json(
        &a.out.join(PLAN),
        &json!({
            "format": PLAN_FORMAT,
            "format_version": 1,
            "label": clip::LABEL,
            "kind": kind,
            "seed": a.seed,
            "raster": { "width": raster.width, "height": raster.height },
            "note": "plan only: nothing rendered; each clip's clip.json is written (it depends on the plan only), truth.jsonl and clip.mov are not (they depend on the render)",
            "clips": clips,
        }),
    )?;
    eprintln!(
        "synth motion: plan only, {} clips, PLAN.json written; {}",
        plans.len(),
        if all_inside {
            "every clip not meant to leave a range is inside every range"
        } else {
            "FAIL: a clip leaves a range it is not meant to leave"
        }
    );
    Ok(all_inside)
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let m = load_model(&a)?;
    if !a.plan_only {
        crate::synth::fileio::require_tools()?;
    }
    let preset = m
        .choice("geometry.preset")
        .and_then(Value::as_str)
        .unwrap_or("ncaa")
        .to_owned();
    let (_, sport_ref) = crate::synth::resolve_preset_with(&preset, &[])?;
    let sport = crate::synth::load_sport(&sport_ref)?;
    let mut log = std::io::stderr();
    let plans = match (&a.sweep, a.stand_in) {
        (Some(axes), _) => sweep_plans(&m, axes, &a.levels, a.seed)?,
        (None, true) => stand_in_plans(&m, a.seed)?,
        (None, false) => {
            let p = ClipPlan::new(
                String::new(),
                "single".into(),
                None,
                a.seed,
                m.clone(),
                param_overrides(&m),
            )?;
            let raster = a.raster.unwrap_or(ImageSize::HD_1080);
            if a.plan_only {
                return main_plan_only(&a, "single", &[p], raster, &sport);
            }
            let r = clip::render_clip(
                &a.out,
                &p.model,
                a.seed,
                raster,
                a.occluders,
                a.threads,
                true,
                &sport,
                &clip_extra("single", &p),
                &mut log,
            )?;
            return Ok(r.passes());
        }
    };
    let raster = a.raster.unwrap_or(if a.stand_in {
        ImageSize::HD_1080
    } else {
        ImageSize {
            width: 960,
            height: 540,
        }
    });
    let kind = if a.stand_in { "stand-in" } else { "sweep" };
    if a.plan_only {
        return main_plan_only(&a, kind, &plans, raster, &sport);
    }
    prepare_root(&a.out)?;
    let mut clips = Vec::new();
    let mut all_pass = true;
    for p in &plans {
        let dir = a.out.join(&p.path);
        let extra = clip_extra(kind, p);
        let r = clip::render_clip(
            &dir,
            &p.model,
            p.seed,
            raster,
            a.occluders,
            a.threads,
            true,
            &sport,
            &extra,
            &mut log,
        )?;
        all_pass &= r.passes();
        let track = track::Track::build(&p.model, p.seed, raster)?;
        let rec = plan_record(p, &track);
        clips.push(json!({
            "path": p.path,
            "axis": p.axis,
            "level": p.level,
            "seed": p.seed,
            "label": clip::LABEL,
            "values": p.model.values_json(),
            "requested": rec["requested"],
            "protected": rec["protected"],
            "adjustments": rec["adjustments"],
            "realised_statistics": rec["realised_statistics"],
            "inside_every_range": rec["inside_every_range"],
            "outside": rec["outside"],
            "intended_outside": p.intended_outside,
            "frames": r.frames,
            "pass": r.passes(),
            "reprojection_max_px": r.reprojection.error_px.max,
            "fileio": if r.probe_problems.is_empty() && r.decode_problems.is_empty() { "PASS" } else { "FAIL" },
            "files": clip_sums(&dir)?,
        }));
    }
    let manifest = json!({
        "format": MANIFEST_FORMAT,
        "format_version": MANIFEST_VERSION,
        "label": clip::LABEL,
        "kind": kind,
        "model": m.to_json(),
        "seed": a.seed,
        "seed_rule": "a clip's seed is the FNV-1a 64 of the text <seed>/<axis>/L<k> (<seed>/joint-worst; both stand-in clips <seed>/stand-in)",
        "levels": a.levels,
        "level_rule": "level k sets a parameter (or every parameter of a group axis) to lo + k / 4 * (hi - lo); every other rendered parameter is at mid unless given with --param; joint-worst puts every rendered parameter at its worst end; --sweep all is every rendered parameter one at a time in model file order, then joint-worst",
        "adjustment_rule": "every clip of a sweep level and of joint-worst has every realised value inside every range: w is clamped to [lo sqrt(step), hi / sqrt(step)]; the rate is a cap: when pi drift / (2 rate) exceeds the delivery, (a) the delivery is lengthened up to its top, (b) the rate raised up to its top, (c) the drift lowered to 2 rate delivery / pi, never on a protected parameter (the swept axis's and every --param; joint-worst protects none), else refused; after the draws (no draw added, removed or reordered) a return's width is clamped into the width range, a creep that would leave it has its sign flipped, and the return spreads' sample sigmas, the shake's RMS and the shimmer's RMS, length and frequency are scaled into their ranges when the draws leave them; nothing is adjusted on a parameter whose value is outside its range (intended_outside); each clip's adjustments and realised statistics are listed",
        "raster": { "width": raster.width, "height": raster.height },
        "units": "pixel quantities are 1080p-equivalent px",
        "occluders": a.occluders,
        "host_scope": host_scope(),
        "checksum": {
            "algorithm": "fnv1a64 over each file's bytes; matte/ (when present) as one digest over (file name, file fnv1a64) in name order",
            "scope": "reproducible on the host scope above only (D-022 e); summary.json (timings) is not checksummed",
        },
        "clips": clips,
    });
    write_json(&a.out.join(MANIFEST), &manifest)?;
    eprintln!(
        "synth motion: {} clips, MANIFEST.json written; {}",
        plans.len(),
        if all_pass { "PASS" } else { "FAIL" }
    );
    Ok(all_pass)
}

/// Whether `dir` (or `dir/MANIFEST.json`) is a motion manifest.
pub fn is_motion_manifest(path: &Path) -> bool {
    let p = if path.is_dir() {
        path.join(MANIFEST)
    } else {
        path.to_path_buf()
    };
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v["format"] == MANIFEST_FORMAT)
}

/// `synth verify` on a motion manifest: every clip's files against the
/// recorded checksums (no regeneration).
pub fn main_verify(path: &Path) -> Result<bool, String> {
    let (root, file) = if path.is_dir() {
        (path.to_path_buf(), path.join(MANIFEST))
    } else {
        (
            path.parent().map_or_else(PathBuf::new, Path::to_path_buf),
            path.to_path_buf(),
        )
    };
    let text = std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?;
    let v: Value = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display()))?;
    let clips = v["clips"]
        .as_array()
        .ok_or_else(|| format!("{}: no clips", file.display()))?;
    let mut bad = 0;
    for c in clips {
        let p = c["path"].as_str().unwrap_or("");
        let got = clip_sums(&root.join(p))?;
        if got != c["files"] {
            eprintln!("synth verify: {p}: files differ from the manifest");
            bad += 1;
        }
    }
    eprintln!(
        "synth verify: {} clips, {} differ; {}",
        clips.len(),
        bad,
        if bad == 0 { "PASS" } else { "FAIL" }
    );
    Ok(bad == 0)
}
