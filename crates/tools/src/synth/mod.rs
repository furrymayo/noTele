//! `notele-tools synth`: the synthetic clip generator (docs/PLAN.md M1-04;
//! docs/SPEC.md §4, §6, §9; docs/DECISIONS.md D-022).
//!
//! It renders a field from a sport preset on a flat or crowned surface
//! through the one `notele-core` projection with lens distortion, adds
//! moving occluders, motion blur and noise, and writes 10-bit 4:2:2 frames
//! (`clip.mov`, v210) plus per-frame ground truth (`truth.jsonl`), the
//! exact occluder matte (`matte/NNNNNN.pgm`), the clip-level truth
//! (`clip.json`) and the run's measured values (`summary.json`).
//!
//! After writing, it measures itself: the ground-truth camera must
//! reproject every rendered stripe and arc centre within 0.05 px on the
//! clean render ([`measure`]), and the file must pass the T-FILEIO checks
//! ([`fileio`]). Exit 1 if either fails; exit 2 for usage errors or a
//! missing `ffprobe`/`ffmpeg`.
//!
//! Every output byte is a pure function of the seed, the preset and the
//! flags on one host and toolchain (D-022): rerunning reproduces the files
//! bit for bit, and the thread count changes nothing.

pub mod ballpark;
pub mod colour;
pub mod court;
pub mod coverage;
pub mod fileio;
pub mod hash;
pub mod measure;
pub mod motion;
pub mod mov;
pub mod raster;
pub mod sheet;
pub mod shot;
pub mod suite;
pub mod truth;

#[cfg(test)]
mod tests;

use court::FloorKind;
use notele_core::field::FieldModel;
use notele_core::sport::{LoadOptions, SportDefinition};
use raster::{FrameOut, Scene, Shading, Window};
use serde_json::{Value, json};
use shot::{Motion, Options, ShotSpec, SurfaceChoice, frame_time_s};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const USAGE: &str = "\
synth --out <dir> [--preset ncaa|nfl|nfhs|toy|bb-ncaa|bb-nfhs|bb-nba|<file.toml>]
      (a ballpark: synth --preset bsb-ncaa|bsb-nfhs|bsb-mlb ..., see synth --preset bsb-ncaa --help)
      [--param <name>=<value>]... [--seed <n>] [--frames <n>]
      [--motion static|pan|zoom|whip|mixed|sweep] [--occluders <n>] [--surface flat|crown[:<height_m>]]
      [--steps <n>] [--focal-range <LO:HI>] [--focal <px>] [--aim <X,Y>] [--extender <factor>]
      [--floor turf|hardwood] [--gloss <0..1>]
      [--noise <sigma_y_codes>] [--no-blur] [--no-shadows] [--threads <n>]
      [--contact-sheet <file.ppm>]";

/// Parsed command line.
#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub out: PathBuf,
    pub preset: String,
    /// `--param name=value` overrides, in order (card M2-11).
    pub params: Vec<(String, String)>,
    pub seed: u64,
    pub frames: u32,
    pub options: Options,
    pub threads: usize,
    pub contact_sheet: Option<PathBuf>,
}

