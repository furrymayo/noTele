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
//! reproject every rendered stripe centre within 0.05 px on the clean
//! render ([`measure`]), and the file must pass the T-FILEIO checks
//! ([`fileio`]). Exit 1 if either fails; exit 2 for usage errors or a
//! missing `ffprobe`/`ffmpeg`.
//!
//! Every output byte is a pure function of the seed, the preset and the
//! flags on one host and toolchain (D-022): rerunning reproduces the files
//! bit for bit, and the thread count changes nothing.

pub mod colour;
pub mod coverage;
pub mod fileio;
pub mod hash;
pub mod measure;
pub mod mov;
pub mod raster;
pub mod sheet;
pub mod shot;
pub mod truth;

#[cfg(test)]
mod tests;

use notele_core::field::FieldModel;
use notele_core::sport::SportDefinition;
use raster::{FrameOut, Scene, Shading, Window};
use serde_json::{Value, json};
use shot::{Motion, Options, ShotSpec, SurfaceChoice, frame_time_s};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const USAGE: &str = "\
synth --out <dir> [--preset ncaa|nfl|nfhs|toy|<file.toml>] [--seed <n>] [--frames <n>]
      [--motion static|pan|zoom|whip|mixed] [--occluders <n>] [--surface flat|crown[:<height_m>]]
      [--noise <sigma_y_codes>] [--no-blur] [--no-shadows] [--threads <n>]
      [--contact-sheet <file.ppm>]";

