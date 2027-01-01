//! `notele-tools annotate` (docs/PLAN.md M2-02, docs/DECISIONS.md D-028):
//! ground truth on real frames for `REAL-ANN` / `REAL-GATEOFF`
//! (docs/ACCEPTANCE.md): field points named by marking id, true line
//! positions and occluder masks on chosen frames of a clip.
//!
//! - `annotate <clip>` serves a one-page annotator on the loopback
//!   interface and opens it in the browser. No config file: the sport
//!   defaults to `ncaa` (a synthetic clip's own preset), frames default to
//!   eight evenly spaced ones, and the file goes to `ann/` next to the
//!   nearest manifest (outside git under `testdata/real/`).
//! - `annotate check <file>` validates a file against the sport, and for a
//!   synthetic clip (`--clip`) measures it against the ground truth.
//! - `annotate simulate <synth clip>` annotates a synthetic clip by
//!   simulated clicks through the same snap and file path, then measures
//!   the result against the ground truth (limit 0.5 px).
//!
//! Card M2-13a adds the court: arc markings (centre and free-throw
//! circles, three-point and restricted-area arcs) can be traced and
//! crossed, a crossing that an arc makes twice carries `which`, and the
//! snap reads paint darker than the ground as well as lighter.

pub mod check;
pub mod clip;
pub mod curves;
pub mod format;
mod server;
pub mod simulate;
pub mod snap;

#[cfg(test)]
mod tests;

