//! `eval still --sweep`: the T-STILL ranges of ACCEPTANCE §10.4 swept by
//! injection (D-047 e, "M3-07 sweeps the ranges by injection"; the M3-07
//! follow-up card).
//!
//! `SYN-BB-GATEOFF` holds one point per T-STILL event class. Rendering a
//! clip per sweep point to disk would need about 125 GB, so the sweep
//! injects each disturbance into a locked, unoccluded `SYN-BB-GATEOFF`
//! base shot and renders its frames in memory with the suite's renderer
//! (`raster::render_frame` with full shading, `colour::to_planar` with the
//! shot's noise; the truth matte quantised as `write_matte_pgm` does).
//! Every point is then judged by the code `eval still` runs on a suite clip
//! ([`super::run_frames`]): the stillness check alone, the renderer's gate,
//! and the uninjected T-WRONG arm.
//!
//! Gate-off truth for every point comes from its own per-frame
//! `view_displacement_px` truth against frame 0 with the suite's rule
//! ([`suite::moved_runs`], over [`suite::LOCKED_MOVED_PX`]), never from the
//! point's label.
//!
//! Before any point runs, the sweep proves the injection path is the suite
//! clip: the base of `SYN-BB-GATEOFF/bb-ncaa-bump-s2501` with a 0.05 degree
//! bump injected must equal the suite row's shot, its derived gate-off
//! frames the manifest's, and every one of its 90 frames rendered in memory
//! the clip on disk (planar hash, luma, matte and truth displacement).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use notele_core::camera::CameraModel;
use notele_core::field::{FieldExtent, FieldModel, SurfaceModel};
use notele_core::sport::SportDefinition;
use serde_json::json;

use super::{
    Args, ClipInput, ClipOut, DiskFrames, FrameSource, Inject, STILL_CUT_BY_PX, STILL_FADE_BY_PX,
    SourceFrame, StillTally, gate_off_frames, resolve_suite, run_frames, still_lines, width_class,
};
use crate::eval::suite_job;
use crate::matte::clip::SynthClip;
use crate::synth::raster::{self, Scene, Shading, Window};
use crate::synth::shot::{Extender, MountDrift, MountShake, MountShift, ShotSpec, frame_time_s};
use crate::synth::suite::{self, ClipDef, Kind, Set, Suite};
use crate::synth::{colour, load_sport, resolve_preset_with};

/// Frames of a point before its disturbance begins (the step lands half
/// way between frames `ONSET - 1` and `ONSET`). 36 is the suite's bump
/// onset on its 90-frame rows (`2 / 5` of the clip), which the parity check
/// rebuilds.
pub(super) const ONSET: u32 = 36;

/// Frames judged after the event (a step) or after the first frame truly
/// displaced above the cut threshold (a drift): the gate's 3-frame
/// fade-out plus a margin of at least 10.
pub(super) const TAIL: u32 = 30;

/// Default cap on a point's clip length, frames (50 s): a drift slower
/// than the cap allows is reported as not reaching the threshold.
const MAX_FRAMES: u32 = 3000;

/// The suite clip the parity check rebuilds by injection.
const PARITY_ID: &str = "SYN-BB-GATEOFF/bb-ncaa-bump-s2501";

/// Default base shots: one wide, one medium (`SYN-BB-GATEOFF` seeds).
const DEFAULT_BASES: [u64; 2] = [2504, 2501];

/// One injected disturbance (ACCEPTANCE §10.4 T-STILL), on the mount's
/// pitch as the suite's rows put it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Disturb {
    /// A step of the mount's pitch, degrees (`MountShift`).
    Bump { deg: f64 },
    /// A drift of the mount's pitch, degrees per second (`MountDrift`).
    Drift { deg_s: f64 },
    /// A sinusoidal shake sized by its truth: the largest per-frame median
    /// view displacement is `px` (`MountShake`, roll share 0.3, as the
    /// suite's shake row).
    Shake { px: f64, hz: f64 },
    /// A zoom step, focal times `factor` (`Extender`).
    Zoom { factor: f64 },
}

/// One sweep point: its range and disturbance.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Sample {
    pub(super) range: &'static str,
    pub(super) d: Disturb,
}

impl Sample {
    fn label(&self) -> String {
        match self.d {
            Disturb::Bump { deg } => format!("bump-{deg}deg"),
            Disturb::Drift { deg_s } => format!("drift-{deg_s}deg-s"),
            Disturb::Shake { px, hz } => format!("shake-{px}px-{hz}hz"),
            Disturb::Zoom { factor } => format!("zoom-{factor}x"),
        }
    }
}

pub(super) const RANGES: [&str; 5] = [
    "bump",
    "drift",
    "shake amplitude",
    "shake frequency",
    "zoom",
];