/// Extract post-draw calibration flags without changing legacy recipe inputs.
pub fn parse_calibration(args: &[String]) -> Result<(Args, shot::ShotEdits), String> {
    let mut edits = shot::ShotEdits::default();
    let mut legacy = Vec::new();
    let mut it = args.iter();
    let mut sweep_flags = false;
    while let Some(flag) = it.next() {
        if !matches!(
            flag.as_str(),
            "--steps" | "--focal-range" | "--focal" | "--aim" | "--extender"
        ) {
            legacy.push(flag.clone());
            // Preserve option values even when they look like a new flag.
            if !matches!(flag.as_str(), "--no-blur" | "--no-shadows")
                && let Some(value) = it.next()
            {
                legacy.push(value.clone());
            }
            continue;
        }
        let value = it
            .next()
            .ok_or_else(|| format!("synth: {flag} needs a value"))?;
        let number = |s: &str| {
            s.parse::<f64>()
                .map_err(|_| format!("synth: {flag}: '{value}' needs a number"))
        };
        match flag.as_str() {
            "--steps" => {
                edits.steps = value
                    .parse()
                    .map_err(|_| "synth: --steps needs a whole number >= 2")?;
                sweep_flags = true;
            }
            "--focal-range" => {
                let (a, b) = value
                    .split_once(':')
                    .ok_or("synth: --focal-range needs LO:HI pixels")?;
                edits.focal_range_px = (number(a)?, number(b)?);
                sweep_flags = true;
            }
            "--focal" => edits.focal_px = Some(number(value)?),
            "--aim" => {
                let (a, b) = value
                    .split_once(',')
                    .ok_or("synth: --aim needs X,Y metres")?;
                edits.aim = Some(coverage::Xy::new(number(a)?, number(b)?));
            }
            "--extender" => edits.extender = Some(number(value)?),
            _ => return Err(format!("synth: unexpected calibration option {flag}")),
        }
    }
    let a = parse(&legacy)?;
    if sweep_flags && a.options.motion != Motion::Sweep {
        return Err("synth: --steps and --focal-range need --motion sweep".into());
    }
    edits.validate(a.options.motion, a.frames)?;
    Ok((a, edits))
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = None;
    let mut preset = "ncaa".to_owned();
    let mut params = Vec::new();
    let mut seed = 1u64;
    let mut frames = 120u32;
    let mut options = Options::default();
    let mut threads = 0usize;
    let mut contact_sheet = None;
    let mut floor_given = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| -> Result<&String, String> {
            it.next()
                .ok_or_else(|| format!("synth: {flag} needs a value"))
        };
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--preset" => preset = value("--preset")?.clone(),
            "--param" => params.push(parse_param(value("--param")?)?),
            "--floor" => {
                let v = value("--floor")?;
                options.floor = FloorKind::parse(v)
                    .ok_or_else(|| format!("synth: --floor: '{v}' is not turf|hardwood"))?;
                floor_given = true;
            }
            "--gloss" => {
                let v = value("--gloss")?;
                options.gloss = Some(
                    v.parse::<f64>()
                        .ok()
                        .filter(|g| g.is_finite() && (0.0..=1.0).contains(g))
                        .ok_or_else(|| format!("synth: --gloss: '{v}' must be a number in 0..1"))?,
                );
            }
            "--seed" => {
                let v = value("--seed")?;
                seed = v
                    .parse()
                    .map_err(|_| format!("synth: --seed: '{v}' is not a whole number"))?;
            }
            "--frames" => {
                let v = value("--frames")?;
                frames =
                    v.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
                        format!("synth: --frames: '{v}' must be a whole number >= 1")
                    })?;
            }
            "--motion" => {
                let v = value("--motion")?;
                options.motion = Motion::parse(v).ok_or_else(|| {
                    format!("synth: --motion: '{v}' is not static|pan|zoom|whip|mixed")
                })?;
            }
            "--occluders" => {
                let v = value("--occluders")?;
                options.occluders = v
                    .parse()
                    .map_err(|_| format!("synth: --occluders: '{v}' is not a whole number"))?;
            }
            "--surface" => {
                let v = value("--surface")?;
                options.surface = parse_surface(v)?;
            }
            "--noise" => {
                let v = value("--noise")?;
                options.noise_sigma_y = v
                    .parse::<f64>()
                    .ok()
                    .filter(|s| s.is_finite() && *s >= 0.0)
                    .ok_or_else(|| format!("synth: --noise: '{v}' must be a number >= 0"))?;
            }
            "--no-blur" => options.blur = false,
            "--no-shadows" => options.shadows = false,
            "--threads" => {
                let v = value("--threads")?;
                threads = v.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("synth: --threads: '{v}' must be a whole number >= 1")
                })?;
            }
            "--contact-sheet" => contact_sheet = Some(PathBuf::from(value("--contact-sheet")?)),
            other => return Err(format!("synth: unexpected argument '{other}'\n{USAGE}")),
        }
    }
    let out = out.ok_or_else(|| format!("synth: --out <dir> is required\n{USAGE}"))?;
    // A court preset is a hardwood floor unless `--floor` says otherwise;
    // a hardwood floor is flat (SPEC §4.2), so a crown is refused.
    if !floor_given && crate::presets::family(&preset) == Some(crate::presets::Family::Court) {
        options.floor = FloorKind::Hardwood;
    }
    if options.floor == FloorKind::Hardwood {
        match options.surface {
            SurfaceChoice::Crown(Some(_)) => {
                return Err(
                    "synth: --floor hardwood is flat; --surface crown:<h> is not allowed".into(),
                );
            }
            SurfaceChoice::Crown(None) => options.surface = SurfaceChoice::Flat,
            SurfaceChoice::Flat => {}
        }
    }
    if options.gloss.is_some() && options.floor == FloorKind::Turf {
        return Err("synth: --gloss needs --floor hardwood (turf has no gloss model)".into());
    }
    Ok(Args {
        out,
        preset,
        params,
        seed,
        frames,
        options,
        threads,
        contact_sheet,
    })
}

fn parse_surface(v: &str) -> Result<SurfaceChoice, String> {
    if v == "flat" {
        return Ok(SurfaceChoice::Flat);
    }
    if v == "crown" {
        return Ok(SurfaceChoice::Crown(None));
    }
    if let Some(h) = v.strip_prefix("crown:") {
        let h: f64 = h
            .parse()
            .ok()
            .filter(|h: &f64| h.is_finite() && *h >= 0.0)
            .ok_or_else(|| {
                format!("synth: --surface: '{v}' needs crown:<height_m> with height >= 0")
            })?;
        return Ok(SurfaceChoice::Crown(Some(h)));
    }
    Err(format!(
        "synth: --surface: '{v}' is not flat|crown|crown:<height_m>"
    ))
}

/// A resolved sport reference: the file and the load options (preset and
/// `--param` overrides) it is loaded with (card M2-11).
#[derive(Clone, Debug, PartialEq)]
pub struct SportRef {
    pub path: PathBuf,
    pub options: LoadOptions,
}