use check::{FieldIndex, MISS_KINDS, SynthTruth, TRUTH_LIMIT_PX, field_digest, stats, validate};
use clip::ClipSource;
use format::{Annotations, ClipRef, Split, SportRef};
use notele_core::field::SurfaceModel;
use notele_core::sport::{LoadOptions, SportDefinition, Value as SportValue};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Directory (under the annotation set's root) the files go in.
pub const ANN_DIR: &str = "ann";
/// Default local port; the next free one is taken if busy.
const DEFAULT_PORT: u16 = 8765;
/// Default simulated click error, pixels (radius of the disc).
const DEFAULT_CLICK_ERROR_PX: f64 = 3.0;
/// `simulate` (and its test): largest fraction of features whose snap may
/// be refused in the in-process synthetic test (a refusal places nothing,
/// so it costs coverage, never accuracy). It only keeps the accuracy test
/// from passing on almost nothing; 0.3 since a line's lone surviving
/// sample is dropped too (D-028: a line needs two samples that agree).
#[cfg(test)]
pub const MAX_REFUSED_FRACTION: f64 = 0.3;
/// `simulate`: fewest placed positions a run needs to pass.
const MIN_PLACED: usize = 10;
/// Why a line with one sample is not kept (docs/DECISIONS.md D-028): which
/// line a single click is on cannot be checked; the second sample is
/// checked against the first (width and direction).
pub const LONE_SAMPLE: &str = "a line needs at least two samples that agree (one alone cannot be told from a click on other paint)";

/// Sport presets built into the binary, so `annotate` works from any
/// directory without a config file. `basketball` and `baseball` have
/// presets: the prefixed names of [`crate::presets`] (`bb-ncaa`, `bb-nfhs`,
/// `bb-nba`, docs/SPEC.md §9.2, card M2-11; `bsb-ncaa`, `bsb-nfhs`,
/// `bsb-mlb`, card MB-03a) load it with that preset.
const BUILTIN_SPORTS: [(&str, &str); 6] = [
    ("ncaa", include_str!("../../../../data/sports/ncaa.toml")),
    ("nfl", include_str!("../../../../data/sports/nfl.toml")),
    ("nfhs", include_str!("../../../../data/sports/nfhs.toml")),
    ("toy", include_str!("../../../../data/sports/toy.toml")),
    (
        "basketball",
        include_str!("../../../../data/sports/basketball.toml"),
    ),
    (
        "baseball",
        include_str!("../../../../data/sports/baseball.toml"),
    ),
];

const USAGE: &str = "\
usage:
  notele-tools annotate <clip> [--sport <preset|bb-ncaa|bb-nfhs|bb-nba|bsb-ncaa|bsb-nfhs|bsb-mlb|file.toml>] [--param <name>=<value>]...
                        [--split tuning|held-out] [--frames <list>]
                        [--out <file.json>] [--port <n>] [--no-browser]
  notele-tools annotate check <file.json> [--sport <preset|file.toml>] [--param <name>=<value>]...
                        [--clip <clip file or synth clip dir>] [--require-split]
  notele-tools annotate simulate <synth clip dir> [--frames <list>] [--click-error <px>]
                        [--seed <n>] [--out <file.json>] [--shot locked|moving] [--split tuning|held-out]
                        [--marking-bias <px> [--bias-seed <n>]]
                        [--frames-in-holds <n>] [--curve-error <px>]
                        [--inject-k1 <k1>] [--inject-nodal <len>] [--inject-rotate <marking>=<len>[:<plane>,...]]

<clip> is a video file or a `synth` clip directory. A video file must be in
the internal format (ProRes 422 HQ or v210, 10-bit 4:2:2, 1080p59.94, BT.709
limited): what the footage set refuses is refused here with the same reasons,
and a camera file the ingest would accept is refused with `run notele-tools
ingest on it first`. Untagged colour opens with the assumption printed and
shown on the page. A video file needs --sport (a court preset); a synth clip
defaults to its own. --frames takes frame numbers counted from 0:
`0,30,120-180:30` (zero-based decoded frames of the file, not timecode).
Default: 8 evenly spaced frames, plus any already annotated.

The file is bound to the clip (its SHA-256), the preset, the --param
overrides and the resolved field geometry (D-043): an existing file is
continued only when all of them match, and a version-1 file (no identity)
is not continued. `check --clip` checks the file against a clip (its bytes,
length, raster and rate; a synth clip also against its ground truth).
--split fixes the file's tuning or held-out set once;
check --require-split fails on a file without one. --param rides the sport
loader's override path (as `synth --param`) and is recorded as a number.

Sports: the football presets ncaa, nfl, nfhs (and toy), or a court by name
(bb-ncaa, bb-nfhs, bb-nba: data/sports/basketball.toml with that preset), or a
ballpark by name (bsb-ncaa, bsb-nfhs, bsb-mlb: data/sports/baseball.toml).
On a court the arcs (centre_circle, free_throw_circle, three_point_arc,
restricted_area_arc) are traced with the Line tool and crossed with a stripe
or another arc; where the two meet twice (a circle and a line) the field map
numbers the two crossings and the point records `which` one. Paint darker
than the floor is snapped like lighter paint.";

struct Opts {
    positional: Vec<String>,
    sport: Option<String>,
    params: Vec<(String, String)>,
    split: Option<Split>,
    require_split: bool,
    frames: Option<String>,
    out: Option<PathBuf>,
    port: u16,
    no_browser: bool,
    clip: Option<PathBuf>,
    click_error: f64,
    seed: u64,
    marking_bias: f64,
    bias_seed: u64,
    shot: Option<format::Shot>,
    frames_in_holds: Option<u32>,
    curve_error: f64,
    injection: simulate::Injection,
}

/// `simulate` on a ballpark clip: normal placement error of a feature
/// curve's samples, pixels per axis (card MB-04; feature curves have no
/// snap, MB-06 builds their page).
const DEFAULT_CURVE_ERROR_PX: f64 = 0.3;

/// A length: metres, or a number followed by `in` or `ft`.
fn parse_length(v: &str) -> Option<f64> {
    let (num, scale) = if let Some(n) = v.strip_suffix("in") {
        (n, 0.0254)
    } else if let Some(n) = v.strip_suffix("ft") {
        (n, 0.3048)
    } else {
        (v.strip_suffix('m').unwrap_or(v), 1.0)
    };
    num.trim()
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
        .map(|x| x * scale)
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        positional: Vec::new(),
        sport: None,
        params: Vec::new(),
        split: None,
        require_split: false,
        frames: None,
        out: None,
        port: DEFAULT_PORT,
        no_browser: false,
        clip: None,
        click_error: DEFAULT_CLICK_ERROR_PX,
        seed: 1,
        marking_bias: 0.0,
        bias_seed: 1,
        shot: None,
        frames_in_holds: None,
        curve_error: DEFAULT_CURVE_ERROR_PX,
        injection: simulate::Injection::default(),
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--sport" => o.sport = Some(value("--sport")?),
            "--param" => o
                .params
                .push(crate::synth::parse_param(&value("--param")?)?),
            "--split" => {
                let v = value("--split")?;
                o.split = Some(
                    Split::parse(&v)
                        .ok_or_else(|| format!("--split: `{v}` is not tuning or held-out"))?,
                );
            }
            "--shot" => {
                let v = value("--shot")?;
                o.shot = Some(
                    format::Shot::parse(&v)
                        .ok_or_else(|| format!("--shot: `{v}` is not locked or moving"))?,
                );
            }
            "--require-split" => o.require_split = true,
            "--frames" => o.frames = Some(value("--frames")?),
            "--out" => o.out = Some(PathBuf::from(value("--out")?)),
            "--clip" => o.clip = Some(PathBuf::from(value("--clip")?)),
            "--port" => {
                o.port = value("--port")?
                    .parse()
                    .map_err(|_| "--port needs a number from 0 to 65535".to_owned())?;
            }
            "--click-error" => {
                o.click_error = value("--click-error")?
                    .parse()
                    .ok()
                    .filter(|x: &f64| x.is_finite() && *x >= 0.0)
                    .ok_or("--click-error needs a number of pixels >= 0")?;
            }
            "--seed" => {
                o.seed = value("--seed")?
                    .parse()
                    .map_err(|_| "--seed needs a whole number".to_owned())?;
            }
            "--marking-bias" => {
                o.marking_bias = value("--marking-bias")?
                    .parse()
                    .ok()
                    .filter(|x: &f64| x.is_finite() && *x >= 0.0)
                    .ok_or("--marking-bias needs a number of pixels >= 0")?;
            }
            "--bias-seed" => {
                o.bias_seed = value("--bias-seed")?
                    .parse()
                    .map_err(|_| "--bias-seed needs a whole number".to_owned())?;
            }
            "--frames-in-holds" => {
                o.frames_in_holds = Some(
                    value("--frames-in-holds")?
                        .parse()
                        .ok()
                        .filter(|n: &u32| *n >= 1)
                        .ok_or("--frames-in-holds needs a whole number >= 1")?,
                );
            }
            "--curve-error" => {
                o.curve_error = value("--curve-error")?
                    .parse()
                    .ok()
                    .filter(|x: &f64| x.is_finite() && *x >= 0.0)
                    .ok_or("--curve-error needs a number of pixels >= 0")?;
            }
            "--inject-k1" => {
                o.injection.k1 = Some(
                    value("--inject-k1")?
                        .parse()
                        .ok()
                        .filter(|x: &f64| x.is_finite() && x.abs() <= 0.5)
                        .ok_or("--inject-k1 needs a number within +/-0.5")?,
                );
            }
            "--inject-nodal" => {
                o.injection.nodal_m = Some(
                    parse_length(&value("--inject-nodal")?)
                        .filter(|x| x.abs() <= 2.0)
                        .ok_or("--inject-nodal needs a length within 2 m")?,
                );
            }
            "--inject-rotate" => {
                let v = value("--inject-rotate")?;
                let (spec, planes) = match v.split_once(':') {
                    Some((s, p)) => (s.to_owned(), p.split(',').map(str::to_owned).collect()),
                    None => (v.clone(), Vec::new()),
                };
                let (m, d) = spec
                    .split_once('=')
                    .and_then(|(m, d)| Some((m.to_owned(), parse_length(d)?)))
                    .ok_or("--inject-rotate needs <marking>=<length>[:<plane>,...], e.g. home_plate=1in:plate_front")?;
                o.injection.rotate = Some((m, d));
                o.injection.rotate_planes = planes;
            }
            "--no-browser" => o.no_browser = true,
            "-h" | "--help" => return Err(USAGE.into()),
            s if s.starts_with("--") => return Err(format!("unknown option {s}\n{USAGE}")),
            s => o.positional.push(s.to_owned()),
        }
    }
    Ok(o)
}