/// The sweep points: at least five per range with both ends of the
/// ACCEPTANCE range (bump 0.02 to 1 degree, drift 0.002 to 0.05 degree per
/// second, shake 0.1 to 2 px at 1 to 10 Hz, zoom 0.5 % to 10 %), plus the
/// 2x extender step (`SYN-BB-GATEOFF/bb-ncaa-extender-s2510`'s event).
pub(super) fn points() -> Vec<Sample> {
    let mut v = Vec::new();
    for deg in [0.02, 0.05, 0.1, 0.2, 0.5, 1.0] {
        v.push(Sample {
            range: "bump",
            d: Disturb::Bump { deg },
        });
    }
    for deg_s in [0.002, 0.005, 0.01, 0.02, 0.05] {
        v.push(Sample {
            range: "drift",
            d: Disturb::Drift { deg_s },
        });
    }
    for px in [0.1, 0.25, 0.5, 1.0, 1.5, 2.0] {
        v.push(Sample {
            range: "shake amplitude",
            d: Disturb::Shake { px, hz: 4.0 },
        });
    }
    for (px, hz) in [
        (2.0, 1.0),
        (2.0, 2.0),
        (2.0, 4.0),
        (2.0, 7.0),
        (2.0, 10.0),
        (0.1, 1.0),
        (0.1, 10.0),
    ] {
        v.push(Sample {
            range: "shake frequency",
            d: Disturb::Shake { px, hz },
        });
    }
    for factor in [1.005, 1.01, 1.02, 1.05, 1.10, 2.0] {
        v.push(Sample {
            range: "zoom",
            d: Disturb::Zoom { factor },
        });
    }
    v
}

/// Puts the disturbance on a built locked shot, starting half way between
/// frames `onset - 1` and `onset` (the suite builder's rule for every
/// locked-camera row). `frames` is the clip length the shake is sized
/// over.
pub(super) fn inject(
    spec: &mut ShotSpec,
    d: Disturb,
    onset: u32,
    frames: u32,
) -> Result<(), String> {
    let t_s = suite::between_frames(onset);
    match d {
        Disturb::Bump { deg } => {
            spec.mount_shift = Some(MountShift {
                t_s,
                d_roll_rad: 0.0,
                d_pitch_rad: deg.to_radians(),
            });
        }
        Disturb::Drift { deg_s } => {
            spec.mount_drift = Some(MountDrift {
                t_s,
                roll_rate_rad_s: 0.0,
                pitch_rate_rad_s: deg_s.to_radians(),
            });
        }
        Disturb::Zoom { factor } => {
            spec.extender = Some(Extender { t_s, factor });
        }
        Disturb::Shake { px, hz } => {
            // The suite's shake sizing (`suite::build`, Kind::Shake): scale
            // the amplitude until the largest per-frame median view
            // displacement is `px`; two passes settle it.
            let focal_px = spec.ptz_at(frame_time_s(0)).focal_px;
            let mut shake = MountShake {
                t_s,
                amp_rad: px / focal_px,
                hz,
                roll_share: 0.3,
            };
            for _ in 0..2 {
                spec.mount_shake = Some(shake);
                let peak = suite::peak_view_displacement_px(spec, frames)
                    .ok_or("sweep: shake view displacement unavailable")?;
                if !peak.is_finite() || peak <= 0.0 {
                    return Err("sweep: the shake does not move the view".into());
                }
                shake.amp_rad *= px / peak;
            }
            spec.mount_shake = Some(shake);
        }
    }
    Ok(())
}

/// The truth's median view displacement of frame `n` against `cam0`
/// (`INFINITY` where it cannot be measured, as `truth.jsonl`'s `null`
/// reads).
fn true_disp(spec: &ShotSpec, cam0: &CameraModel, n: u32) -> f64 {
    spec.camera_at(frame_time_s(n))
        .and_then(|c| crate::synth::shot::view_displacement_px(cam0, &c, &spec.surface))
        .map_or(f64::INFINITY, |(median, _)| median)
}

/// The gate-off frames of a locked shot from its truth (D-047 e): the
/// view moved over [`suite::LOCKED_MOVED_PX`] against frame 0, or the
/// picture centre whipped; the suite builder's rule for a locked row.
fn truth_gate_off(spec: &ShotSpec, cam0: &CameraModel, frames: u32) -> BTreeSet<u32> {
    suite::moved_runs(spec, cam0, frames)
        .into_iter()
        .chain(suite::whip_runs(spec, frames))
        .flat_map(|(s, e)| s..e)
        .collect()
}

