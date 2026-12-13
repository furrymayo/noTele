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
pub mod format;
mod server;
mod simulate;
pub mod snap;

#[cfg(test)]
mod tests;

use check::{FieldIndex, MISS_KINDS, SynthTruth, TRUTH_LIMIT_PX, stats, validate};
use clip::ClipSource;
use format::{Annotations, ClipRef, SportRef};
use notele_core::field::SurfaceModel;
use notele_core::sport::{LoadOptions, SportDefinition};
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
/// directory without a config file. `basketball` has presets: the names
/// `bb-ncaa`, `bb-nfhs` and `bb-nba` load it with that preset (docs/SPEC.md
/// §9.2, card M2-11).
const BUILTIN_SPORTS: [(&str, &str); 5] = [
    ("ncaa", include_str!("../../../../data/sports/ncaa.toml")),
    ("nfl", include_str!("../../../../data/sports/nfl.toml")),
    ("nfhs", include_str!("../../../../data/sports/nfhs.toml")),
    ("toy", include_str!("../../../../data/sports/toy.toml")),
    (
        "basketball",
        include_str!("../../../../data/sports/basketball.toml"),
    ),
];

/// The court names: `bb-<preset>` is the built-in `basketball` file loaded
/// with `--preset <preset>`.
const COURT_PREFIX: &str = "bb-";

const USAGE: &str = "\
usage:
  notele-tools annotate <clip> [--sport <preset|bb-ncaa|bb-nfhs|bb-nba|file.toml>] [--frames <list>]
                        [--out <file.json>] [--port <n>] [--no-browser]
  notele-tools annotate check <file.json> [--sport <preset|file.toml>] [--clip <synth clip dir>]
  notele-tools annotate simulate <synth clip dir> [--frames <list>] [--click-error <px>]
                        [--seed <n>] [--out <file.json>]

<clip> is a video file or a `synth` clip directory. --frames takes frame
numbers counted from 0: `0,30,120-180:30`. Default: 8 evenly spaced frames,
plus any already annotated.

Sports: the football presets ncaa, nfl, nfhs (and toy), or a court by name
(bb-ncaa, bb-nfhs, bb-nba: data/sports/basketball.toml with that preset).
On a court the arcs (centre_circle, free_throw_circle, three_point_arc,
restricted_area_arc) are traced with the Line tool and crossed with a stripe
or another arc; where the two meet twice (a circle and a line) the field map
numbers the two crossings and the point records `which` one. Paint darker
than the floor is snapped like lighter paint.";

struct Opts {
    positional: Vec<String>,
    sport: Option<String>,
    frames: Option<String>,
    out: Option<PathBuf>,
    port: u16,
    no_browser: bool,
    clip: Option<PathBuf>,
    click_error: f64,
    seed: u64,
}

fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        positional: Vec::new(),
        sport: None,
        frames: None,
        out: None,
        port: DEFAULT_PORT,
        no_browser: false,
        clip: None,
        click_error: DEFAULT_CLICK_ERROR_PX,
        seed: 1,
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
/// preset). `--param` overrides are not taken here: the annotation file
/// records a preset name only, and venue overrides come with venue files
/// (card M2-03).
pub fn load_sport(name: &str) -> Result<(SportDefinition, String), String> {
    let mut options = LoadOptions::default();
    let (origin, text, recorded) = if let Some((n, t)) =
        BUILTIN_SPORTS.iter().find(|(n, _)| *n == name)
    {
        ((*n).to_owned(), (*t).to_owned(), None)
    } else if let Some(court) = name
        .strip_prefix(COURT_PREFIX)
        .filter(|c| !c.is_empty())
        .and_then(|c| {
            BUILTIN_SPORTS
                .iter()
                .find(|(n, _)| *n == "basketball")
                .map(|(_, t)| (c, *t))
        })
    {
        options.preset = Some(court.0.to_owned());
        (
            "basketball".to_owned(),
            court.1.to_owned(),
            Some(name.to_owned()),
        )
    } else if Path::new(name).is_file() {
        let text = std::fs::read_to_string(name).map_err(|e| format!("{name}: {e}"))?;
        (name.to_owned(), text, None)
    } else {
        let names: Vec<&str> = BUILTIN_SPORTS.iter().map(|(n, _)| *n).collect();
        return Err(format!(
            "--sport `{name}` is neither a built-in preset ({}), a court name (bb-ncaa, bb-nfhs, bb-nba) nor a file",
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

/// The sport for a clip: `--sport`, else a synthetic clip's own preset,
/// else `ncaa`.
fn sport_for(
    opt: Option<&str>,
    synth: Option<&SynthTruth>,
) -> Result<(SportDefinition, String), String> {
    match (opt, synth) {
        (Some(s), _) => load_sport(s),
        (None, Some(t)) => load_sport(&t.preset),
        (None, None) => load_sport("ncaa"),
    }
}

fn empty_annotations(c: &ClipSource, sport: &SportDefinition, preset: &str) -> Annotations {
    Annotations {
        clip: ClipRef {
            path: c.rel.clone(),
            frames: c.frames,
            width: c.width,
            height: c.height,
            rate_num: c.rate_num,
            rate_den: c.rate_den,
        },
        sport: SportRef {
            id: sport.id().to_owned(),
            preset: preset.to_owned(),
        },
        frames: BTreeMap::new(),
    }
}

/// The annotations to start from: the existing file (which must be for
/// this clip and sport), else empty.
fn start_from(out: &Path, base: Annotations, idx: &FieldIndex) -> Result<Annotations, String> {
    if !out.exists() {
        return Ok(base);
    }
    let a = format::read(out)?;
    if a.clip != base.clip {
        return Err(format!(
            "{} is for another clip or a different version of it ({} vs {}); give --out",
            out.display(),
            a.clip.path,
            base.clip.path
        ));
    }
    if a.sport.id != base.sport.id {
        return Err(format!(
            "{} uses sport `{}`, not `{}`; give --sport {}",
            out.display(),
            a.sport.id,
            base.sport.id,
            a.sport.preset
        ));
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
    let truth = match &clip.synth_dir {
        Some(d) => SynthTruth::open(d)?,
        None => None,
    };
    let (sport, preset) = sport_for(o.sport.as_deref(), truth.as_ref())?;
    let idx = field_index(&sport);
    let out = o.out.clone().unwrap_or_else(|| clip.default_out(ANN_DIR));
    let ann = start_from(&out, empty_annotations(&clip, &sport, &preset), &idx)?;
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
        "annotate: sport {} ({preset}); saving to {}",
        sport.id(),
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
        for m in misses.iter().filter(|m| m.error_px > 0.6 * TRUTH_LIMIT_PX) {
            eprintln!(
                "debug error: frame {} {}: {:.3} px",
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
    let truth = match &o.clip {
        Some(c) => Some(
            SynthTruth::open(c)?
                .ok_or_else(|| format!("{}: not a synth clip directory", c.display()))?,
        ),
        None => None,
    };
    let preset = o.sport.clone().unwrap_or_else(|| a.sport.preset.clone());
    let (sport, _) = load_sport(&preset)?;
    let idx = field_index(&sport);
    let problems = validate(&a, &idx);
    let (mut p, mut s, mut occ) = (0, 0, 0);
    for f in a.frames.values() {
        p += f.spots.len();
        s += f.traces.iter().map(|t| t.samples.len()).sum::<usize>();
        occ += f.occluders.len();
    }
    println!(
        "annotate check {file}: {} frames, {p} points, {s} line samples, {occ} occluders",
        a.frames.len()
    );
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
    let (sport, preset) = sport_for(o.sport.as_deref(), Some(&truth))?;
    let idx = field_index(&sport);
    let out = o
        .out
        .clone()
        .unwrap_or_else(|| clip.default_out(&format!("{ANN_DIR}-simulated")));
    let frames = clip::choose_frames(o.frames.as_deref(), clip.frames)?;
    let lumas = simulate::load_lumas(&clip, &frames)?;
    let base = empty_annotations(&clip, &sport, &preset);
    let (a, counts) = simulate::simulate(
        &clip,
        &truth,
        &idx,
        base,
        &frames,
        &lumas,
        o.click_error,
        o.seed,
    );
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