/// Loads a sport: a built-in preset name, a court name `bb-<preset>`, or a
/// `.toml` file. Returns the definition and the name recorded in the
/// annotation file (the court name as given, so `bb-ncaa` reloads the same
/// preset).
#[cfg(test)]
pub fn load_sport(name: &str) -> Result<(SportDefinition, String), String> {
    load_sport_with(name, &[])
}

/// [`load_sport`] with `--param` overrides, through the sport loader's
/// override path (the one `synth --param` uses, D-031 a2).
pub fn load_sport_with(
    name: &str,
    params: &[(String, String)],
) -> Result<(SportDefinition, String), String> {
    let mut options = LoadOptions::default();
    for (n, v) in params {
        options = options.with_override(n, v);
    }
    let (origin, text, recorded) = if let Some((n, t)) =
        BUILTIN_SPORTS.iter().find(|(n, _)| *n == name)
    {
        ((*n).to_owned(), (*t).to_owned(), None)
    } else if let Some(prefixed) = crate::presets::resolve(name) {
        let (file, preset) = prefixed.map_err(|e| format!("--sport {e}"))?;
        let text = BUILTIN_SPORTS
            .iter()
            .find(|(n, _)| *n == file)
            .map(|(_, t)| *t)
            .ok_or_else(|| format!("--sport `{name}`: no built-in sport file {file}"))?;
        options.preset = Some(preset.to_owned());
        (file.to_owned(), text.to_owned(), Some(name.to_owned()))
    } else if Path::new(name).is_file() {
        let text = std::fs::read_to_string(name).map_err(|e| format!("{name}: {e}"))?;
        (name.to_owned(), text, None)
    } else {
        let names: Vec<&str> = BUILTIN_SPORTS.iter().map(|(n, _)| *n).collect();
        return Err(format!(
            "--sport `{name}` is neither a built-in preset ({}), a court name (bb-ncaa, bb-nfhs, bb-nba), a baseball name (bsb-ncaa, bsb-nfhs, bsb-mlb) nor a file",
            names.join(", ")
        ));
    };
    let sport =
        SportDefinition::from_toml_str_with(&origin, &text, &options).map_err(|errors| {
            let lines: Vec<String> = errors.errors.iter().map(|e| e.to_string()).collect();
            format!("{origin}: invalid sport file:\n{}", lines.join("\n"))
        })?;
    let recorded = recorded.unwrap_or_else(|| {
        Path::new(&origin)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or(origin)
    });
    Ok((sport, recorded))
}