/// A step's or a shake's clip length: a step runs [`TAIL`] frames past its
/// onset, a shake two periods plus the tail.
fn step_frames(d: Disturb, onset: u32) -> u32 {
    let rate = 60_000.0 / 1001.0;
    match d {
        Disturb::Shake { hz, .. } => onset + (2.0 * rate / hz).ceil() as u32 + TAIL,
        _ => onset + TAIL,
    }
}

/// A point's clip length: [`step_frames`] for a step or a shake; a drift
/// runs until [`TAIL`] frames past the first frame truly above the cut
/// threshold, at most `max`.
fn clip_frames(probe: &ShotSpec, d: Disturb, onset: u32, max: u32) -> u32 {
    match d {
        Disturb::Drift { .. } => {
            let Some(cam0) = probe.camera_at(frame_time_s(0)) else {
                return max;
            };
            (onset..max)
                .find(|&n| true_disp(probe, &cam0, n) > STILL_CUT_BY_PX)
                .map_or(max, |n| (n + TAIL).min(max))
        }
        _ => step_frames(d, onset),
    }
}

/// A locked, unoccluded `SYN-BB-GATEOFF` row by seed: the only rows whose
/// shot is the generated one with a mount or zoom disturbance on it.
pub(super) fn gateoff_row(seed: u64) -> Result<ClipDef, String> {
    suite::clip_defs(Suite::Court, Set::Full)
        .into_iter()
        .find(|d| d.sub_suite == "SYN-BB-GATEOFF" && d.seed == seed)
        .filter(|d| {
            d.options.occluders == 0
                && matches!(
                    d.kind,
                    Kind::SmallBump
                        | Kind::MountShift
                        | Kind::Drift
                        | Kind::Shake
                        | Kind::ZoomMoved
                        | Kind::Extender
                )
        })
        .ok_or_else(|| {
            format!("sweep: s{seed} is not a locked, unoccluded SYN-BB-GATEOFF disturbance row")
        })
}

/// The row's shot without its disturbance, `frames` long.
pub(super) fn base_def(row: &ClipDef, frames: u32) -> ClipDef {
    let mut d = row.clone();
    d.kind = Kind::Plain;
    d.frames = frames;
    d.name = format!("{}-base-s{}", d.preset, d.seed);
    d
}

fn sport_for<'a>(
    d: &ClipDef,
    sports: &'a mut BTreeMap<String, SportDefinition>,
) -> Result<&'a SportDefinition, String> {
    let key = d.sport_key();
    if !sports.contains_key(&key) {
        let (_, path) = resolve_preset_with(d.preset, &d.params_owned())?;
        sports.insert(key.clone(), load_sport(&path)?);
    }
    sports
        .get(&key)
        .ok_or_else(|| format!("sweep: sport {key} not loaded"))
}

/// A shot rendered in memory by the suite's renderer.
struct MemFrames<'a> {
    scene: Scene<'a>,
    spec: &'a ShotSpec,
    extent: FieldExtent,
    cam0: CameraModel,
    threads: usize,
}

impl<'a> MemFrames<'a> {
    fn new(spec: &'a ShotSpec, field: &'a FieldModel, threads: usize) -> Result<Self, String> {
        Ok(MemFrames {
            scene: Scene::new(spec, field),
            spec,
            extent: field.extent,
            cam0: spec
                .camera_at(frame_time_s(0))
                .ok_or("sweep: frame 0 camera unavailable")?,
            threads,
        })
    }
}

impl FrameSource for MemFrames<'_> {
    fn size(&self) -> (u32, u32) {
        (self.spec.raster.width, self.spec.raster.height)
    }

    fn surface_extent(&self) -> (SurfaceModel, FieldExtent) {
        (self.spec.surface.clone(), self.extent)
    }

    fn frame(&mut self, n: u32) -> Result<SourceFrame, String> {
        let raster = self.spec.raster;
        let full = raster::render_frame(
            &self.scene,
            n,
            Shading::Full,
            Window::full(raster),
            self.threads,
        )?;
        let planar = colour::to_planar(
            &full.rgb,
            raster.width,
            raster.height,
            Some((self.spec.seed, n, &self.spec.noise)),
        );
        Ok(SourceFrame {
            planar_hash: planar.fnv1a64(),
            occluder: full
                .matte
                .iter()
                .map(|m| (m.clamp(0.0, 1.0) * 65535.0).round() as u16)
                .collect(),
            true_disp: true_disp(self.spec, &self.cam0, n),
            luma: planar.y,
        })
    }
}