/// Parsed command line.
#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub out: PathBuf,
    pub preset: String,
    pub seed: u64,
    pub frames: u32,
    pub options: Options,
    pub threads: usize,
    pub contact_sheet: Option<PathBuf>,
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = None;
    let mut preset = "ncaa".to_owned();
    let mut seed = 1u64;
    let mut frames = 120u32;
    let mut options = Options::default();
    let mut threads = 0usize;
    let mut contact_sheet = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| -> Result<&String, String> {
            it.next()
                .ok_or_else(|| format!("synth: {flag} needs a value"))
        };
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--preset" => preset = value("--preset")?.clone(),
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
    Ok(Args {
        out,
        preset,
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

/// Resolves `--preset`: a name under `data/sports/` of the workspace, or a
/// path to a `.toml` file. Returns `(display name, path)`.
pub fn resolve_preset(preset: &str) -> Result<(String, PathBuf), String> {
    let p = Path::new(preset);
    if preset.ends_with(".toml") || p.is_file() {
        let name = p
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| preset.to_owned());
        return Ok((name, p.to_path_buf()));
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
    let path = root.join("data/sports").join(format!("{preset}.toml"));
    if !path.is_file() {
        return Err(format!(
            "synth: preset '{preset}' not found at {}",
            path.display()
        ));
    }
    Ok((preset.to_owned(), path))
}

/// Loads the sport definition at `path`.
pub fn load_sport(path: &Path) -> Result<SportDefinition, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    SportDefinition::from_toml_str(&path.to_string_lossy(), &text).map_err(|errors| {
        let lines: Vec<String> = errors.errors.iter().map(|e| e.to_string()).collect();
        format!(
            "{}: invalid sport file:\n{}",
            path.display(),
            lines.join("\n")
        )
    })
}

/// Builds the shot and field model for a preset and options.
pub fn prepare(
    sport: &SportDefinition,
    seed: u64,
    frames: u32,
    options: &Options,
) -> (ShotSpec, FieldModel) {
    let nominal = sport.field_model(notele_core::field::SurfaceModel::Flat, 0);
    let dims = coverage::field_dims(&nominal);
    let spec = ShotSpec::generate(seed, frames, dims, options);
    let field = sport.field_model(spec.surface.clone(), 0);
    (spec, field)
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
    pub probe_problems: Vec<String>,
    pub decode_problems: Vec<String>,
    pub fallback_px: u64,
    pub unusable_px: u64,
    pub subframes_total: u64,
    pub timing: Timing,
    pub mov_bytes: u64,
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
    let a = parse(args)?;
    fileio::require_tools()?;
    let (name, path) = resolve_preset(&a.preset)?;
    let sport = load_sport(&path)?;
    let result = run(&a, &name, &sport, &mut std::io::stderr())?;
    Ok(result.passes())
}

/// Generates the clip, writes every output, measures and verifies it.
pub fn run(
    a: &Args,
    preset_name: &str,
    sport: &SportDefinition,
    log: &mut dyn Write,
) -> Result<RunResult, String> {
    let t_start = Instant::now();
    let mut timing = Timing::default();
    let (spec, field) = prepare(sport, a.seed, a.frames, &a.options);
    spec.optics
        .check()
        .map_err(|e| format!("synthetic optics fail LensProfile::check: {e}"))?;
    let scene = Scene::new(&spec, &field);
    let raster = spec.raster;
    let window = Window::full(raster);
    let io = |e: std::io::Error, what: &str| format!("{what}: {e}");

    prepare_out_dir(&a.out)?;
    let clip = truth::clip_json(
        &scene,
        preset_name,
        sport.id(),
        "fnv1a64 over the Planar16 bytes (Y', Cb, Cr planes, little-endian u16)",
    );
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
        let t2 = Instant::now();
        timing.write_s += (t2 - t1).as_secs_f64();

        let (clean, m) = measure_clean(&scene, n, window, a.threads)?;
        reprojection.merge(&m);
        let t3 = Instant::now();
        timing.measure_s += (t3 - t2).as_secs_f64();

        let cam = spec
            .camera_at(frame_time_s(n))
            .ok_or("frame camera unavailable")?;
        let vis = truth::visibility(&scene, &clean, &full.matte);
        let line = truth::frame_json(&full, &cam, hash, &vis);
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
    let probe = fileio::ffprobe(&mov_path)?;
    let probe_problems = fileio::probe_problems(
        &probe,
        u64::from(a.frames),
        u64::from(raster.width),
        u64::from(raster.height),
    );
    let decode = fileio::decode_and_compare(
        &mov_path,
        &hashes,
        colour::Planar::byte_len(raster.width, raster.height),
    )?;
    let decode_problems = decode.problems(u64::from(a.frames));
    timing.verify_s = t4.elapsed().as_secs_f64();
    timing.total_s = t_start.elapsed().as_secs_f64();

    if let Some(p) = &a.contact_sheet {
        sheet::write_ppm(p, &tiles).map_err(|e| io(e, "contact sheet"))?;
    }

    let result = RunResult {
        frames: a.frames,
        reprojection,
        probe_problems,
        decode_problems,
        fallback_px,
        unusable_px,
        subframes_total,
        timing,
        mov_bytes,
    };
    let summary = summary_json(a, &result, &probe, &decode, &sizes(&a.out)?);
    write_json(&a.out.join("summary.json"), &summary)?;
    report(log, &result);
    Ok(result)
}

/// The clean measurement pass of frame `n` and its reprojection result.
pub fn measure_clean(
    scene: &Scene<'_>,
    n: u32,
    window: Window,
    threads: usize,
) -> Result<(FrameOut, measure::Measurement), String> {
    let clean = raster::render_frame(scene, n, Shading::Clean, window, threads)?;
    let planar = colour::to_planar(&clean.rgb, window.width, window.height, None);
    let cam = scene
        .spec
        .camera_at(frame_time_s(n))
        .ok_or("frame camera unavailable")?;
    let m = measure::measure_frame(scene, &cam, &planar.y, &window, &clean.touches);
    Ok((clean, m))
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
    probe: &fileio::Probe,
    decode: &fileio::Decode,
    sizes: &Value,
) -> Value {
    let e = &r.reprojection.excluded;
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
        },
        "fileio": {
            "pass": r.probe_problems.is_empty() && r.decode_problems.is_empty(),
            "ffprobe": probe.raw,
            "ffprobe_problems": r.probe_problems,
            "decode": {
                "frames_decoded": decode.frames_decoded,
                "hashes_matched": decode.matched,
                "mismatched_frames": decode.mismatched,
                "trailing_bytes": decode.trailing_bytes,
            },
            "decode_problems": r.decode_problems,
        },
        "sizes": sizes,
    })
}

fn report(log: &mut dyn Write, r: &RunResult) {
    let m = &r.reprojection;
    let e = &m.excluded;
    let _ = writeln!(
        log,
        "synth: reprojection n={} max={:.5} px rms={:.5} px (limit {}; against the centre line, informational: max {:.4} rms {:.4}) excluded: raster {} radius {} second {} end {} no-crossing {} zero-coverage {} thin {} (thin centroid n={} max={:.4} rms={:.4}); fallback px {} unusable px {}; subframes {}",
        m.error_px.count,
        m.error_px.max,
        m.error_px.rms(),
        measure::MAX_ERROR_PX,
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
    for p in &r.probe_problems {
        let _ = writeln!(log, "synth: T-FILEIO ffprobe: {p}");
    }
    for p in &r.decode_problems {
        let _ = writeln!(log, "synth: T-FILEIO decode: {p}");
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