/// The marking index of a sport's nominal layout (marking positions on
/// the surface do not depend on the surface model).
pub fn field_index(sport: &SportDefinition) -> FieldIndex {
    FieldIndex::new(&sport.field_model(SurfaceModel::Flat, 0))
}

/// The sport for a clip: `--sport`, else a synthetic clip's own preset
/// (with its own `--param` overrides when none are given), else `ncaa`.
/// Returns the definition and its [`SportRef`].
fn sport_for(
    opt: Option<&str>,
    params: &[(String, String)],
    synth: Option<&SynthTruth>,
) -> Result<(SportDefinition, SportRef), String> {
    let (name, params): (String, Vec<(String, String)>) = match (opt, synth) {
        (Some(s), _) => (s.to_owned(), params.to_vec()),
        (None, Some(t)) => (
            t.preset.clone(),
            if params.is_empty() {
                t.params.clone()
            } else {
                params.to_vec()
            },
        ),
        // A video file carries no preset of its own (audit A8): the
        // football default of M2-02 would silently annotate a court with
        // the wrong markings.
        (None, None) => return Err(NO_SPORT.into()),
    };
    let (sport, recorded) = load_sport_with(&name, &params)?;
    let r = sport_ref(&sport, &recorded, &params)?;
    Ok((sport, r))
}

/// The identity of a loaded sport for the file (D-043): the preset name,
/// the overrides as resolved numbers, and the digest of the resolved
/// field geometry.
pub fn sport_ref(
    sport: &SportDefinition,
    preset: &str,
    params: &[(String, String)],
) -> Result<SportRef, String> {
    let mut map = BTreeMap::new();
    for (n, _) in params {
        let p = sport
            .parameters()
            .iter()
            .find(|p| p.name == *n)
            .ok_or_else(|| format!("--param {n}: no such parameter in {}", sport.id()))?;
        let x = match &p.value {
            SportValue::Number(v) | SportValue::Length(v) => *v,
            SportValue::Bool(b) => f64::from(u8::from(*b)),
            SportValue::Enum(e) => {
                return Err(format!(
                    "--param {n}: `{}.{}` is an enumeration and cannot be recorded as a number",
                    e.ty, e.variant
                ));
            }
        };
        map.insert(n.clone(), x);
    }
    Ok(SportRef {
        id: sport.id().to_owned(),
        preset: preset.to_owned(),
        params: map,
        field_digest: field_digest(&sport.field_model(SurfaceModel::Flat, 0)),
    })
}

/// The recorded parameter numbers of a file as the loader's override
/// strings (a length gets its unit back, `m`; a flag `true`/`false`), so
/// the file's sport can be loaded again as it was.
fn override_strings(
    preset: &str,
    params: &BTreeMap<String, f64>,
) -> Result<Vec<(String, String)>, String> {
    if params.is_empty() {
        return Ok(Vec::new());
    }
    let (base, _) = load_sport_with(preset, &[])?;
    let mut out = Vec::new();
    for (n, v) in params {
        let p = base
            .parameters()
            .iter()
            .find(|p| p.name == *n)
            .ok_or_else(|| format!("sport.params.{n}: no such parameter in {}", base.id()))?;
        let text = match &p.value {
            SportValue::Length(_) => {
                // Lengths are written in the sport's own first unit (the
                // loader knows no `m`); the digest's 6 decimals absorb the
                // last-bit noise of the conversion, and parameters are
                // compared to a relative 1e-9.
                let (unit, factor) = base
                    .units()
                    .iter()
                    .min_by(|a, b| a.0.cmp(&b.0))
                    .ok_or_else(|| format!("sport.params.{n}: {} declares no units", base.id()))?;
                format!("{} {unit}", v / factor)
            }
            SportValue::Number(_) => v.to_string(),
            SportValue::Bool(_) => (*v != 0.0).to_string(),
            SportValue::Enum(_) => {
                return Err(format!("sport.params.{n}: an enumeration is not a number"));
            }
        };
        out.push((n.clone(), text));
    }
    Ok(out)
}

fn empty_annotations(c: &ClipSource, sport: SportRef, split: Option<Split>) -> Annotations {
    Annotations {
        schema_version: format::SCHEMA_VERSION,
        clip: ClipRef {
            path: c.rel.clone(),
            frames: c.frames,
            width: c.width,
            height: c.height,
            rate_num: c.rate_num,
            rate_den: c.rate_den,
            sha256: c.sha256.clone(),
        },
        sport,
        split,
        frames: BTreeMap::new(),
    }
}