struct SweepArgs {
    suite: PathBuf,
    bases: Vec<u64>,
    ranges: Vec<String>,
    max_frames: u32,
    threads: usize,
    jobs: usize,
    claim_sigma_px: f64,
    jsonl: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<SweepArgs, String> {
    let mut a = SweepArgs {
        suite: resolve_suite("SYN-BB"),
        bases: DEFAULT_BASES.to_vec(),
        ranges: Vec::new(),
        max_frames: MAX_FRAMES,
        threads: 0,
        jobs: 8,
        claim_sigma_px: super::CLAIM_SIGMA_PX,
        jsonl: None,
    };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        let mut val = |what: &str| it.next().cloned().ok_or(format!("{x}: missing {what}"));
        match x.as_str() {
            "--suite" => a.suite = resolve_suite(&val("suite")?),
            "--bases" => {
                a.bases = val("seeds")?
                    .split(',')
                    .map(|s| s.trim().trim_start_matches('s').parse::<u64>())
                    .collect::<Result<_, _>>()
                    .map_err(|_| "--bases: comma-separated SYN-BB-GATEOFF seeds")?;
            }
            "--range" => {
                let r = val("range")?;
                if !RANGES.contains(&r.as_str()) {
                    return Err(format!("--range {r}: one of {}", RANGES.join(", ")));
                }
                a.ranges.push(r);
            }
            "--max-frames" => {
                a.max_frames = val("frames")?
                    .parse()
                    .ok()
                    .filter(|n| *n > ONSET + TAIL)
                    .ok_or("--max-frames: a frame count above the onset and tail")?;
            }
            "--threads" => {
                a.threads = val("count")?.parse().map_err(|_| "--threads: a count")?;
            }
            "--jobs" => {
                a.jobs = val("count")?
                    .parse()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or("--jobs: a positive count")?;
            }
            "--claim-sigma-px" => {
                a.claim_sigma_px = val("pixels")?
                    .parse()
                    .ok()
                    .filter(|s: &f64| *s > 0.0 && s.is_finite())
                    .ok_or("--claim-sigma-px: a positive number of pixels")?;
            }
            "--jsonl" => a.jsonl = Some(PathBuf::from(val("file")?)),
            other => return Err(format!("unknown option {other}")),
        }
    }
    if a.bases.is_empty() {
        return Err("--bases: at least one seed".into());
    }
    if a.threads == 0 {
        // Render threads per worker: the machine shared by the workers.
        let cores = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
        a.threads = (cores / a.jobs).max(1);
    }
    Ok(a)
}

/// Proves the injection path is the suite clip (see the module notes).
fn parity(
    suite_root: &Path,
    sports: &mut BTreeMap<String, SportDefinition>,
    threads: usize,
) -> Result<String, String> {
    let m = suite::load_manifest(suite_root)?;
    let entry = m
        .clips()
        .iter()
        .find(|c| c["id"].as_str() == Some(PARITY_ID))
        .ok_or_else(|| format!("sweep parity: {PARITY_ID} not in {}", suite_root.display()))?;
    let job = suite_job(&m, entry, sports, None)?;
    if !job.problems.is_empty() {
        return Err(format!("sweep parity: {}", job.problems.join("; ")));
    }
    let row = gateoff_row(2501)?;
    let def = base_def(&row, row.frames);
    let built = suite::build(&def, sport_for(&def, sports)?)?;
    let mut spec = built.spec;
    inject(
        &mut spec,
        Disturb::Bump { deg: 0.05 },
        row.frames * 2 / 5,
        row.frames,
    )?;
    if spec != job.spec {
        return Err(format!(
            "sweep parity: the injected shot differs from {PARITY_ID}'s"
        ));
    }
    let cam0 = spec
        .camera_at(frame_time_s(0))
        .ok_or("sweep parity: frame 0 camera unavailable")?;
    let off = truth_gate_off(&spec, &cam0, row.frames);
    if off != gate_off_frames(entry) {
        return Err(format!(
            "sweep parity: gate-off frames from the truth {off:?} differ from the manifest's"
        ));
    }
    let mut disk = DiskFrames {
        id: job.id.clone(),
        clip: SynthClip::open(&job.dir)?,
    };
    let mut mem = MemFrames::new(&spec, &built.field, threads)?;
    if disk.surface_extent() != mem.surface_extent() {
        return Err("sweep parity: surface or field extent differs".into());
    }
    for n in 0..row.frames {
        let (a, b) = (disk.frame(n)?, mem.frame(n)?);
        if a != b {
            return Err(format!(
                "sweep parity: frame {n} differs (hash {:016x} vs {:016x}, luma equal {}, matte equal {}, truth {} vs {})",
                a.planar_hash,
                b.planar_hash,
                a.luma == b.luma,
                a.occluder == b.occluder,
                a.true_disp,
                b.true_disp
            ));
        }
    }
    Ok(format!(
        "sweep parity: {PARITY_ID} rebuilt by injection (0.05 deg bump at frame {}): shot identical, gate-off from truth identical ({} frames), {}/{} frames identical in memory and on disk (planar hash, luma, matte, truth displacement)",
        row.frames * 2 / 5,
        off.len(),
        row.frames,
        row.frames
    ))
}