impl SportRef {
    /// A plain file with no preset and no overrides.
    #[cfg(test)]
    pub fn file(path: impl Into<PathBuf>) -> SportRef {
        SportRef {
            path: path.into(),
            options: LoadOptions::default(),
        }
    }
}

/// Resolves `--preset`: a name under `data/sports/` of the workspace, a
/// prefixed name of [`crate::presets`] (`bb-ncaa|bb-nfhs|bb-nba`, the
/// basketball file with that preset, docs/SPEC.md §9.2; `bsb-ncaa|bsb-nfhs|
/// bsb-mlb`, the baseball file, card MB-03a), or a path to a `.toml` file.
/// Returns
/// `(display name, sport reference)`; the display name is what `clip.json`
/// records as the preset.
#[cfg(test)]
pub fn resolve_preset(preset: &str) -> Result<(String, SportRef), String> {
    resolve_preset_with(preset, &[])
}

/// [`resolve_preset`] with `--param name=value` overrides applied on top of
/// the preset (`params` are `(name, value)` pairs, in order).
pub fn resolve_preset_with(
    preset: &str,
    params: &[(String, String)],
) -> Result<(String, SportRef), String> {
    let p = Path::new(preset);
    let mut options = LoadOptions::default();
    for (n, v) in params {
        options = options.with_override(n, v);
    }
    if preset.ends_with(".toml") || p.is_file() {
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| preset.to_owned());
        return Ok((
            name,
            SportRef {
                path: p.to_path_buf(),
                options,
            },
        ));
    }
    if !preset
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
    {
        return Err(format!(
            "synth: --preset '{preset}' is not a preset name or a .toml path"
        ));
    }
    let root = crate::workspace::root()?;
    let file = match crate::presets::resolve(preset) {
        Some(Ok((file, name))) => {
            options.preset = Some(name.to_owned());
            file
        }
        Some(Err(e)) => return Err(format!("synth: --preset {e}")),
        None => preset,
    };
    let path = root.join("data/sports").join(format!("{file}.toml"));
    if !path.is_file() {
        return Err(format!(
            "synth: preset '{preset}' not found at {}",
            path.display()
        ));
    }
    Ok((preset.to_owned(), SportRef { path, options }))
}

/// Parses one `--param name=value`.
pub fn parse_param(v: &str) -> Result<(String, String), String> {
    match v.split_once('=') {
        Some((n, val)) if !n.trim().is_empty() && !val.trim().is_empty() => {
            Ok((n.trim().to_owned(), val.trim().to_owned()))
        }
        _ => Err(format!("synth: --param: '{v}' is not name=value")),
    }
}

/// Loads the sport definition `r` refers to.
pub fn load_sport(r: &SportRef) -> Result<SportDefinition, String> {
    let path = &r.path;
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    SportDefinition::from_toml_str_with(&path.to_string_lossy(), &text, &r.options).map_err(
        |errors| {
            let lines: Vec<String> = errors.errors.iter().map(|e| e.to_string()).collect();
            format!(
                "{}: invalid sport file:\n{}",
                path.display(),
                lines.join("\n")
            )
        },
    )
}

/// Builds the shot and field model for a preset and options. On a court
/// (card M2-14) the sport data's default logo regions, the constants
/// `logo_box_<k>_{x,y}_{min,max}` for `k = 1, 2` (docs/RESEARCH.md §7.3),
/// get the generated test images 1 and 2 (`testimage --seed 1`, 256 x 256;
/// `--seed 2 --size 192x192`, the images data/graphics/bb-test.toml names).
pub fn prepare(
    sport: &SportDefinition,
    seed: u64,
    frames: u32,
    options: &Options,
) -> (ShotSpec, FieldModel) {
    let nominal = sport.field_model(notele_core::field::SurfaceModel::Flat, 0);
    let dims = coverage::field_dims(&nominal);
    let mut spec = ShotSpec::generate(seed, frames, dims, options);
    if spec.court.is_some() {
        let boxes = logo_boxes(sport);
        if !boxes.is_empty() {
            spec.place_image_logos(&boxes, &TEST_IMAGES);
        }
    }
    let field = sport.field_model(spec.surface.clone(), 0);
    (spec, field)
}

/// The test images placed in the default logo regions (card M2-14):
/// `(seed, width, height)`, image 1 then image 2.
pub const TEST_IMAGES: [(u64, u32, u32); 2] = [(1, 256, 256), (2, 192, 192)];

/// The default logo regions a sport file declares as constants
/// `logo_box_<k>_{x,y}_{min,max}` (metres), `k` from 1 while all four exist.
pub fn logo_boxes(sport: &SportDefinition) -> Vec<(f64, f64, f64, f64)> {
    let length = |name: &str| -> Option<f64> {
        sport
            .constants()
            .iter()
            .find(|c| c.name == name)
            .and_then(|c| match c.value {
                notele_core::sport::Value::Length(m) => Some(m),
                _ => None,
            })
    };
    let mut out = Vec::new();
    for k in 1.. {
        let (Some(x0), Some(x1), Some(y0), Some(y1)) = (
            length(&format!("logo_box_{k}_x_min")),
            length(&format!("logo_box_{k}_x_max")),
            length(&format!("logo_box_{k}_y_min")),
            length(&format!("logo_box_{k}_y_max")),
        ) else {
            break;
        };
        out.push((x0, y0, x1, y1));
    }
    out
}