/// Every way `a`'s identity differs from `base`'s (D-043): the clip
/// (path, length, raster, rate, digest) and the sport (id, preset,
/// parameters, field digest). Empty = the same clip and geometry.
pub fn identity_differences(a: &Annotations, base: &Annotations) -> Vec<String> {
    let mut out = Vec::new();
    let (c, d) = (&a.clip, &base.clip);
    if c.path != d.path {
        out.push(format!("clip path `{}` vs `{}`", c.path, d.path));
    }
    if c.frames != d.frames {
        out.push(format!("clip length {} vs {} frames", c.frames, d.frames));
    }
    if (c.width, c.height) != (d.width, d.height) {
        out.push(format!(
            "raster {} x {} vs {} x {}",
            c.width, c.height, d.width, d.height
        ));
    }
    if (c.rate_num, c.rate_den) != (d.rate_num, d.rate_den) {
        out.push(format!(
            "frame rate {}/{} vs {}/{}",
            c.rate_num, c.rate_den, d.rate_num, d.rate_den
        ));
    }
    if c.sha256 != d.sha256 {
        out.push(format!(
            "clip digest {} vs {} (different bytes)",
            short_digest(&c.sha256),
            short_digest(&d.sha256)
        ));
    }
    let (s, t) = (&a.sport, &base.sport);
    if s.id != t.id {
        out.push(format!("sport `{}` vs `{}`", s.id, t.id));
    }
    if s.preset != t.preset {
        out.push(format!("preset `{}` vs `{}`", s.preset, t.preset));
    }
    let same_params = s.params.len() == t.params.len()
        && s.params.iter().zip(&t.params).all(|((n1, v1), (n2, v2))| {
            n1 == n2 && (v1 - v2).abs() <= 1e-9 * v1.abs().max(v2.abs()).max(1e-9)
        });
    if !same_params {
        out.push(format!("parameters {:?} vs {:?}", s.params, t.params));
    }
    if s.field_digest != t.field_digest {
        out.push(format!(
            "field geometry digest {} vs {}",
            short_digest(&s.field_digest),
            short_digest(&t.field_digest)
        ));
    }
    out
}

fn short_digest(d: &str) -> String {
    if d.is_empty() {
        "(none)".to_owned()
    } else {
        d.chars().take(12).collect()
    }
}

/// What a file clip needs on the command line (audit A8).
pub const NO_SPORT: &str = "choose the court preset: --sport bb-ncaa, bb-nfhs or bb-nba (a video file has no preset of its own; only a synth clip defaults to the one it was made with)";

/// Why a version-1 file is not continued.
pub const NO_IDENTITY: &str = "is a schema_version 1 file with no clip digest and no field digest, so it cannot be known to belong to this clip and geometry; it can still be checked (annotate check), but new annotations go to a new file (give --out)";

/// The annotations to start from: the existing file, which must be for
/// this clip, preset, parameters and field geometry (D-043), else empty.
/// `split`: the set asked for on the command line; a saved split is
/// fixed, a different one is refused.
fn start_from(
    out: &Path,
    base: Annotations,
    idx: &FieldIndex,
    split: Option<Split>,
) -> Result<Annotations, String> {
    if !out.exists() {
        return Ok(Annotations { split, ..base });
    }
    let mut a = format::read(out)?;
    if a.schema_version < 2 {
        return Err(format!("{} {NO_IDENTITY}", out.display()));
    }
    let diffs = identity_differences(&a, &base);
    if !diffs.is_empty() {
        return Err(format!(
            "{} is not for this clip and geometry, so it is not continued (give --out for a new file):\n  {}",
            out.display(),
            diffs.join("\n  ")
        ));
    }
    match (a.split, split) {
        (Some(have), Some(want)) if have != want => {
            return Err(format!(
                "{} is in the {} set, which is fixed; --split {} is refused",
                out.display(),
                have.as_str(),
                want.as_str()
            ));
        }
        (None, Some(want)) => a.split = Some(want),
        _ => {}
    }
    let problems = validate(&a, idx);
    if !problems.is_empty() {
        return Err(format!("{}:\n  {}", out.display(), problems.join("\n  ")));
    }
    Ok(a)
}

fn open_browser(url: &str) {
    let opener = if cfg!(target_os = "macos") {
        "open"
    } else if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let ok = std::process::Command::new(opener)
        .arg(url)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .is_ok();
    if !ok {
        println!("annotate: could not start a browser; open {url} by hand");
    }
}