/// One judged point.
struct Judged {
    point: Sample,
    seed: u64,
    width: String,
    frames: u32,
    peak_px: f64,
    out: ClipOut,
}

/// Per range: the T-STILL tally and the T-WRONG counts of its points.
#[derive(Default)]
struct RangeSum {
    points: u32,
    tally: StillTally,
    frames: u32,
    visible: u32,
    wrong: u32,
}

impl RangeSum {
    fn pass(&self) -> bool {
        self.tally.pass() && self.wrong == 0
    }
}

pub(super) fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let mut sports = BTreeMap::new();
    let parity_line = parity(&a.suite, &mut sports, 0)?;
    println!("{parity_line}");
    let run_args = Args {
        suites: Vec::new(),
        injects: vec![Inject::NONE],
        only: None,
        max_clips: None,
        verifier_sweep: false,
        claim_sigma_px: a.claim_sigma_px,
    };
    let mut jsonl = match &a.jsonl {
        Some(p) => Some(std::io::BufWriter::new(
            std::fs::File::create(p).map_err(|e| format!("{}: {e}", p.display()))?,
        )),
        None => None,
    };
    let pts: Vec<Sample> = points()
        .into_iter()
        .filter(|p| a.ranges.is_empty() || a.ranges.iter().any(|r| r == p.range))
        .collect();
    let mut tasks = Vec::new();
    for &seed in &a.bases {
        let row = gateoff_row(seed)?;
        sport_for(&row, &mut sports)?;
        for p in &pts {
            tasks.push((row.clone(), *p));
        }
    }
    // Points are independent: `--jobs` workers judge them in parallel
    // (each point's frames are rendered and judged in order on one worker;
    // the output does not depend on the worker count).
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::<(usize, Result<Judged, String>)>::new());
    let sports = &sports;
    std::thread::scope(|s| {
        for _ in 0..a.jobs.min(tasks.len()).max(1) {
            s.spawn(|| {
                loop {
                    let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let Some((row, p)) = tasks.get(i) else {
                        break;
                    };
                    let r = sports
                        .get(&row.sport_key())
                        .ok_or_else(|| format!("sweep: sport {} not loaded", row.sport_key()))
                        .and_then(|sport| judge(row, *p, sport, &a, &run_args));
                    if let Ok(j) = &r {
                        print_point(j);
                    }
                    if let Ok(mut d) = done.lock() {
                        d.push((i, r));
                    }
                }
            });
        }
    });
    let mut done = done.into_inner().map_err(|_| "sweep: a worker panicked")?;
    if done.len() != tasks.len() {
        return Err(format!(
            "sweep: {} of {} points judged",
            done.len(),
            tasks.len()
        ));
    }
    done.sort_by_key(|(i, _)| *i);
    let mut judged = Vec::new();
    for (_, r) in done {
        let j = r?;
        if let Some(w) = jsonl.as_mut() {
            write_point(w, &j)?;
        }
        judged.push(j);
    }
    if let Some(w) = jsonl.as_mut() {
        w.flush().map_err(|e| format!("jsonl: {e}"))?;
    }
    report(&judged, &a)
}

/// Builds, injects, renders and judges one sweep point.
fn judge(
    row: &ClipDef,
    p: Sample,
    sport: &SportDefinition,
    a: &SweepArgs,
    run_args: &Args,
) -> Result<Judged, String> {
    let seed = row.seed;
    let frames = if matches!(p.d, Disturb::Drift { .. }) {
        let probe_def = base_def(row, a.max_frames);
        let mut probe = suite::build(&probe_def, sport)?.spec;
        inject(&mut probe, p.d, ONSET, a.max_frames)?;
        clip_frames(&probe, p.d, ONSET, a.max_frames)
    } else {
        step_frames(p.d, ONSET)
    };
    let def = base_def(row, frames);
    let limit = sport.wrong_limit_m();
    let built = suite::build(&def, sport)?;
    let mut spec = built.spec;
    inject(&mut spec, p.d, ONSET, frames)?;
    let cam0 = spec
        .camera_at(frame_time_s(0))
        .ok_or("sweep: frame 0 camera unavailable")?;
    let gate_off = truth_gate_off(&spec, &cam0, frames);
    let peak_px = (0..frames)
        .map(|n| true_disp(&spec, &cam0, n))
        .fold(0.0_f64, f64::max);
    // The leaf names the event class (`event_kind`).
    let id = format!("sweep/{}-s{seed}/{}", row.preset, p.label());
    let input = ClipInput {
        id: &id,
        group: p.range,
        spec: &spec,
        field: &built.field,
        frames,
        wrong_limit_m: limit,
        gate_off,
    };
    let mut src = MemFrames::new(&spec, &built.field, a.threads)?;
    let out = run_frames(&input, &mut src, run_args)?;
    Ok(Judged {
        point: p,
        seed,
        width: width_class(out.focal_px),
        frames,
        peak_px,
        out,
    })
}