/// Makes `out` an empty directory for a new run (D3): a previous synth
/// output (`clip.json` present) is replaced; any other non-empty directory
/// is refused.
pub fn prepare_out_dir(out: &Path) -> Result<(), String> {
    if out.exists() {
        if !out.is_dir() {
            return Err(format!("{}: exists and is not a directory", out.display()));
        }
        let mut entries = std::fs::read_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
        if entries.next().is_some() {
            if !out.join("clip.json").is_file() {
                return Err(format!(
                    "{}: exists, is not empty and holds no clip.json; refusing to overwrite",
                    out.display()
                ));
            }
            std::fs::remove_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
        }
    }
    std::fs::create_dir_all(out.join("matte")).map_err(|e| format!("{}: {e}", out.display()))?;
    Ok(())
}

/// Writes a frame's matte as a binary PGM (`P5`, maxval 65535, big-endian
/// `u16`): `round(m * 65535)` (D5).
pub fn write_matte_pgm(path: &Path, matte: &[f64], width: u32, height: u32) -> std::io::Result<()> {
    let mut bytes = Vec::with_capacity(matte.len() * 2 + 32);
    bytes.extend_from_slice(format!("P5\n{width} {height}\n65535\n").as_bytes());
    for m in matte {
        let q = (m.clamp(0.0, 1.0) * 65535.0).round() as u16;
        bytes.extend_from_slice(&q.to_be_bytes());
    }
    std::fs::write(path, bytes)
}

/// Timing split of a run, seconds.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Timing {
    pub render_s: f64,
    pub measure_s: f64,
    pub write_s: f64,
    pub verify_s: f64,
    pub total_s: f64,
}

/// What a run produced and measured.
#[derive(Clone, Debug, PartialEq)]
pub struct RunResult {
    pub frames: u32,
    pub reprojection: measure::Measurement,
    /// Whether the T-FILEIO checks ran (they need `ffprobe` and `ffmpeg`;
    /// `synth suite` reports them NOT RUN where the tools are missing).
    pub fileio_run: bool,
    pub probe_problems: Vec<String>,
    pub decode_problems: Vec<String>,
    pub fallback_px: u64,
    pub unusable_px: u64,
    pub subframes_total: u64,
    /// Per paint id, the frames in which it covers at least
    /// [`PAINT_PRESENT_PX`] pixels (occluders ignored).
    pub paint_frames: std::collections::BTreeMap<String, u32>,
    /// Per frame, how many paints cover at least [`PAINT_PRESENT_PX`].
    pub paints_per_frame: Vec<u32>,
    /// Per frame, [`centre_speed_px`].
    pub centre_speed_px: Vec<f64>,
    /// Over the clip, the reflection mask's mean and its non-zero pixel
    /// count (court clips; card M2-14's `SYN-BB-GLOSS` evidence). `None`
    /// without a court.
    pub reflection: Option<(f64, u64)>,
    pub timing: Timing,
    pub mov_bytes: u64,
}

/// A paint counts as present in a frame from this much coverage, px.
pub const PAINT_PRESENT_PX: f64 = 0.5;

/// Image speed at the picture centre between frame `n` and `n + 1`, px per
/// frame: the surface point seen at the principal point in frame `n`,
/// projected with frame `n + 1`'s camera. `INFINITY` when the centre ray
/// misses the surface or leaves the picture.
pub fn centre_speed_px(spec: &ShotSpec, n: u32) -> f64 {
    use notele_core::camera::Projection;
    use notele_core::field::Surface;
    let (Some(c0), Some(c1)) = (
        spec.camera_at(frame_time_s(n)),
        spec.camera_at(frame_time_s(n + 1)),
    ) else {
        return f64::INFINITY;
    };
    let pp = spec.optics.principal_point;
    c0.pixel_ray(pp)
        .and_then(|r| spec.surface.intersect(&r))
        .and_then(|p| c1.project(p))
        .map_or(f64::INFINITY, |q| q.distance(pp))
}

impl RunResult {
    pub fn passes(&self) -> bool {
        self.reprojection.passes()
            && self.probe_problems.is_empty()
            && self.decode_problems.is_empty()
    }
}