fn run_ui(o: &Opts) -> Result<bool, String> {
    let [arg] = o.positional.as_slice() else {
        return Err(USAGE.into());
    };
    let clip = clip::open(Path::new(arg))?;
    for n in &clip.notes {
        println!("annotate: note: {n}");
    }
    let truth = match &clip.synth_dir {
        Some(d) => SynthTruth::open(d)?,
        None => None,
    };
    let (sport, sref) = sport_for(o.sport.as_deref(), &o.params, truth.as_ref())?;
    let preset = sref.preset.clone();
    let idx = field_index(&sport);
    let out = o.out.clone().unwrap_or_else(|| clip.default_out(ANN_DIR));
    let ann = start_from(&out, empty_annotations(&clip, sref, o.split), &idx, o.split)?;
    let mut frames = clip::choose_frames(o.frames.as_deref(), clip.frames)?;
    frames.extend(ann.frames.keys().copied());
    frames.sort_unstable();
    frames.dedup();
    println!(
        "annotate: {} ({} x {}, {} frames); decoding {} frames",
        clip.rel,
        clip.width,
        clip.height,
        clip.frames,
        frames.len()
    );
    let planar = clip::decode(&clip, &frames)?;
    let luma = frames
        .iter()
        .copied()
        .zip(planar.iter().map(clip::luma_of))
        .collect();
    let bmp = frames
        .iter()
        .copied()
        .zip(planar.iter().map(clip::display_bmp))
        .collect();
    let listener = server::bind(o.port)?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("local address: {e}"))?
        .port();
    let url = format!("http://localhost:{port}/");
    println!(
        "annotate: sport {} ({preset}{}); saving to {}",
        sport.id(),
        ann.split
            .map_or(String::new(), |s| format!(", {} set", s.as_str())),
        out.display()
    );
    println!("annotate: open {url} (Quit in the page, or Ctrl-C, stops the server)");
    if !o.no_browser {
        open_browser(&url);
    }
    server::serve(
        server::Session {
            clip,
            idx,
            out,
            frames,
            luma,
            bmp,
            ann,
        },
        listener,
    )?;
    Ok(true)
}

/// Prints the ground-truth comparison; `true` when within the limit.
fn report_truth(truth: &SynthTruth, a: &Annotations, idx: &FieldIndex) -> bool {
    let (misses, errors) = truth.compare(a, idx);
    for e in &errors {
        println!("  cannot check: {e}");
    }
    let all: Vec<f64> = misses.iter().map(|m| m.error_px).collect();
    let snapped: Vec<f64> = misses
        .iter()
        .filter(|m| m.snapped)
        .map(|m| m.error_px)
        .collect();
    let by_hand: Vec<f64> = misses
        .iter()
        .filter(|m| !m.snapped)
        .map(|m| m.error_px)
        .collect();
    for (name, v) in [
        ("all", &all),
        ("snapped", &snapped),
        ("placed by hand", &by_hand),
    ] {
        let s = stats(v);
        if s.count > 0 {
            println!(
                "  truth {name}: {} positions, max {:.3} px, rms {:.3} px, p95 {:.3} px",
                s.count, s.max, s.rms, s.p95
            );
        }
    }
    // By kind (card M2-13a: arc crossings and arc samples must show up in
    // the report, a count of zero included).
    for kind in MISS_KINDS {
        let v: Vec<f64> = misses
            .iter()
            .filter(|m| m.kind == kind)
            .map(|m| m.error_px)
            .collect();
        let s = stats(&v);
        println!(
            "  truth by kind: {kind}: {} positions, max {:.3} px, rms {:.3} px, p95 {:.3} px",
            s.count, s.max, s.rms, s.p95
        );
    }
    let over: Vec<_> = misses
        .iter()
        .filter(|m| m.error_px > TRUTH_LIMIT_PX)
        .collect();
    if std::env::var_os("NOTELE_ANNOTATE_DEBUG").is_some() {
        for m in &misses {
            eprintln!(
                "debug miss: frame {} {}: {:.3} px",
                m.frame, m.what, m.error_px
            );
        }
    }
    for m in over.iter().take(20) {
        println!(
            "  over {TRUTH_LIMIT_PX} px: frame {} {}: {:.3} px{}",
            m.frame,
            m.what,
            m.error_px,
            if m.snapped { "" } else { " (not snapped)" }
        );
    }
    let ok = errors.is_empty() && over.is_empty() && !misses.is_empty();
    println!(
        "  ground truth: {} (limit {TRUTH_LIMIT_PX} px on every position)",
        if ok { "PASS" } else { "FAIL" }
    );
    ok
}