fn arm0(o: &ClipOut) -> super::Arm {
    o.arms
        .iter()
        .find(|(i, _)| *i == Inject::NONE)
        .map(|(_, arm)| arm.clone())
        .unwrap_or_default()
}

fn print_point(j: &Judged) {
    let s = &j.out.still;
    let arm = arm0(&j.out);
    println!(
        "point {} {} ({} s{}, focal {:.0} px): frames {}, truth peak {:.3} px, first >{STILL_FADE_BY_PX} px at {:?}, first >{STILL_CUT_BY_PX} px at {:?}; stillness alone: first fade/cut {:?}, fade on time {:?}, cut on time {:?}; gate: graphic on air {:?}, fade on time {:?}, cut on time {:?}, off after {:?} frames; still frames {} cuts {} fades {} (stillness alone cuts {} fades {}); T-WRONG visible {} wrong {}",
        j.point.range,
        j.point.label(),
        j.width,
        j.seed,
        j.out.focal_px,
        j.frames,
        j.peak_px,
        s.f_fade,
        s.f_cut,
        s.alone_first,
        s.alone_fade_ok,
        s.alone_cut_ok,
        s.on_air,
        s.fade_ok,
        s.cut_ok,
        s.fade_latency,
        s.still_frames,
        s.still_cuts,
        s.still_fades,
        s.alone_still_cuts,
        s.alone_still_fades,
        arm.visible,
        arm.wrong
    );
}

fn write_point(w: &mut dyn Write, j: &Judged) -> Result<(), String> {
    let s = &j.out.still;
    let arm = arm0(&j.out);
    let v = json!({
        "range": j.point.range,
        "point": j.point.label(),
        "seed": j.seed,
        "width": j.width,
        "focal_px": j.out.focal_px,
        "frames": j.frames,
        "onset": ONSET,
        "truth_peak_px": j.peak_px,
        "first_over_fade_px": s.f_fade,
        "first_over_cut_px": s.f_cut,
        "alone_fade_ok": s.alone_fade_ok,
        "alone_cut_ok": s.alone_cut_ok,
        "on_air": s.on_air,
        "gate_fade_ok": s.fade_ok,
        "gate_cut_ok": s.cut_ok,
        "fade_latency": s.fade_latency,
        "still_frames": s.still_frames,
        "gate_still_cuts": s.still_cuts,
        "gate_still_fades": s.still_fades,
        "alone_still_cuts": s.alone_still_cuts,
        "alone_still_fades": s.alone_still_fades,
        "visible": arm.visible,
        "wrong": arm.wrong,
    });
    serde_json::to_writer(&mut *w, &v).map_err(|e| format!("jsonl: {e}"))?;
    w.write_all(b"\n").map_err(|e| format!("jsonl: {e}"))
}