pub fn main(args: &[String]) -> Result<bool, String> {
    if args.is_empty() {
        return Err(format!("synth: no arguments\n{USAGE}"));
    }
    match args[0].as_str() {
        "suite" if args.get(1).is_some_and(|s| s == ballpark::suite::SUITE) => {
            return ballpark::suite::main(&args[2..]);
        }
        "verify"
            if args
                .get(1)
                .is_some_and(|p| ballpark::suite::is_manifest(Path::new(p))) =>
        {
            return verify_ballpark(&args[1..]);
        }
        "suite" => return suite::main_suite(&args[1..]),
        "motion" => return motion::main(&args[1..]),
        "verify"
            if args
                .get(1)
                .is_some_and(|p| motion::is_motion_manifest(Path::new(p))) =>
        {
            return motion::main_verify(Path::new(&args[1]));
        }
        "verify" => return suite::main_verify(&args[1..]),
        _ => {}
    }
    // A baseball preset is the ballpark generator (card MB-03a); its
    // `--motion cf-operated` is refused on every other preset.
    let preset_arg = args
        .windows(2)
        .rev()
        .find(|w| w[0] == "--preset")
        .map(|w| w[1].as_str());
    if preset_arg.and_then(crate::presets::family) == Some(crate::presets::Family::Ballpark) {
        return ballpark::main(args);
    }
    if args
        .windows(2)
        .any(|w| w[0] == "--motion" && w[1] == "cf-operated")
    {
        return Err(format!(
            "synth: --motion cf-operated needs a baseball preset (bsb-ncaa|bsb-nfhs|bsb-mlb)\n{USAGE}"
        ));
    }
    let (a, edits) = parse_calibration(args)?;
    fileio::require_tools()?;
    let (name, path) = resolve_preset_with(&a.preset, &a.params)?;
    let sport = load_sport(&path)?;
    if edits == shot::ShotEdits::default() {
        return Ok(run(&a, &name, &sport, &mut std::io::stderr())?.passes());
    }
    let (mut spec, field) = prepare(&sport, a.seed, a.frames, &a.options);
    spec.apply_calibration(&edits)?;
    let result = run_spec(
        &a,
        &name,
        &sport,
        &spec,
        &field,
        true,
        &mut std::io::stderr(),
    )?;
    Ok(result.passes())
}

/// `synth verify <SYN-BSB manifest> [--regenerate --clip <id>] [--threads
/// <n>]` (card MB-03a).
fn verify_ballpark(args: &[String]) -> Result<bool, String> {
    let path = Path::new(&args[0]);
    let mut regenerate = false;
    let mut clip = None;
    let mut threads = 0usize;
    let mut it = args[1..].iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--regenerate" => regenerate = true,
            "--clip" => clip = it.next().cloned(),
            "--threads" => {
                threads = it
                    .next()
                    .and_then(|v| v.parse().ok())
                    .ok_or("synth verify: --threads needs a whole number")?
            }
            other => return Err(format!("synth verify: unexpected argument '{other}'")),
        }
    }
    match (regenerate, clip) {
        (true, Some(id)) => ballpark::suite::main_regenerate(path, &id, threads),
        (true, None) => Err("synth verify --regenerate needs --clip <id>".into()),
        (false, _) => ballpark::suite::main_verify(path),
    }
}

/// Generates the clip, writes every output, measures and verifies it.
pub fn run(
    a: &Args,
    preset_name: &str,
    sport: &SportDefinition,
    log: &mut dyn Write,
) -> Result<RunResult, String> {
    let (mut spec, field) = prepare(sport, a.seed, a.frames, &a.options);
    if spec.motion == Motion::Sweep {
        spec.apply_calibration(&shot::ShotEdits::default())?;
    }
    run_spec(a, preset_name, sport, &spec, &field, true, log)
}