fn run_check(o: &Opts) -> Result<bool, String> {
    let [file] = o.positional.as_slice() else {
        return Err(USAGE.into());
    };
    let a = format::read(Path::new(file))?;
    // The clip is opened first: a video file is judged by the classifier
    // (audit A8) before anything is measured against it.
    let opened = match &o.clip {
        Some(c) => {
            let src = clip::open(c)?;
            for n in &src.notes {
                println!("annotate: note: {n}");
            }
            Some(src)
        }
        None => None,
    };
    // A synth clip directory also has ground truth to measure against; a
    // video file (a real clip, the footage-day check) has only its
    // identity.
    let truth = match &o.clip {
        Some(c) => SynthTruth::open(c)?,
        None => None,
    };
    // The sport: the file's own preset and parameters, unless --sport or
    // --param say otherwise (then they must agree with the file, D-043).
    let preset = o.sport.clone().unwrap_or_else(|| a.sport.preset.clone());
    let params: Vec<(String, String)> = if o.params.is_empty() && o.sport.is_none() {
        override_strings(&preset, &a.sport.params)?
    } else {
        o.params.clone()
    };
    let (sport, recorded) = load_sport_with(&preset, &params)?;
    let sref = sport_ref(&sport, &recorded, &params)?;
    let idx = field_index(&sport);
    let mut problems = validate(&a, &idx);
    if a.schema_version >= 2 {
        let expect = Annotations {
            sport: sref.clone(),
            ..a.clone()
        };
        for d in identity_differences(&a, &expect) {
            problems.push(format!("the file is not for this sport: {d}"));
        }
    } else {
        println!("  note: schema_version 1 file: no clip or field digest to check");
    }
    if o.require_split && a.split.is_none() {
        problems.push(
            "no split: the file is neither in the tuning nor the held-out set (--split)".into(),
        );
    }
    let (mut p, mut s, mut occ, mut refl) = (0, 0, 0, 0);
    for f in a.frames.values() {
        p += f.spots.len();
        s += f.traces.iter().map(|t| t.samples.len()).sum::<usize>();
        occ += f.occluders.len();
        refl += f.reflections.len();
    }
    println!(
        "annotate check {file}: schema_version {}, {} frames, {p} points, {s} line samples, {occ} occluders, {refl} reflections{}",
        a.schema_version,
        a.frames.len(),
        a.split
            .map_or(String::new(), |x| format!(", {} set", x.as_str()))
    );
    // Against the clip itself: its bytes, length, raster and rate; for a
    // synth clip also the preset and parameters it was generated with (a
    // video file's sport was checked above against --sport or the file's).
    if let Some(c) = &opened
        && a.schema_version >= 2
    {
        let sport = match &truth {
            Some(t) => {
                let (tsport, trecorded) = load_sport_with(&t.preset, &t.params)?;
                sport_ref(&tsport, &trecorded, &t.params)?
            }
            None => a.sport.clone(),
        };
        let expect = Annotations {
            clip: ClipRef {
                sha256: c.sha256.clone(),
                frames: c.frames,
                width: c.width,
                height: c.height,
                rate_num: c.rate_num,
                rate_den: c.rate_den,
                ..a.clip.clone()
            },
            sport,
            ..a.clone()
        };
        for d in identity_differences(&a, &expect) {
            problems.push(format!("the file is not for this clip: {d}"));
        }
    }
    for e in &problems {
        println!("  problem: {e}");
    }
    let mut ok = problems.is_empty();
    if let Some(t) = &truth {
        if t.frames() != a.clip.frames as usize {
            println!(
                "  problem: the synth clip has {} frames, the file says {}",
                t.frames(),
                a.clip.frames
            );
            ok = false;
        }
        ok &= report_truth(t, &a, &idx);
    }
    println!("annotate check: {}", if ok { "ok" } else { "FAIL" });
    Ok(ok)
}