fn report(judged: &[Judged], a: &SweepArgs) -> Result<bool, String> {
    let label = format!(
        "matte: suite matte truth (M2-15 keyer not merged); e95: stated calibration claim {} px, not a solve; frames rendered in memory by the suite renderer",
        a.claim_sigma_px
    );
    let mut sums: BTreeMap<&'static str, RangeSum> = BTreeMap::new();
    for j in judged {
        let r = sums.entry(j.point.range).or_default();
        let arm = arm0(&j.out);
        r.points += 1;
        r.tally.add(&j.out.id, &j.out.still);
        r.frames += arm.frames;
        r.visible += arm.visible;
        r.wrong += arm.wrong;
    }
    let mut pass = true;
    for range in RANGES {
        let Some(r) = sums.get(range) else {
            continue;
        };
        pass &= r.pass();
        println!("range {range}: {} points", r.points);
        for line in still_lines(&r.tally, &label) {
            println!("  {line}");
        }
        println!(
            "  T-WRONG (uninjected calibration): graphic-frames {} visible {} WRONG {}; {}",
            r.frames,
            r.visible,
            r.wrong,
            if r.wrong == 0 { "PASS" } else { "FAIL" }
        );
    }
    println!(
        "| range | points | events (cut events) | on air at event | stillness alone late fade / cut | gate late fade / cut | truly still frames | still cuts, gate / alone | still fades, gate | wrong-graphic frames | verdict |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|---|");
    for range in RANGES {
        let Some(r) = sums.get(range) else {
            continue;
        };
        let t = &r.tally;
        println!(
            "| {range} | {} | {} ({}) | {} | {} / {} | {} / {} | {} | {} / {} | {} ({:.3} %) | {} | {} |",
            r.points,
            t.events,
            t.cut_events,
            t.on_air,
            t.alone_late_fade,
            t.alone_late_cut,
            t.gate_late_fade,
            t.gate_late_cut,
            t.still_frames,
            t.gate_still_cuts,
            t.alone_still_cuts,
            t.gate_still_fades,
            100.0 * f64::from(t.gate_still_fades) / f64::from(t.still_frames.max(1)),
            r.wrong,
            if r.pass() { "PASS" } else { "FAIL" }
        );
    }
    let sub: Vec<String> = judged
        .iter()
        .filter(|j| j.out.still.f_fade.is_none())
        .map(|j| {
            format!(
                "{} {} ({} s{}, peak {:.3} px)",
                j.point.range,
                j.point.label(),
                j.width,
                j.seed,
                j.peak_px
            )
        })
        .collect();
    println!(
        "points whose truth never exceeds {STILL_FADE_BY_PX} px (judged on still-frame cuts only): {}",
        if sub.is_empty() {
            "none".to_owned()
        } else {
            sub.join("; ")
        }
    );
    println!(
        "T-STILL range sweep ({}): {}",
        a.bases
            .iter()
            .map(|s| format!("s{s}"))
            .collect::<Vec<_>>()
            .join(", "),
        if pass { "PASS" } else { "FAIL" }
    );
    Ok(pass)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sports() -> BTreeMap<String, SportDefinition> {
        BTreeMap::new()
    }

    #[test]
    fn points_cover_the_acceptance_ranges() {
        let p = points();
        let of = |r: &str| {
            p.iter()
                .filter(|x| x.range == r)
                .map(|x| x.d)
                .collect::<Vec<_>>()
        };
        for r in RANGES {
            assert!(of(r).len() >= 5, "{r}: {} points", of(r).len());
        }
        let bumps: Vec<f64> = of("bump")
            .iter()
            .filter_map(|d| match d {
                Disturb::Bump { deg } => Some(*deg),
                _ => None,
            })
            .collect();
        assert!(bumps.contains(&0.02) && bumps.contains(&1.0));
        let drifts: Vec<f64> = of("drift")
            .iter()
            .filter_map(|d| match d {
                Disturb::Drift { deg_s } => Some(*deg_s),
                _ => None,
            })
            .collect();
        assert!(drifts.contains(&0.002) && drifts.contains(&0.05));
        let amps: Vec<f64> = of("shake amplitude")
            .iter()
            .filter_map(|d| match d {
                Disturb::Shake { px, .. } => Some(*px),
                _ => None,
            })
            .collect();
        assert!(amps.contains(&0.1) && amps.contains(&2.0));
        let hz: Vec<f64> = of("shake frequency")
            .iter()
            .filter_map(|d| match d {
                Disturb::Shake { hz, .. } => Some(*hz),
                _ => None,
            })
            .collect();
        assert!(hz.contains(&1.0) && hz.contains(&10.0));
        let zooms: Vec<f64> = of("zoom")
            .iter()
            .filter_map(|d| match d {
                Disturb::Zoom { factor } => Some(*factor),
                _ => None,
            })
            .collect();
        assert!(zooms.contains(&1.005) && zooms.contains(&1.10) && zooms.contains(&2.0));
    }

    #[test]
    fn the_tail_covers_the_fade_out() {
        let t = notele_core::gate::GateThresholds::for_limit(0.0762);
        assert!(TAIL >= t.fade_out_frames + 10);
    }

    /// The injection path rebuilds every locked `SYN-BB-GATEOFF`
    /// disturbance row exactly: the base shot plus the injected
    /// disturbance equals the suite builder's shot, so a sweep point is a
    /// suite clip with another value in it.
    #[test]
    fn injection_rebuilds_the_gateoff_disturbance_rows() {
        let mut sp = sports();
        let rows: [(u64, Disturb, u32); 7] = [
            (2501, Disturb::Bump { deg: 0.05 }, 36),
            (2509, Disturb::Bump { deg: 0.05 }, 18),
            (2502, Disturb::Bump { deg: 0.5 }, 36),
            (2503, Disturb::Drift { deg_s: 0.03 }, 18),
            (2504, Disturb::Shake { px: 1.5, hz: 4.0 }, 18),
            (2505, Disturb::Zoom { factor: 1.03 }, 45),
            (2510, Disturb::Zoom { factor: 2.0 }, 30),
        ];
        for (seed, d, onset) in rows {
            let row = gateoff_row(seed).unwrap();
            let want = suite::build(&row, sport_for(&row, &mut sp).unwrap())
                .unwrap()
                .spec;
            let def = base_def(&row, row.frames);
            let mut got = suite::build(&def, sport_for(&def, &mut sp).unwrap())
                .unwrap()
                .spec;
            inject(&mut got, d, onset, row.frames).unwrap();
            assert_eq!(got, want, "s{seed}");
        }
    }

    /// A locked base shot does not depend on the clip length the sweep
    /// gives it: the camera, floor, dressing, noise and shutter are the
    /// same for 90 and 3000 frames, and the camera stays put.
    #[test]
    fn a_locked_base_does_not_depend_on_its_length() {
        let mut sp = sports();
        for seed in DEFAULT_BASES {
            let row = gateoff_row(seed).unwrap();
            let (da, db) = (base_def(&row, 90), base_def(&row, 3000));
            let a = suite::build(&da, sport_for(&da, &mut sp).unwrap())
                .unwrap()
                .spec;
            let b = suite::build(&db, sport_for(&db, &mut sp).unwrap())
                .unwrap()
                .spec;
            assert_eq!(a.mount, b.mount);
            assert_eq!(a.optics, b.optics);
            assert_eq!(a.surface, b.surface);
            assert_eq!(a.court, b.court);
            assert_eq!(a.dressing, b.dressing);
            assert_eq!(a.noise, b.noise);
            assert_eq!(a.shutter, b.shutter);
            assert_eq!(a.occluders, b.occluders);
            let c0 = a.camera_at(frame_time_s(0)).unwrap();
            for n in [0, 45, 89] {
                assert_eq!(
                    b.camera_at(frame_time_s(n)).unwrap(),
                    c0,
                    "s{seed} frame {n}"
                );
            }
            assert_eq!(b.camera_at(frame_time_s(2999)).unwrap(), c0, "s{seed}");
        }
    }

    #[test]
    fn gate_off_comes_from_the_truth_not_the_label() {
        // A 0.02 degree bump on the wide base never moves the view past
        // the threshold: no gate-off frames, whatever the label says.
        let mut sp = sports();
        let row = gateoff_row(2504).unwrap();
        let def = base_def(&row, ONSET + TAIL);
        let mut spec = suite::build(&def, sport_for(&def, &mut sp).unwrap())
            .unwrap()
            .spec;
        inject(&mut spec, Disturb::Bump { deg: 0.02 }, ONSET, ONSET + TAIL).unwrap();
        let cam0 = spec.camera_at(frame_time_s(0)).unwrap();
        let peak = (0..ONSET + TAIL)
            .map(|n| true_disp(&spec, &cam0, n))
            .fold(0.0, f64::max);
        let runs = suite::moved_runs(&spec, &cam0, ONSET + TAIL);
        assert_eq!(
            runs.is_empty(),
            peak <= suite::LOCKED_MOVED_PX,
            "peak {peak}"
        );
        // A 1 degree bump moves it from the onset to the end.
        let mut spec1 = suite::build(&def, sport_for(&def, &mut sp).unwrap())
            .unwrap()
            .spec;
        inject(&mut spec1, Disturb::Bump { deg: 1.0 }, ONSET, ONSET + TAIL).unwrap();
        assert_eq!(
            suite::moved_runs(&spec1, &cam0, ONSET + TAIL),
            vec![(ONSET, ONSET + TAIL)]
        );
    }

    #[test]
    fn clip_lengths() {
        let mut sp = sports();
        let row = gateoff_row(2501).unwrap();
        let def = base_def(&row, 600);
        let mut spec = suite::build(&def, sport_for(&def, &mut sp).unwrap())
            .unwrap()
            .spec;
        assert_eq!(
            clip_frames(&spec, Disturb::Bump { deg: 0.1 }, ONSET, 600),
            ONSET + TAIL
        );
        assert_eq!(
            clip_frames(&spec, Disturb::Shake { px: 1.0, hz: 1.0 }, ONSET, 600),
            ONSET + 120 + TAIL
        );
        inject(&mut spec, Disturb::Drift { deg_s: 0.05 }, ONSET, 600).unwrap();
        let n = clip_frames(&spec, Disturb::Drift { deg_s: 0.05 }, ONSET, 600);
        let cam0 = spec.camera_at(frame_time_s(0)).unwrap();
        assert!(true_disp(&spec, &cam0, n - TAIL) > STILL_CUT_BY_PX);
        assert!(true_disp(&spec, &cam0, n - TAIL - 1) <= STILL_CUT_BY_PX);
        // Too slow for the cap: the cap.
        assert_eq!(
            clip_frames(&spec, Disturb::Drift { deg_s: 0.05 }, ONSET, 80),
            80
        );
    }
}