/// [`run`] for a prepared shot (`synth suite` edits the generated
/// [`ShotSpec`] before rendering). `fileio` false skips the T-FILEIO checks
/// (reported NOT RUN in `summary.json`).
pub fn run_spec(
    a: &Args,
    preset_name: &str,
    sport: &SportDefinition,
    spec: &ShotSpec,
    field: &FieldModel,
    fileio: bool,
    log: &mut dyn Write,
) -> Result<RunResult, String> {
    let t_start = Instant::now();
    let mut timing = Timing::default();
    spec.optics
        .check()
        .map_err(|e| format!("synthetic optics fail LensProfile::check: {e}"))?;
    let scene = Scene::new(spec, field);
    let raster = spec.raster;
    let window = Window::full(raster);
    let io = |e: std::io::Error, what: &str| format!("{what}: {e}");

    prepare_out_dir(&a.out)?;
    let mut clip = truth::clip_json(
        &scene,
        preset_name,
        sport.id(),
        "fnv1a64 over the Planar16 bytes (Y', Cb, Cr planes, little-endian u16)",
    );
    // `--param` overrides, so `eval clip` rebuilds the same sport (M2-11).
    clip["preset"]["params"] = json!(
        a.params
            .iter()
            .map(|(n, v)| json!({ "name": n, "value": v }))
            .collect::<Vec<_>>()
    );
    if let Some(sweep) = spec.sweep_json() {
        clip["sweep"] = sweep;
    }
    let with_reflection = spec.court.is_some();
    if with_reflection {
        std::fs::create_dir_all(a.out.join("reflection")).map_err(|e| io(e, "reflection"))?;
        clip["reflection"] = json!({
            "file": "reflection/NNNNNN.pgm",
            "format": "binary PGM P5, maxval 65535, big-endian u16",
            "definition": "the reflection mask (D-038 d): (1/K) sum over subframes of w * (share of mirrored rays meeting a player + the lights' highlight), times (1 - occluder weight); floor in the matte, quantised once: round(r * 65535)",
        });
    }
    write_json(&a.out.join("clip.json"), &clip)?;

    let mov_path = a.out.join("clip.mov");
    let mut writer = mov::MovWriter::create(&mov_path, raster.width, raster.height)
        .map_err(|e| io(e, "clip.mov"))?;
    let mut truth_file = std::io::BufWriter::new(
        std::fs::File::create(a.out.join("truth.jsonl")).map_err(|e| io(e, "truth.jsonl"))?,
    );
    let sheet_frames = sheet::select_frames(a.frames);
    let mut tiles: Vec<Option<sheet::Tile>> = vec![None; sheet::TILES];
    let mut hashes = Vec::with_capacity(a.frames as usize);
    let mut reprojection = measure::Measurement::default();
    let mut fallback_px = 0u64;
    let mut unusable_px = 0u64;
    let mut subframes_total = 0u64;
    let mut paint_frames = std::collections::BTreeMap::new();
    let mut paints_per_frame = Vec::with_capacity(a.frames as usize);
    let mut centre_speed = Vec::with_capacity(a.frames as usize);
    let (mut reflection_sum, mut reflection_n, mut reflection_px) = (0.0_f64, 0u64, 0u64);
    let mut v210 = Vec::new();

    for n in 0..a.frames {
        let t0 = Instant::now();
        let full = raster::render_frame(&scene, n, Shading::Full, window, a.threads)?;
        let planar = colour::to_planar(
            &full.rgb,
            raster.width,
            raster.height,
            Some((spec.seed, n, &spec.noise)),
        );
        let t1 = Instant::now();
        timing.render_s += (t1 - t0).as_secs_f64();

        let hash = planar.fnv1a64();
        hashes.push(hash);
        colour::pack_v210(&planar, &mut v210);
        writer.write_frame(&v210).map_err(|e| io(e, "clip.mov"))?;
        write_matte_pgm(
            &a.out.join(format!("matte/{n:06}.pgm")),
            &full.matte,
            raster.width,
            raster.height,
        )
        .map_err(|e| io(e, "matte"))?;
        if with_reflection {
            write_matte_pgm(
                &a.out.join(format!("reflection/{n:06}.pgm")),
                &full.reflection,
                raster.width,
                raster.height,
            )
            .map_err(|e| io(e, "reflection"))?;
            reflection_sum += full.reflection.iter().sum::<f64>();
            reflection_n += full.reflection.len() as u64;
            reflection_px += full.reflection_px;
        }
        let t2 = Instant::now();
        timing.write_s += (t2 - t1).as_secs_f64();

        let (clean, m, clean_hash) = measure_clean(&scene, n, window, a.threads)?;
        reprojection.merge(&m);
        let t3 = Instant::now();
        timing.measure_s += (t3 - t2).as_secs_f64();

        let cam = spec
            .camera_at(frame_time_s(n))
            .ok_or("frame camera unavailable")?;
        let vis = truth::visibility(&scene, &clean, &full.matte);
        let mut painted = 0u32;
        for v in &vis {
            if v.coverage_px >= PAINT_PRESENT_PX {
                *paint_frames.entry(v.id.clone()).or_insert(0) += 1;
                painted += 1;
            }
        }
        paints_per_frame.push(painted);
        centre_speed.push(centre_speed_px(spec, n));
        let mut line = truth::frame_json(
            &full,
            &cam,
            &spec.mount_at(frame_time_s(n)),
            [hash, clean_hash],
            &vis,
        );
        // Locked-camera truth (card M2-14, ACCEPTANCE T-STILL): the view's
        // displacement against the calibrated view, frame 0's true camera.
        // Court clips only, so turf clips keep their bytes.
        if spec.court.is_some()
            && let Some(cam0) = spec.camera_at(frame_time_s(0))
        {
            line["view_displacement_px"] =
                match shot::view_displacement_px(&cam0, &cam, &spec.surface) {
                    Some((median, max)) => json!({ "median": median, "max": max }),
                    None => Value::Null,
                };
        }
        // Lighting flicker truth (card M2-14): the frame's light gain,
        // written only when the shot flickers.
        if spec.light_flicker.is_some() {
            line["light_gain"] = json!(spec.light_gain(n));
        }
        serde_json::to_writer(&mut truth_file, &line).map_err(|e| format!("truth.jsonl: {e}"))?;
        truth_file
            .write_all(b"\n")
            .map_err(|e| io(e, "truth.jsonl"))?;
        fallback_px += full.fallback_px;
        unusable_px += full.unusable_px;
        subframes_total += u64::from(full.subframes);
        if a.contact_sheet.is_some()
            && let Some(slot) = sheet_frames.iter().position(|&f| f == n)
            && tiles[slot].is_none()
        {
            tiles[slot] = Some(sheet::make_tile(&planar, &full.matte, &scene, &cam));
        }
        timing.write_s += t3.elapsed().as_secs_f64();
        if n % 10 == 9 || n + 1 == a.frames {
            let _ = writeln!(
                log,
                "synth: frame {}/{} K={} reprojection max {:.4} px (n={}) {:.2} s",
                n + 1,
                a.frames,
                full.subframes,
                reprojection.error_px.max,
                reprojection.error_px.count,
                t_start.elapsed().as_secs_f64()
            );
        }
    }
    truth_file.flush().map_err(|e| io(e, "truth.jsonl"))?;
    let mov_bytes = writer.finish().map_err(|e| io(e, "clip.mov"))?;

    let t4 = Instant::now();
    let (probe, decode) = if fileio {
        let probe = fileio::ffprobe(&mov_path)?;
        let decode = fileio::decode_and_compare(
            &mov_path,
            &hashes,
            colour::Planar::byte_len(raster.width, raster.height),
        )?;
        (Some(probe), Some(decode))
    } else {
        (None, None)
    };
    let probe_problems = probe.as_ref().map_or_else(Vec::new, |p| {
        fileio::probe_problems(
            p,
            u64::from(a.frames),
            u64::from(raster.width),
            u64::from(raster.height),
        )
    });
    let decode_problems = decode
        .as_ref()
        .map_or_else(Vec::new, |d| d.problems(u64::from(a.frames)));
    timing.verify_s = t4.elapsed().as_secs_f64();
    timing.total_s = t_start.elapsed().as_secs_f64();

    if let Some(p) = &a.contact_sheet {
        sheet::write_ppm(p, &tiles).map_err(|e| io(e, "contact sheet"))?;
    }

    let result = RunResult {
        frames: a.frames,
        reprojection,
        fileio_run: fileio,
        probe_problems,
        decode_problems,
        fallback_px,
        unusable_px,
        subframes_total,
        paint_frames,
        paints_per_frame,
        centre_speed_px: centre_speed,
        reflection: with_reflection.then(|| {
            (
                if reflection_n == 0 {
                    0.0
                } else {
                    reflection_sum / reflection_n as f64
                },
                reflection_px,
            )
        }),
        timing,
        mov_bytes,
    };
    let summary = summary_json(a, &result, probe.as_ref(), decode.as_ref(), &sizes(&a.out)?);
    write_json(&a.out.join("summary.json"), &summary)?;
    report(log, &result, probe.as_ref().zip(decode.as_ref()));
    Ok(result)
}