fn run_simulate(o: &Opts) -> Result<bool, String> {
    let [arg] = o.positional.as_slice() else {
        return Err(USAGE.into());
    };
    let clip = clip::open(Path::new(arg))?;
    let truth = clip
        .synth_dir
        .as_deref()
        .map(SynthTruth::open)
        .transpose()?
        .flatten()
        .ok_or_else(|| {
            format!("{arg}: simulate needs a synth clip directory (clip.json, truth.jsonl)")
        })?;
    if truth.frames() != clip.frames as usize {
        return Err(format!(
            "{arg}: truth.jsonl has {} frames, the video {}",
            truth.frames(),
            clip.frames
        ));
    }
    let (sport, sref) = sport_for(o.sport.as_deref(), &o.params, Some(&truth))?;
    let idx = field_index(&sport);
    let out = o
        .out
        .clone()
        .unwrap_or_else(|| clip.default_out(&format!("{ANN_DIR}-simulated")));
    let frames = match o.frames_in_holds {
        Some(step) => {
            let f = simulate::frames_in_holds(&truth, step);
            if f.is_empty() {
                return Err(format!(
                    "{arg}: --frames-in-holds needs a ballpark clip with hold frames in its truth"
                ));
            }
            f
        }
        None => clip::choose_frames(o.frames.as_deref(), clip.frames)?,
    };
    let lumas = simulate::load_lumas(&clip, &frames)?;
    let base = empty_annotations(&clip, sref, o.split);
    let (mut a, counts) = simulate::simulate(
        &clip,
        &truth,
        &idx,
        base,
        &frames,
        &lumas,
        o.click_error,
        o.seed,
        truth.ballpark.is_some().then_some(o.curve_error),
    );
    if counts.unsnapped > 0 {
        println!(
            "  ballpark: {} features the snap refused placed unsnapped at their true position plus {} px per axis (card MB-04)",
            counts.unsnapped, o.curve_error
        );
    }
    if truth.ballpark.is_some() {
        // Card MB-04: feature curves from the venue's truth, and the
        // injected model errors on every placed position.
        for &n in &frames {
            let mut fa = a.frames.remove(&n).unwrap_or_default();
            simulate::inject_ground(&truth, n, &mut fa, &o.injection);
            fa.curves = simulate::ballpark_curves(
                &truth,
                &idx,
                n,
                f64::from(clip.width),
                f64::from(clip.height),
                o.curve_error,
                &o.injection,
                o.seed,
            );
            if !fa.is_empty() {
                a.frames.insert(n, fa);
            }
        }
        println!(
            "  ballpark: feature curves from the venue's truth (placement error {} px per axis, no snap)",
            o.curve_error
        );
    } else if !o.injection.is_none() {
        return Err(format!(
            "{arg}: --inject-* needs a ballpark clip (card MB-04)"
        ));
    }
    if !o.injection.is_none() {
        let side = out.with_extension("injection.json");
        let text = serde_json::to_string_pretty(&o.injection.to_json(&idx)).unwrap_or_default();
        std::fs::create_dir_all(side.parent().unwrap_or(Path::new(".")))
            .map_err(|e| format!("{}: {e}", side.display()))?;
        std::fs::write(&side, text + "\n").map_err(|e| format!("{}: {e}", side.display()))?;
        println!(
            "  evidence switch: injected model error {:?} (diagnostic only, D-054 e; the rendered images are unchanged) -> {}",
            o.injection,
            side.display()
        );
    }
    simulate::set_shot(&mut a, o.shot);
    if o.marking_bias > 0.0 {
        simulate::add_marking_bias(&mut a, o.marking_bias, o.bias_seed);
        println!(
            "  evidence switch: shared bias per marking, normal {} px per axis, bias seed {} (M3-07; not a real annotation)",
            o.marking_bias, o.bias_seed
        );
    }
    let mut problems = validate(&a, &idx);
    if std::env::var_os(simulate::KEEP_LONE_ENV).is_some() {
        // Debug: lone samples were kept on purpose (see KEEP_LONE_ENV).
        problems.retain(|p| !p.contains(LONE_SAMPLE));
        println!(
            "  debug: {} set, lone line samples kept and scored",
            simulate::KEEP_LONE_ENV
        );
    }
    if !problems.is_empty() {
        return Err(format!(
            "simulated annotations are invalid:\n  {}",
            problems.join("\n  ")
        ));
    }
    format::write(&out, &a)?;
    // Measure what was written, so the file format is in the loop.
    let back = format::read(&out)?;
    if back != a {
        return Err(format!(
            "{}: did not read back equal to what was written",
            out.display()
        ));
    }
    println!(
        "annotate simulate {}: {} frames, {} features clicked (click error up to {} px, seed {}) -> {}",
        clip.rel,
        counts.frames,
        counts.features,
        o.click_error,
        o.seed,
        out.display()
    );
    for f in &counts.snap_failures {
        println!("  snap refused (nothing placed): {f}");
    }
    let refused = counts.snap_failures.len() as f64 / counts.features.max(1) as f64;
    let placed = counts.features - counts.snap_failures.len();
    println!(
        "  coverage: snap refused {} of {} features ({:.0} %), {placed} placed (information; a refusal places nothing)",
        counts.snap_failures.len(),
        counts.features,
        100.0 * refused,
    );
    // Accuracy is the criterion (TRUTH_LIMIT_PX); refusals cost coverage,
    // never accuracy. A run that places too few positions to say anything
    // fails, so refusing everything cannot pass.
    let enough = placed >= MIN_PLACED;
    if !enough {
        println!("  only {placed} positions placed (need {MIN_PLACED})");
        if counts.features == 0 {
            println!(
                "  no marking was clear of the frame edge and the occluders on the sampled frames, so nothing was clicked"
            );
        }
    }
    let ok = report_truth(&truth, &back, &idx) && enough;
    println!("annotate simulate: {}", if ok { "PASS" } else { "FAIL" });
    Ok(ok)
}

pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        None => Err(USAGE.into()),
        Some("check") => run_check(&parse(&args[1..])?),
        Some("simulate") => run_simulate(&parse(&args[1..])?),
        Some(_) => run_ui(&parse(args)?),
    }
}