/// The clean measurement pass of frame `n` and its reprojection result.
pub fn measure_clean(
    scene: &Scene<'_>,
    n: u32,
    window: Window,
    threads: usize,
) -> Result<(FrameOut, measure::Measurement, u64), String> {
    let (clean, planar) = clean_pass(scene, n, window, threads)?;
    let cam = scene
        .spec
        .camera_at(frame_time_s(n))
        .ok_or("frame camera unavailable")?;
    let m = measure::measure_frame(scene, &cam, &planar.y, &window, &clean.touches);
    Ok((clean, m, planar.fnv1a64()))
}

/// The clean pass of frame `n` (D7: uniform turf, white paint, one
/// subframe at the frame time, no noise) and its 10-bit planar picture.
/// `truth.jsonl` records the picture's hash (`clean_planar16_fnv1a64`), so
/// `eval synline` can prove it measures the same rendering.
pub fn clean_pass(
    scene: &Scene<'_>,
    n: u32,
    window: Window,
    threads: usize,
) -> Result<(FrameOut, colour::Planar), String> {
    let clean = raster::render_frame(scene, n, Shading::Clean, window, threads)?;
    let planar = colour::to_planar(&clean.rgb, window.width, window.height, None);
    Ok((clean, planar))
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(v).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

/// Sizes of the outputs, bytes.
fn sizes(out: &Path) -> Result<Value, String> {
    let size = |name: &str| -> Result<u64, String> {
        std::fs::metadata(out.join(name))
            .map(|m| m.len())
            .map_err(|e| format!("{name}: {e}"))
    };
    let mut matte_total = 0u64;
    let mut matte_files = 0u64;
    for e in std::fs::read_dir(out.join("matte")).map_err(|e| format!("matte: {e}"))? {
        let e = e.map_err(|e| format!("matte: {e}"))?;
        matte_total += e.metadata().map_err(|e| format!("matte: {e}"))?.len();
        matte_files += 1;
    }
    Ok(json!({
        "clip_mov_bytes": size("clip.mov")?,
        "clip_json_bytes": size("clip.json")?,
        "truth_jsonl_bytes": size("truth.jsonl")?,
        "matte_files": matte_files,
        "matte_bytes": matte_total,
    }))
}

fn stats_json(s: &measure::Stats) -> Value {
    json!({ "n": s.count, "max_px": s.max, "rms_px": s.rms() })
}

fn summary_json(
    a: &Args,
    r: &RunResult,
    probe: Option<&fileio::Probe>,
    decode: Option<&fileio::Decode>,
    sizes: &Value,
) -> Value {
    let e = &r.reprojection.excluded;
    let fileio = match (probe, decode) {
        (Some(probe), Some(decode)) => {
            let pass = r.probe_problems.is_empty() && r.decode_problems.is_empty();
            json!({
                "status": if pass { "PASS" } else { "FAIL" },
                "pass": pass,
                "ffprobe": probe.raw,
                "ffprobe_problems": r.probe_problems,
                "decode": {
                    "frames_decoded": decode.frames_decoded,
                    "hashes_matched": decode.matched,
                    "mismatched_frames": decode.mismatched,
                    "trailing_bytes": decode.trailing_bytes,
                },
                "decode_problems": r.decode_problems,
            })
        }
        _ => json!({ "status": "NOT RUN", "reason": fileio::NOT_RUN_REASON }),
    };
    json!({
        "format": "notele-synth-summary",
        "format_version": truth::FORMAT_VERSION,
        "seed": a.seed,
        "preset": a.preset,
        "frames": r.frames,
        "threads": if a.threads == 0 { std::thread::available_parallelism().map_or(1, |n| n.get()) } else { a.threads },
        "pass": r.passes(),
        "timing": {
            "note": "timings vary between runs; every other file is deterministic",
            "total_s": r.timing.total_s,
            "fps": f64::from(r.frames) / r.timing.total_s.max(1e-9),
            "render_s": r.timing.render_s,
            "measure_s": r.timing.measure_s,
            "write_s": r.timing.write_s,
            "verify_s": r.timing.verify_s,
        },
        "subframes_total": r.subframes_total,
        "fallback_px": r.fallback_px,
        "unusable_px": r.unusable_px,
        "reprojection": {
            "limit_px": measure::MAX_ERROR_PX,
            "pass": r.reprojection.passes(),
            "error": stats_json(&r.reprojection.error_px),
            "stripes_visited": r.reprojection.stripes,
            "excluded": {
                "off_raster": e.off_raster,
                "off_radius": e.off_radius,
                "second_marking": e.second_marking,
                "near_end": e.near_end,
                "no_crossing": e.no_crossing,
                "zero_coverage": e.zero_coverage,
                "thin": e.thin,
            },
            "thin_centroid_informational": stats_json(&r.reprojection.thin_error_px),
            "centre_line_informational": stats_json(&r.reprojection.centre_line_px),
            "arcs_visited": r.reprojection.arcs,
            "arc_error": stats_json(&r.reprojection.arc_error_px),
            "arc_thin_centroid_informational": stats_json(&r.reprojection.arc_thin_error_px),
        },
        "fileio": fileio,
        "sizes": sizes,
    })
}

fn report(
    log: &mut dyn Write,
    r: &RunResult,
    fileio_values: Option<(&fileio::Probe, &fileio::Decode)>,
) {
    let m = &r.reprojection;
    let e = &m.excluded;
    let _ = writeln!(
        log,
        "synth: reprojection n={} max={:.5} px rms={:.5} px (limit {}; of which arcs n={} max={:.5} rms={:.5}, arc thin n={}; against the centre line, informational: max {:.4} rms {:.4}) excluded: raster {} radius {} second {} end {} no-crossing {} zero-coverage {} thin {} (thin centroid n={} max={:.4} rms={:.4}); fallback px {} unusable px {}; subframes {}",
        m.error_px.count,
        m.error_px.max,
        m.error_px.rms(),
        measure::MAX_ERROR_PX,
        m.arc_error_px.count,
        m.arc_error_px.max,
        m.arc_error_px.rms(),
        m.arc_thin_error_px.count,
        m.centre_line_px.max,
        m.centre_line_px.rms(),
        e.off_raster,
        e.off_radius,
        e.second_marking,
        e.near_end,
        e.no_crossing,
        e.zero_coverage,
        e.thin,
        m.thin_error_px.count,
        m.thin_error_px.max,
        m.thin_error_px.rms(),
        r.fallback_px,
        r.unusable_px,
        r.subframes_total,
    );
    if let Some((p, d)) = fileio_values {
        let _ = writeln!(
            log,
            "synth: T-FILEIO {}: {}",
            if r.probe_problems.is_empty() && r.decode_problems.is_empty() {
                "PASS"
            } else {
                "FAIL"
            },
            fileio::values_line(p, d, u64::from(r.frames))
        );
    }
    for p in &r.probe_problems {
        let _ = writeln!(log, "synth: T-FILEIO ffprobe: {p}");
    }
    for p in &r.decode_problems {
        let _ = writeln!(log, "synth: T-FILEIO decode: {p}");
    }
    if !r.fileio_run {
        let _ = writeln!(log, "synth: T-FILEIO NOT RUN: {}", fileio::NOT_RUN_REASON);
    }
    let t = &r.timing;
    let _ = writeln!(
        log,
        "synth: {} frames in {:.2} s ({:.2} fps): render {:.2} s, measure {:.2} s, write {:.2} s, verify {:.2} s; clip.mov {} bytes; {}",
        r.frames,
        t.total_s,
        f64::from(r.frames) / t.total_s.max(1e-9),
        t.render_s,
        t.measure_s,
        t.write_s,
        t.verify_s,
        r.mov_bytes,
        if r.passes() { "PASS" } else { "FAIL" }
    );
}
