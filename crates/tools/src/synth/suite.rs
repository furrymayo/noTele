//! `notele-tools synth suite` and `synth verify`: the Phase 1 synthetic
//! suite `SYN-P1` (docs/PLAN.md M1-05, docs/ACCEPTANCE.md §1,
//! docs/DECISIONS.md D-024).
//!
//! One command renders every sub-suite from edited [`ShotSpec`]s:
//!
//! - `SYN-STATIC`: static camera; noise and turf variation only.
//! - `SYN-MOTION`: pans, zooms, whip pans and mixed moves; no occluders.
//! - `SYN-OCCL`: moving occluders over static and moving cameras.
//! - `SYN-GATEOFF`: shots that must gate off: crowd, tight with no
//!   markings, whip pan, mount shift, range extender.
//! - `SYN-AMBIG`: identity traps: tight shots where only markings of
//!   repeated families are visible.
//!
//! Each clip is an ordinary `synth` output directory
//! (`<out>/<sub-suite>/<clip>/`, D-022 a). `MANIFEST.json` lists every clip
//! with its seed, recipe, expected gate state, ground-truth files, measured
//! values and checksums. The clip recipes are code ([`clip_defs`]), so a
//! clip is regenerated from its manifest entry by name and seed.
//!
//! Checksums are FNV-1a 64 over each file's bytes (the generator's own
//! frame hash, D-022 a), with the byte length. They are reproducible on one
//! host scope (operating system, architecture and toolchain, D-022 e):
//! `synth verify` checks the files against the manifest anywhere, and
//! `synth verify --regenerate` re-renders the clips and compares only when
//! the current host scope is the manifest's. `summary.json` holds timings
//! and is not checksummed.
//!
//! `--set ci` is the reduced CI set: one clip per sub-suite (two for
//! `SYN-GATEOFF`), a few frames each, under five minutes on a GitHub
//! `ubuntu-latest` runner with the release build. Without `ffprobe` and
//! `ffmpeg` the suite still renders and T-FILEIO is reported NOT RUN per
//! clip and in the manifest.

use super::coverage::{self, Xy};
use super::hash;
use super::raster::Scene;
use super::shot::{
    CrowdSpec, Extender, Motion, MountShift, Options, ShotSpec, SurfaceChoice, frame_time_s,
};
use super::{Args, RunResult, fileio, load_sport, prepare, resolve_preset, run_spec};
use notele_core::camera::Projection;
use notele_core::field::{FieldModel, MarkingClass, MarkingGeometry, Surface};
use notele_core::geometry::ImagePoint;
use notele_core::sport::SportDefinition;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const SUITE: &str = "SYN-P1";
pub const MANIFEST: &str = "MANIFEST.json";
pub const MANIFEST_FORMAT: &str = "notele-synth-suite-manifest";
pub const MANIFEST_VERSION: u32 = 1;
pub const SUB_SUITES: [&str; 5] = [
    "SYN-STATIC",
    "SYN-MOTION",
    "SYN-OCCL",
    "SYN-GATEOFF",
    "SYN-AMBIG",
];
/// A frame whose picture centre moves more than this many pixels to the
/// next frame is a whip: the gate must be off (manifest `gate_off`).
pub const WHIP_PX_PER_FRAME: f64 = 30.0;

pub const SUITE_USAGE: &str = "\
synth suite SYN-P1 --out <dir> [--set full|ci] [--only <sub-suite>] [--threads <n>]
synth verify <dir>/MANIFEST.json [--regenerate] [--clip <sub-suite/name>]... [--threads <n>]";

/// Which clips: the full suite or the reduced CI set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Set {
    Full,
    Ci,
}

impl Set {
    pub fn as_str(self) -> &'static str {
        match self {
            Set::Full => "full",
            Set::Ci => "ci",
        }
    }
    pub fn parse(s: &str) -> Option<Set> {
        match s {
            "full" => Some(Set::Full),
            "ci" => Some(Set::Ci),
            _ => None,
        }
    }
}

/// What a clip is built to exercise, beyond its [`Options`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// The generated shot as is.
    Plain,
    /// A static tight shot of the crowd beyond the far sideline.
    Crowd,
    /// A static tight shot of turf with no paint in view.
    NoMarking,
    /// A static tight shot in which only repeated-family lines and short
    /// marks are in view.
    Ambig,
    /// A static shot whose mount pitches by 0.5 degree at 40 % of the clip.
    MountShift,
    /// A static shot with a 2x range extender switched in at half the clip.
    Extender,
}

impl Kind {
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Plain => "plain",
            Kind::Crowd => "crowd",
            Kind::NoMarking => "tight-no-marking",
            Kind::Ambig => "tight-repeated-only",
            Kind::MountShift => "mount-shift",
            Kind::Extender => "extender",
        }
    }
}

/// One clip of the suite: a recipe that [`build`] turns into a shot.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipDef {
    pub sub_suite: &'static str,
    pub name: String,
    pub preset: &'static str,
    pub seed: u64,
    pub frames: u32,
    pub options: Options,
    pub kind: Kind,
}

impl ClipDef {
    pub fn id(&self) -> String {
        format!("{}/{}", self.sub_suite, self.name)
    }
}

fn opts(motion: Motion, occluders: u32, surface: SurfaceChoice) -> Options {
    Options {
        motion,
        occluders,
        surface,
        ..Options::default()
    }
}

#[allow(clippy::too_many_arguments, reason = "a table row")]
fn def(
    sub_suite: &'static str,
    preset: &'static str,
    seed: u64,
    frames: u32,
    motion: Motion,
    occluders: u32,
    surface: SurfaceChoice,
    kind: Kind,
) -> ClipDef {
    let surf = match surface {
        SurfaceChoice::Flat => "flat",
        SurfaceChoice::Crown(_) => "crown",
    };
    let what = match kind {
        Kind::Plain => motion.as_str(),
        k => k.as_str(),
    };
    ClipDef {
        sub_suite,
        name: format!("{preset}-{what}-{surf}-s{seed}"),
        preset,
        seed,
        frames,
        options: opts(motion, occluders, surface),
        kind,
    }
}

/// Every clip of a set, in manifest order.
pub fn clip_defs(set: Set) -> Vec<ClipDef> {
    use Kind::*;
    use Motion::*;
    let flat = SurfaceChoice::Flat;
    let crown = SurfaceChoice::Crown(None);
    match set {
        Set::Full => vec![
            def("SYN-STATIC", "ncaa", 101, 60, Static, 0, flat, Plain),
            def("SYN-STATIC", "ncaa", 102, 60, Static, 0, crown, Plain),
            def("SYN-STATIC", "nfl", 103, 60, Static, 0, crown, Plain),
            def("SYN-STATIC", "nfhs", 104, 60, Static, 0, flat, Plain),
            def("SYN-MOTION", "ncaa", 201, 90, Pan, 0, crown, Plain),
            def("SYN-MOTION", "nfl", 202, 90, Zoom, 0, crown, Plain),
            def("SYN-MOTION", "nfhs", 203, 90, Whip, 0, flat, Plain),
            def("SYN-MOTION", "ncaa", 204, 90, Mixed, 0, crown, Plain),
            def("SYN-MOTION", "nfl", 205, 90, Pan, 0, flat, Plain),
            def("SYN-OCCL", "ncaa", 301, 90, Static, 16, crown, Plain),
            def("SYN-OCCL", "nfl", 302, 90, Pan, 12, crown, Plain),
            def("SYN-OCCL", "nfhs", 303, 90, Mixed, 20, flat, Plain),
            def("SYN-GATEOFF", "ncaa", 401, 60, Static, 0, crown, Crowd),
            def("SYN-GATEOFF", "ncaa", 402, 60, Static, 0, crown, NoMarking),
            def("SYN-GATEOFF", "nfl", 403, 90, Whip, 4, crown, Plain),
            def("SYN-GATEOFF", "ncaa", 404, 90, Static, 0, crown, MountShift),
            def("SYN-GATEOFF", "nfhs", 405, 90, Static, 0, flat, Extender),
            def("SYN-AMBIG", "ncaa", 501, 60, Static, 0, crown, Ambig),
            def("SYN-AMBIG", "nfl", 502, 60, Static, 0, crown, Ambig),
            def("SYN-AMBIG", "nfhs", 503, 60, Static, 0, flat, Ambig),
        ],
        Set::Ci => vec![
            def("SYN-STATIC", "ncaa", 1101, 3, Static, 0, crown, Plain),
            def("SYN-MOTION", "nfl", 1201, 3, Pan, 0, crown, Plain),
            def("SYN-OCCL", "nfhs", 1301, 3, Static, 8, flat, Plain),
            def("SYN-GATEOFF", "ncaa", 1401, 4, Static, 0, crown, MountShift),
            def("SYN-GATEOFF", "ncaa", 1402, 2, Static, 0, crown, NoMarking),
            def("SYN-AMBIG", "nfl", 1501, 2, Static, 0, crown, Ambig),
        ],
    }
}

/// What a built clip is expected to show (manifest `expect`).
#[derive(Clone, Debug, PartialEq)]
pub struct Expect {
    /// Frame ranges `[start, end)` in which graphics must be off, and why.
    pub gate_off: Vec<(u32, u32, String)>,
    /// `unique` or `ambiguous` (only repeated markings in view).
    pub identity: &'static str,
    /// What the rendered clip must satisfy (checked after rendering).
    pub check: Check,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Check {
    None,
    /// No paint (marking or dressing) covers [`super::PAINT_PRESENT_PX`] in
    /// any frame.
    NoPaint,
    /// Every present paint is a line or short mark of a repeated family,
    /// and at least two are present in every frame.
    OnlyRepeated,
}

/// A clip ready to render.
pub struct Built {
    pub spec: ShotSpec,
    pub field: FieldModel,
    pub expect: Expect,
}

/// The view of frame `n` on the surface: a grid of picture points cast to
/// the surface; `None` where a ray misses.
fn footprint(spec: &ShotSpec, n: u32, cols: u32, rows: u32) -> Vec<Option<Xy>> {
    let Some(cam) = spec.camera_at(frame_time_s(n)) else {
        return vec![None; (cols * rows) as usize];
    };
    let (w, h) = (f64::from(spec.raster.width), f64::from(spec.raster.height));
    let mut out = Vec::with_capacity((cols * rows) as usize);
    for j in 0..rows {
        for i in 0..cols {
            let p = ImagePoint::new(
                (f64::from(i) + 0.5) * w / f64::from(cols),
                (f64::from(j) + 0.5) * h / f64::from(rows),
            );
            out.push(
                cam.pixel_ray(p)
                    .and_then(|r| spec.surface.intersect(&r))
                    .map(|q| Xy::new(q.x, q.y)),
            );
        }
    }
    out
}

/// Indices of the paints whose box, grown by `margin_m`, holds a footprint
/// point.
fn paints_in_view(scene: &Scene<'_>, view: &[Option<Xy>], margin_m: f64) -> BTreeSet<usize> {
    let mut hit = BTreeSet::new();
    for p in view.iter().flatten() {
        for (k, paint) in scene.paints.iter().enumerate() {
            let b = &paint.bbox;
            if p.x >= b.x0 - margin_m
                && p.x <= b.x1 + margin_m
                && p.y >= b.y0 - margin_m
                && p.y <= b.y1 + margin_m
            {
                hit.insert(k);
            }
        }
    }
    hit
}

/// Paint indices that are lines or short marks of a family of three or
/// more members (identity traps).
fn repeated_paints(scene: &Scene<'_>) -> BTreeSet<usize> {
    let mut family: BTreeMap<&str, usize> = BTreeMap::new();
    for m in &scene.field.markings {
        if m.ordinal.is_some() {
            *family.entry(m.label.as_str()).or_insert(0) += 1;
        }
    }
    scene
        .paints
        .iter()
        .enumerate()
        .filter_map(|(k, p)| match p.source {
            coverage::PaintSource::Marking(i) => {
                let m = &scene.field.markings[i];
                let repeated = m.ordinal.is_some()
                    && family.get(m.label.as_str()).copied().unwrap_or(0) >= 3
                    && matches!(m.class, MarkingClass::Line | MarkingClass::ShortMark);
                repeated.then_some(k)
            }
            coverage::PaintSource::Dressing => None,
        })
        .collect()
}

/// `x` of every transverse line (a `Line` stripe of constant `x` spanning
/// at least the field's half width), sorted.
fn transverse_lines(field: &FieldModel, hw: f64) -> Vec<f64> {
    let mut xs: Vec<f64> = field
        .markings
        .iter()
        .filter(|m| m.class == MarkingClass::Line)
        .filter_map(|m| match &m.geometry {
            MarkingGeometry::Stripe { a, b, .. }
                if (a.x - b.x).abs() < 1e-9 && (a.y - b.y).abs() >= hw =>
            {
                Some(a.x)
            }
            _ => None,
        })
        .collect();
    xs.sort_by(f64::total_cmp);
    xs
}

/// Holds the aim point and focal length for the whole clip.
fn hold(spec: &mut ShotSpec, aim: Xy, focal_px: f64) {
    for k in &mut spec.path.keys {
        k.aim = aim;
        k.ln_focal = focal_px.ln();
    }
}

fn outside_by(field: &FieldModel, p: Xy) -> f64 {
    let e = &field.extent;
    let dx = (e.x_min_m - p.x).max(p.x - e.x_max_m).max(0.0);
    let dy = (e.y_min_m - p.y).max(p.y - e.y_max_m).max(0.0);
    dx.max(dy)
}

const VIEW_COLS: u32 = 64;
const VIEW_ROWS: u32 = 36;

/// Searches aim points and focal lengths for a static shot that passes
/// `ok` on its first and last frames. Aim points are tried in order.
fn search_hold(
    spec: &mut ShotSpec,
    field: &FieldModel,
    aims: &[Xy],
    focals: &[f64],
    ok: &dyn Fn(&Scene<'_>, &[Option<Xy>]) -> bool,
    what: &str,
) -> Result<(), String> {
    let frames = spec.frames;
    let base = spec.clone();
    // Holding the aim changes the path only; the paints stay the same.
    let scene = Scene::new(&base, field);
    for &aim in aims {
        for &f in focals {
            let mut s = base.clone();
            hold(&mut s, aim, f);
            let pass = [0, frames.saturating_sub(1)]
                .iter()
                .all(|&n| ok(&scene, &footprint(&s, n, VIEW_COLS, VIEW_ROWS)));
            if pass {
                *spec = s;
                return Ok(());
            }
        }
    }
    Err(format!(
        "synth suite: no {what} shot found for seed {}",
        spec.seed
    ))
}

/// Aim points on a grid: `xs` ordered by distance from the mount's `x` (so
/// the line of sight runs across the field and the view stays compact),
/// each with `y = f * hw` for `f` in `y_fractions`.
fn aim_grid(spec: &ShotSpec, xs: &[f64], y_fractions: &[f64], hw: f64) -> Vec<Xy> {
    let mx = spec.mount.rotation_centre.x;
    let mut xs = xs.to_vec();
    xs.sort_by(|a, b| (a - mx).abs().total_cmp(&(b - mx).abs()));
    let mut out = Vec::new();
    for x in xs {
        for f in y_fractions {
            out.push(Xy::new(x, f * hw));
        }
    }
    out
}

/// Near side first, then the far side, from the middle outward.
const Y_FRACTIONS: [f64; 14] = [
    -0.45, -0.5, -0.4, -0.55, -0.35, -0.6, -0.3, 0.0, 0.45, 0.5, 0.4, 0.55, 0.35, 0.3,
];

/// Builds a clip's shot: the generated [`ShotSpec`], edited for its kind.
pub fn build(d: &ClipDef, sport: &SportDefinition) -> Result<Built, String> {
    // A step event half way between frames `k - 1` and `k`: outside both
    // frames' shutter intervals (open 1/120 s centred on the frame time),
    // so no frame mixes the two states.
    let between_frames = |k: u32| 0.5 * (frame_time_s(k.saturating_sub(1)) + frame_time_s(k));
    let (mut spec, field) = prepare(sport, d.seed, d.frames, &d.options);
    let dims = coverage::field_dims(&field);
    let (hl, hw) = (dims.half_length_m, dims.half_width_m);
    let all = (0, d.frames);
    let mut gate_off: Vec<(u32, u32, String)> = Vec::new();
    let mut identity = "unique";
    let mut check = Check::None;
    match d.kind {
        Kind::Plain => {}
        Kind::MountShift => {
            let k = d.frames * 2 / 5;
            spec.mount_shift = Some(MountShift {
                t_s: between_frames(k),
                d_roll_rad: 0.0,
                d_pitch_rad: 0.5_f64.to_radians(),
            });
            gate_off.push((k, d.frames, "mount shifted 0.5 deg in pitch".into()));
        }
        Kind::Extender => {
            let k = d.frames / 2;
            spec.extender = Some(Extender {
                t_s: between_frames(k),
                factor: 2.0,
            });
            gate_off.push((k, d.frames, "2x range extender switched in".into()));
        }
        Kind::Crowd => {
            let crowd = CrowdSpec {
                margin_m: 4.0,
                cell_m: 0.6,
            };
            spec.crowd = Some(crowd);
            let aims: Vec<Xy> = [-0.3, -0.1, 0.1, 0.3]
                .iter()
                .map(|f| Xy::new(f * hl, hw + 45.0))
                .collect();
            let f = field.clone();
            search_hold(
                &mut spec,
                &field,
                &aims,
                &[9000.0, 12000.0, 15000.0, 20000.0],
                &move |scene, view| {
                    let crowd_or_sky = view
                        .iter()
                        .filter(|p| p.is_none_or(|p| outside_by(&f, p) > crowd.margin_m))
                        .count();
                    crowd_or_sky * 20 >= view.len() * 19
                        && paints_in_view(scene, view, 0.2).is_empty()
                },
                "crowd",
            )?;
            gate_off.push((all.0, all.1, "crowd: no field in view".into()));
            // Nothing to reproject: judged on "no paint in view" instead.
            check = Check::NoPaint;
        }
        Kind::NoMarking => {
            let xs = transverse_lines(&field, hw);
            let gaps: Vec<f64> = xs
                .windows(2)
                .map(|w| 0.5 * (w[0] + w[1]))
                .filter(|x| x.abs() <= 0.75 * hl)
                .collect();
            let aims = aim_grid(&spec, &gaps, &Y_FRACTIONS, hw);
            search_hold(
                &mut spec,
                &field,
                &aims,
                &[36000.0, 32000.0, 28000.0],
                &|scene, view| {
                    view.iter().all(Option::is_some) && paints_in_view(scene, view, 0.15).is_empty()
                },
                "tight no-marking",
            )?;
            gate_off.push((all.0, all.1, "tight: no marking in view".into()));
            check = Check::NoPaint;
        }
        Kind::Ambig => {
            let xs = transverse_lines(&field, hw);
            let lines: Vec<f64> = xs
                .iter()
                .copied()
                .filter(|x| x.abs() <= 0.7 * hl)
                .map(|x| x + 0.3)
                .collect();
            let aims = aim_grid(&spec, &lines, &Y_FRACTIONS, hw);
            let probe = Scene::new(&spec, &field);
            let repeated = repeated_paints(&probe);
            search_hold(
                &mut spec,
                &field,
                &aims,
                &[10000.0, 12000.0, 15000.0, 8000.0, 18000.0],
                &move |scene, view| {
                    let hit = paints_in_view(scene, view, 0.15);
                    view.iter().all(Option::is_some)
                        && hit.len() >= 2
                        && hit.iter().all(|k| repeated.contains(k))
                },
                "repeated-only",
            )?;
            identity = "ambiguous";
            check = Check::OnlyRepeated;
        }
    }
    // Whip frames: gate off wherever the picture centre moves faster than
    // WHIP_PX_PER_FRAME.
    let mut start: Option<u32> = None;
    for n in 0..=d.frames {
        let fast = n < d.frames && super::centre_speed_px(&spec, n) > WHIP_PX_PER_FRAME;
        match (fast, start) {
            (true, None) => start = Some(n),
            (false, Some(s)) => {
                gate_off.push((
                    s,
                    n,
                    format!("whip: picture centre over {WHIP_PX_PER_FRAME} px/frame"),
                ));
                start = None;
            }
            _ => {}
        }
    }
    Ok(Built {
        spec,
        field,
        expect: Expect {
            gate_off,
            identity,
            check,
        },
    })
}

/// Checks a rendered clip against [`Expect::check`]. Returns problems.
pub fn check_rendered(b: &Built, r: &RunResult) -> Vec<String> {
    let scene = Scene::new(&b.spec, &b.field);
    let mut problems = Vec::new();
    match b.expect.check {
        Check::None => {}
        Check::NoPaint => {
            for (id, frames) in &r.paint_frames {
                problems.push(format!("paint {id} in view in {frames} frames"));
            }
        }
        Check::OnlyRepeated => {
            let repeated: BTreeSet<&str> = repeated_paints(&scene)
                .into_iter()
                .map(|k| scene.paints[k].id.as_str())
                .collect();
            for id in r.paint_frames.keys() {
                if !repeated.contains(id.as_str()) {
                    problems.push(format!("non-repeated paint {id} in view"));
                }
            }
            if let Some((n, c)) = r.paints_per_frame.iter().enumerate().find(|(_, c)| **c < 2) {
                problems.push(format!("frame {n}: {c} repeated markings in view (need 2)"));
            }
        }
    }
    problems
}

// ---------------------------------------------------------------------------
// Checksums and host scope

/// FNV-1a 64 and byte length of a file.
pub fn file_checksum(path: &Path) -> Result<(u64, u64), String> {
    let mut f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut state = hash::fnv1a64(&[]);
    let mut buf = vec![0u8; 1 << 20];
    let mut len = 0u64;
    loop {
        let k = f
            .read(&mut buf)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if k == 0 {
            break;
        }
        state = hash::fnv1a64_continue(state, &buf[..k]);
        len += k as u64;
    }
    Ok((state, len))
}

/// One checksummed entry of a clip.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sum {
    pub path: String,
    pub files: u64,
    pub bytes: u64,
    pub fnv1a64: u64,
}

/// Checksums of a clip directory: `clip.mov`, `clip.json`, `truth.jsonl`
/// each, and `matte/` as one digest over (file name, bytes) in name order.
pub fn clip_sums(dir: &Path) -> Result<Vec<Sum>, String> {
    let mut sums = Vec::new();
    for name in ["clip.mov", "clip.json", "truth.jsonl"] {
        let (h, len) = file_checksum(&dir.join(name))?;
        sums.push(Sum {
            path: name.into(),
            files: 1,
            bytes: len,
            fnv1a64: h,
        });
    }
    let mdir = dir.join("matte");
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
    sums.push(Sum {
        path: "matte/".into(),
        files: names.len() as u64,
        bytes,
        fnv1a64: state,
    });
    Ok(sums)
}

fn sums_json(sums: &[Sum]) -> Value {
    Value::Array(
        sums.iter()
            .map(|s| {
                json!({
                    "path": s.path,
                    "files": s.files,
                    "bytes": s.bytes,
                    "fnv1a64": format!("{:016x}", s.fnv1a64),
                })
            })
            .collect(),
    )
}

fn sums_from_json(v: &Value) -> Option<Vec<Sum>> {
    v.as_array()?
        .iter()
        .map(|s| {
            Some(Sum {
                path: s.get("path")?.as_str()?.to_owned(),
                files: s.get("files")?.as_u64()?,
                bytes: s.get("bytes")?.as_u64()?,
                fnv1a64: u64::from_str_radix(s.get("fnv1a64")?.as_str()?, 16).ok()?,
            })
        })
        .collect()
}

/// The host scope checksums are reproducible on (D-022 e): operating
/// system, architecture and the pinned toolchain.
pub fn host_scope() -> Value {
    let toolchain = crate::workspace::root()
        .ok()
        .and_then(|r| std::fs::read_to_string(r.join("rust-toolchain.toml")).ok())
        .and_then(|t| {
            t.lines().find_map(|l| {
                l.trim()
                    .strip_prefix("channel = \"")
                    .and_then(|s| s.strip_suffix('"'))
                    .map(str::to_owned)
            })
        })
        .unwrap_or_else(|| "unknown".into());
    json!({
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "toolchain": toolchain,
    })
}

// ---------------------------------------------------------------------------
// synth suite

struct SuiteArgs {
    out: PathBuf,
    set: Set,
    only: Option<String>,
    threads: usize,
}

fn parse_suite(args: &[String]) -> Result<SuiteArgs, String> {
    let mut it = args.iter();
    match it.next().map(String::as_str) {
        Some(SUITE) => {}
        Some(other) => {
            return Err(format!(
                "synth suite: unknown suite '{other}' (only {SUITE})\n{SUITE_USAGE}"
            ));
        }
        None => return Err(format!("synth suite: name the suite\n{SUITE_USAGE}")),
    }
    let mut out = None;
    let mut set = Set::Full;
    let mut only = None;
    let mut threads = 0usize;
    while let Some(a) = it.next() {
        let mut value = |flag: &str| {
            it.next()
                .ok_or_else(|| format!("synth suite: {flag} needs a value"))
        };
        match a.as_str() {
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--set" => {
                let v = value("--set")?;
                set = Set::parse(v)
                    .ok_or_else(|| format!("synth suite: --set: '{v}' is not full|ci"))?;
            }
            "--only" => {
                let v = value("--only")?;
                if !SUB_SUITES.contains(&v.as_str()) {
                    return Err(format!(
                        "synth suite: --only: '{v}' is not one of {SUB_SUITES:?}"
                    ));
                }
                only = Some(v.clone());
            }
            "--threads" => {
                let v = value("--threads")?;
                threads = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("synth suite: --threads: '{v}' must be >= 1"))?;
            }
            other => {
                return Err(format!(
                    "synth suite: unexpected argument '{other}'\n{SUITE_USAGE}"
                ));
            }
        }
    }
    let out = out.ok_or_else(|| format!("synth suite: --out <dir> is required\n{SUITE_USAGE}"))?;
    Ok(SuiteArgs {
        out,
        set,
        only,
        threads,
    })
}

fn clip_args(d: &ClipDef, out: PathBuf, threads: usize) -> Args {
    Args {
        out,
        preset: d.preset.to_owned(),
        params: Vec::new(),
        seed: d.seed,
        frames: d.frames,
        options: d.options,
        threads,
        contact_sheet: None,
    }
}

fn stats_json(s: &super::measure::Stats) -> Value {
    json!({ "n": s.count, "max_px": s.max, "rms_px": s.rms() })
}

fn options_json(o: &Options) -> Value {
    json!({
        "motion": o.motion.as_str(),
        "occluders": o.occluders,
        "surface": match o.surface {
            SurfaceChoice::Flat => "flat".to_owned(),
            SurfaceChoice::Crown(None) => "crown".to_owned(),
            SurfaceChoice::Crown(Some(h)) => format!("crown:{h}"),
        },
        "noise_sigma_y": o.noise_sigma_y,
        "blur": o.blur,
        "shadows": o.shadows,
    })
}

/// Renders one clip into `dir` and returns its manifest entry and whether
/// it passed (generator self-check, T-FILEIO where run, expectations).
fn render_clip(
    d: &ClipDef,
    dir: &Path,
    threads: usize,
    fileio_run: bool,
    sports: &mut BTreeMap<&'static str, (String, SportDefinition)>,
    log: &mut dyn Write,
) -> Result<(Value, bool, Vec<Sum>), String> {
    if !sports.contains_key(d.preset) {
        let (name, path) = resolve_preset(d.preset)?;
        sports.insert(d.preset, (name, load_sport(&path)?));
    }
    let (preset_name, sport) = &sports[d.preset];
    let b = build(d, sport)?;
    let a = clip_args(d, dir.to_path_buf(), threads);
    let _ = writeln!(
        log,
        "synth suite: {} ({} frames, seed {})",
        d.id(),
        d.frames,
        d.seed
    );
    let r = run_spec(&a, preset_name, sport, &b.spec, &b.field, fileio_run, log)?;
    let problems = check_rendered(&b, &r);
    for p in &problems {
        let _ = writeln!(log, "synth suite: {}: expectation failed: {p}", d.id());
    }
    let sums = clip_sums(dir)?;
    let m = &r.reprojection;
    let e = &m.excluded;
    // A shot built to show no paint has nothing to reproject; it passes on
    // its expectation check instead.
    let reprojection_ok = m.passes() || (b.expect.check == Check::NoPaint && m.error_px.count == 0);
    if !m.passes() && reprojection_ok {
        let _ = writeln!(
            log,
            "synth suite: {}: no paint in view by design; the generator's 'FAIL' above is its n=0 reprojection check, judged here by the no-paint expectation instead",
            d.id()
        );
    }
    let fileio_ok = r.probe_problems.is_empty() && r.decode_problems.is_empty();
    let pass = reprojection_ok && fileio_ok && problems.is_empty();
    let fileio_status = if !r.fileio_run {
        "NOT RUN"
    } else if r.probe_problems.is_empty() && r.decode_problems.is_empty() {
        "PASS"
    } else {
        "FAIL"
    };
    let speed_max = r
        .centre_speed_px
        .iter()
        .copied()
        .filter(|v| v.is_finite())
        .fold(0.0_f64, f64::max);
    let entry = json!({
        "id": d.id(),
        "sub_suite": d.sub_suite,
        "name": d.name,
        "dir": d.id(),
        "preset": d.preset,
        "sport": sport.id(),
        "seed": d.seed,
        "frames": d.frames,
        "recipe": {
            "kind": d.kind.as_str(),
            "options": options_json(&d.options),
            "mount_shift": b.spec.mount_shift.map(|s| json!({"t_s": s.t_s, "d_roll_rad": s.d_roll_rad, "d_pitch_rad": s.d_pitch_rad})),
            "extender": b.spec.extender.map(|x| json!({"t_s": x.t_s, "factor": x.factor})),
            "crowd": b.spec.crowd.is_some(),
        },
        "expect": {
            "gate_off": b.expect.gate_off.iter().map(|(s, e, why)| json!({"from_frame": s, "to_frame": e, "reason": why})).collect::<Vec<_>>(),
            "gate_off_frames": b.expect.gate_off.iter().map(|(s, e, _)| u64::from(e - s)).sum::<u64>(),
            "identity": b.expect.identity,
            "check": format!("{:?}", b.expect.check),
            "check_problems": problems,
        },
        "ground_truth": {
            "clip": "clip.json (seed, preset, full ShotSpec, mount, optics, surface, field markings, occluders)",
            "frames": "truth.jsonl (per frame: true mount, PTZ, lens distortion, camera centre and rotation, occluder states, full and clean-pass picture hashes, marking visibility)",
            "matte": "matte/NNNNNN.pgm (exact occluder matte)",
        },
        "measured": {
            "pass": pass,
            "reprojection": {
                "limit_px": super::measure::MAX_ERROR_PX,
                "error": stats_json(&m.error_px),
                "thin_excluded": e.thin,
                "thin_centroid_informational": stats_json(&m.thin_error_px),
            },
            "fallback_px": r.fallback_px,
            "unusable_px": r.unusable_px,
            "subframes_total": r.subframes_total,
            "paints_in_view_max": r.paints_per_frame.iter().copied().max().unwrap_or(0),
            "paints_in_view_min": r.paints_per_frame.iter().copied().min().unwrap_or(0),
            "centre_speed_max_px_per_frame": speed_max,
            "fileio": fileio_status,
        },
        "files": sums_json(&sums),
    });
    Ok((entry, pass, sums))
}

pub fn main_suite(args: &[String]) -> Result<bool, String> {
    let a = parse_suite(args)?;
    let fileio_run = fileio::tools_present();
    let t0 = Instant::now();
    let mut log = std::io::stderr();
    if !fileio_run {
        let _ = writeln!(
            log,
            "synth suite: T-FILEIO NOT RUN: {}",
            fileio::NOT_RUN_REASON
        );
    }
    std::fs::create_dir_all(&a.out).map_err(|e| format!("{}: {e}", a.out.display()))?;
    let mut sports = BTreeMap::new();
    let mut clips = Vec::new();
    let mut all_pass = true;
    let (mut frames, mut bytes, mut files) = (0u64, 0u64, 0u64);
    for d in clip_defs(a.set) {
        if a.only.as_deref().is_some_and(|o| o != d.sub_suite) {
            continue;
        }
        let dir = a.out.join(d.id());
        let (entry, pass, sums) =
            render_clip(&d, &dir, a.threads, fileio_run, &mut sports, &mut log)?;
        all_pass &= pass;
        frames += u64::from(d.frames);
        for s in &sums {
            bytes += s.bytes;
            files += s.files;
        }
        clips.push(entry);
    }
    let elapsed = t0.elapsed().as_secs_f64();
    let manifest = json!({
        "format": MANIFEST_FORMAT,
        "format_version": MANIFEST_VERSION,
        "suite": SUITE,
        "set": a.set.as_str(),
        "only": a.only,
        "generator": {
            "command": "notele-tools synth suite",
            "truth_format_version": super::truth::FORMAT_VERSION,
        },
        "host_scope": host_scope(),
        "checksum": {
            "algorithm": "fnv1a64 over each file's bytes; matte/ is one digest over (file name, file fnv1a64) in name order",
            "scope": "reproducible on the host scope above only (D-022 e); summary.json (timings) is not checksummed",
        },
        "sub_suites": SUB_SUITES,
        "pass": all_pass,
        "fileio": if fileio_run { "run" } else { "NOT RUN" },
        "totals": {
            "clips": clips.len(),
            "frames": frames,
            "files": files,
            "bytes": bytes,
            "elapsed_s_informational": elapsed,
        },
        "sub_suite_totals": sub_suite_totals(&clips),
        "clips": clips,
    });
    let path = a.out.join(MANIFEST);
    let text = serde_json::to_string_pretty(&manifest).map_err(|e| e.to_string())?;
    std::fs::write(&path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))?;
    for (sub, t) in manifest["sub_suite_totals"]
        .as_object()
        .into_iter()
        .flatten()
    {
        let _ = writeln!(
            log,
            "synth suite: {sub}: {} clips, {} frames, {} bytes, reprojection max {:.5} px (n {}, thin {}), unusable_px {}, fallback_px {}, gate-off frames {}, T-FILEIO {}, {}",
            t["clips"],
            t["frames"],
            t["bytes"],
            t["reprojection_max_px"].as_f64().unwrap_or(f64::NAN),
            t["reprojection_n"],
            t["thin_excluded"],
            t["unusable_px"],
            t["fallback_px"],
            t["gate_off_frames"],
            t["fileio"].as_str().unwrap_or("?"),
            if t["pass"] == true { "PASS" } else { "FAIL" }
        );
    }
    let _ = writeln!(
        log,
        "synth suite: {SUITE} set {}: {} clips, {frames} frames, {files} files, {bytes} bytes in {elapsed:.1} s; manifest {}; {}",
        a.set.as_str(),
        manifest["totals"]["clips"],
        path.display(),
        if all_pass { "PASS" } else { "FAIL" }
    );
    Ok(all_pass)
}

/// Per sub-suite sums of the manifest's clip entries (in [`SUB_SUITES`]
/// order): clips, frames, bytes, reprojection max and counts, the
/// generator's `unusable_px` and `fallback_px`, gate-off frames, T-FILEIO
/// status and pass.
pub fn sub_suite_totals(clips: &[Value]) -> Value {
    let mut out = serde_json::Map::new();
    for sub in SUB_SUITES {
        let mine: Vec<&Value> = clips.iter().filter(|c| c["sub_suite"] == sub).collect();
        if mine.is_empty() {
            continue;
        }
        let sum = |f: &dyn Fn(&Value) -> u64| mine.iter().map(|c| f(c)).sum::<u64>();
        let bytes = sum(&|c| {
            c["files"]
                .as_array()
                .map_or(0, |a| a.iter().filter_map(|s| s["bytes"].as_u64()).sum())
        });
        let max = mine
            .iter()
            .filter_map(|c| c["measured"]["reprojection"]["error"]["max_px"].as_f64())
            .fold(0.0_f64, f64::max);
        let fileio: BTreeSet<&str> = mine
            .iter()
            .filter_map(|c| c["measured"]["fileio"].as_str())
            .collect();
        out.insert(
            sub.to_owned(),
            json!({
                "clips": mine.len(),
                "frames": sum(&|c| c["frames"].as_u64().unwrap_or(0)),
                "bytes": bytes,
                "reprojection_max_px": max,
                "reprojection_n": sum(&|c| c["measured"]["reprojection"]["error"]["n"].as_u64().unwrap_or(0)),
                "thin_excluded": sum(&|c| c["measured"]["reprojection"]["thin_excluded"].as_u64().unwrap_or(0)),
                "unusable_px": sum(&|c| c["measured"]["unusable_px"].as_u64().unwrap_or(0)),
                "fallback_px": sum(&|c| c["measured"]["fallback_px"].as_u64().unwrap_or(0)),
                "gate_off_frames": sum(&|c| c["expect"]["gate_off_frames"].as_u64().unwrap_or(0)),
                "fileio": fileio.into_iter().collect::<Vec<_>>().join("+"),
                "pass": mine.iter().all(|c| c["measured"]["pass"] == true),
            }),
        );
    }
    Value::Object(out)
}

// ---------------------------------------------------------------------------
// synth verify

/// A loaded manifest.
pub struct Manifest {
    pub path: PathBuf,
    pub root: PathBuf,
    pub set: Set,
    pub value: Value,
}

pub fn load_manifest(path: &Path) -> Result<Manifest, String> {
    let path = if path.is_dir() {
        path.join(MANIFEST)
    } else {
        path.to_path_buf()
    };
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    let value: Value =
        serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    if value["format"] != MANIFEST_FORMAT || value["format_version"] != MANIFEST_VERSION {
        return Err(format!(
            "{}: not a {MANIFEST_FORMAT} v{MANIFEST_VERSION}",
            path.display()
        ));
    }
    let set = value["set"]
        .as_str()
        .and_then(Set::parse)
        .ok_or_else(|| format!("{}: no valid set", path.display()))?;
    let root = path
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf);
    Ok(Manifest {
        path,
        root,
        set,
        value,
    })
}

impl Manifest {
    pub fn clips(&self) -> &[Value] {
        self.value["clips"].as_array().map_or(&[], Vec::as_slice)
    }

    /// The recipe of a manifest clip, checked against the entry's seed,
    /// preset and frame count.
    pub fn def_of(&self, clip: &Value) -> Result<ClipDef, String> {
        let id = clip["id"].as_str().unwrap_or_default();
        let d = clip_defs(self.set)
            .into_iter()
            .find(|d| d.id() == id)
            .ok_or_else(|| format!("{id}: not a clip of set {}", self.set.as_str()))?;
        if clip["seed"].as_u64() != Some(d.seed)
            || clip["frames"].as_u64() != Some(u64::from(d.frames))
            || clip["preset"].as_str() != Some(d.preset)
        {
            return Err(format!(
                "{id}: manifest seed/frames/preset differ from the recipe"
            ));
        }
        Ok(d)
    }
}

pub fn main_verify(args: &[String]) -> Result<bool, String> {
    let mut path = None;
    let mut regenerate = false;
    let mut only: Vec<String> = Vec::new();
    let mut threads = 0usize;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--regenerate" => regenerate = true,
            "--clip" => only.push(
                it.next()
                    .ok_or("synth verify: --clip needs a value")?
                    .clone(),
            ),
            "--threads" => {
                let v = it.next().ok_or("synth verify: --threads needs a value")?;
                threads = v
                    .parse()
                    .map_err(|_| format!("synth verify: --threads: '{v}'"))?;
            }
            p if !p.starts_with("--") && path.is_none() => path = Some(PathBuf::from(p)),
            other => {
                return Err(format!(
                    "synth verify: unexpected argument '{other}'\n{SUITE_USAGE}"
                ));
            }
        }
    }
    let path = path.ok_or_else(|| format!("synth verify: name the manifest\n{SUITE_USAGE}"))?;
    let m = load_manifest(&path)?;
    let mut log = std::io::stderr();
    let scope = host_scope();
    if regenerate && m.value["host_scope"] != scope {
        return Err(format!(
            "synth verify --regenerate: manifest host scope {} is not this host's {scope}; checksums are reproducible per host scope only (D-022 e), so nothing was compared",
            m.value["host_scope"]
        ));
    }
    let mut problems = 0u64;
    let mut checked = 0u64;
    let mut sports = BTreeMap::new();
    let regen_root = m.root.join(".regen");
    for clip in m.clips() {
        let id = clip["id"].as_str().unwrap_or_default().to_owned();
        if !only.is_empty() && !only.contains(&id) {
            continue;
        }
        let want = sums_from_json(&clip["files"]).ok_or_else(|| format!("{id}: bad files list"))?;
        let dir = m.root.join(clip["dir"].as_str().unwrap_or_default());
        let got = clip_sums(&dir);
        let mut bad = compare_sums(&id, "on disk", &want, got.as_deref());
        if regenerate {
            let d = m.def_of(clip)?;
            let rdir = regen_root.join(d.id());
            let (_, _, sums) =
                render_clip(&d, &rdir, threads, false, &mut sports, &mut std::io::sink())?;
            bad.extend(compare_sums(&id, "regenerated", &want, Ok(sums.as_slice())));
            std::fs::remove_dir_all(&rdir).map_err(|e| format!("{}: {e}", rdir.display()))?;
        }
        checked += 1;
        if bad.is_empty() {
            let _ = writeln!(
                log,
                "synth verify: {id}: ok{}",
                if regenerate {
                    " (files and regenerated)"
                } else {
                    ""
                }
            );
        }
        for b in &bad {
            let _ = writeln!(log, "synth verify: {b}");
        }
        problems += bad.len() as u64;
    }
    if regenerate && regen_root.exists() {
        let _ = std::fs::remove_dir_all(&regen_root);
    }
    if checked == 0 {
        return Err("synth verify: no clips matched".into());
    }
    let _ = writeln!(
        log,
        "synth verify: {}: {checked} clips, {problems} problems{}; {}",
        m.path.display(),
        if regenerate {
            ", regenerated on the manifest's host scope"
        } else {
            ""
        },
        if problems == 0 { "PASS" } else { "FAIL" }
    );
    Ok(problems == 0)
}

/// Problems of a clip's files on disk against its manifest entry (empty
/// when they match).
pub fn verify_clip_files(clip: &Value, dir: &Path) -> Vec<String> {
    let id = clip["id"].as_str().unwrap_or_default();
    let Some(want) = sums_from_json(&clip["files"]) else {
        return vec![format!("{id}: bad files list in the manifest")];
    };
    let got = clip_sums(dir);
    compare_sums(id, "on disk", &want, got.as_deref())
}

fn compare_sums(id: &str, what: &str, want: &[Sum], got: Result<&[Sum], &String>) -> Vec<String> {
    let got = match got {
        Ok(g) => g,
        Err(e) => return vec![format!("{id}: {what}: {e}")],
    };
    let mut bad = Vec::new();
    for w in want {
        match got.iter().find(|g| g.path == w.path) {
            None => bad.push(format!("{id}: {what}: {} missing", w.path)),
            Some(g) if g != w => bad.push(format!(
                "{id}: {what}: {} is {} files {} bytes {:016x}, manifest {} files {} bytes {:016x}",
                w.path, g.files, g.bytes, g.fnv1a64, w.files, w.bytes, w.fnv1a64
            )),
            Some(_) => {}
        }
    }
    bad
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sport(name: &str) -> SportDefinition {
        let (_, path) = resolve_preset(name).unwrap();
        load_sport(&path).unwrap()
    }

    #[test]
    fn clip_ids_are_unique_and_cover_every_sub_suite() {
        for set in [Set::Full, Set::Ci] {
            let defs = clip_defs(set);
            let ids: BTreeSet<String> = defs.iter().map(ClipDef::id).collect();
            assert_eq!(ids.len(), defs.len(), "{set:?}");
            for s in SUB_SUITES {
                assert!(defs.iter().any(|d| d.sub_suite == s), "{set:?} lacks {s}");
            }
            let seeds: BTreeSet<u64> = defs.iter().map(|d| d.seed).collect();
            assert_eq!(seeds.len(), defs.len(), "{set:?} seeds must be distinct");
        }
    }

    #[test]
    fn every_recipe_builds_and_tight_shots_frame_what_they_claim() {
        for set in [Set::Full, Set::Ci] {
            for d in clip_defs(set) {
                let s = sport(d.preset);
                let b = build(&d, &s).unwrap_or_else(|e| panic!("{}: {e}", d.id()));
                let scene = Scene::new(&b.spec, &b.field);
                let view = footprint(&b.spec, 0, VIEW_COLS, VIEW_ROWS);
                match d.kind {
                    Kind::NoMarking => assert!(paints_in_view(&scene, &view, 0.15).is_empty()),
                    Kind::Crowd => assert!(paints_in_view(&scene, &view, 0.2).is_empty()),
                    _ => {}
                }
                // A clip built to show no paint has no reprojection samples,
                // so it must be judged by the no-paint expectation.
                if matches!(d.kind, Kind::NoMarking | Kind::Crowd) {
                    assert_eq!(b.expect.check, Check::NoPaint, "{}", d.id());
                }
                match d.kind {
                    Kind::Ambig => {
                        let rep = repeated_paints(&scene);
                        let hit = paints_in_view(&scene, &view, 0.15);
                        assert!(hit.len() >= 2 && hit.is_subset(&rep), "{}", d.id());
                    }
                    Kind::MountShift | Kind::Extender => {
                        let (s0, e0, _) = &b.expect.gate_off[0];
                        assert!(*s0 > 0 && *e0 == d.frames, "{}", d.id());
                        let before = b.spec.camera_at(frame_time_s(s0 - 1)).unwrap();
                        let after = b.spec.camera_at(frame_time_s(*s0)).unwrap();
                        assert_ne!(before, after);
                    }
                    _ => {}
                }
            }
        }
    }

    #[test]
    fn whip_clips_have_gate_off_frames() {
        let d = clip_defs(Set::Full)
            .into_iter()
            .find(|d| d.sub_suite == "SYN-GATEOFF" && d.options.motion == Motion::Whip)
            .unwrap();
        let b = build(&d, &sport(d.preset)).unwrap();
        assert!(
            b.expect.gate_off.iter().any(|g| g.2.starts_with("whip")),
            "{:?}",
            b.expect.gate_off
        );
    }

    #[test]
    fn mount_shift_moves_the_mount_not_the_aim() {
        let d = clip_defs(Set::Ci)
            .into_iter()
            .find(|d| d.kind == Kind::MountShift)
            .unwrap();
        let b = build(&d, &sport(d.preset)).unwrap();
        let s = b.spec.mount_shift.unwrap();
        assert_eq!(b.spec.ptz_at(s.t_s - 1e-3), b.spec.ptz_at(s.t_s + 1e-3));
        let m0 = b.spec.mount_at(s.t_s - 1e-3);
        let m1 = b.spec.mount_at(s.t_s + 1e-3);
        assert!((m1.attitude.pitch_rad - m0.attitude.pitch_rad - s.d_pitch_rad).abs() < 1e-15);
    }

    #[test]
    #[ignore = "diagnostic"]
    fn diag_no_marking() {
        let d = clip_defs(Set::Ci)
            .into_iter()
            .find(|d| d.kind == Kind::NoMarking)
            .unwrap();
        let s = sport(d.preset);
        let (mut spec, field) = prepare(&s, d.seed, d.frames, &d.options);
        let dims = coverage::field_dims(&field);
        let xs = transverse_lines(&field, dims.half_width_m);
        eprintln!("dims {dims:?} xs {xs:?}");
        let x = 0.5 * (xs[5] + xs[6]);
        hold(&mut spec, Xy::new(x, 0.0), 36000.0);
        let scene = Scene::new(&spec, &field);
        let view = footprint(&spec, 0, VIEW_COLS, VIEW_ROWS);
        let some = view.iter().filter(|p| p.is_some()).count();
        let (mut x0, mut x1, mut y0, mut y1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
        for p in view.iter().flatten() {
            x0 = x0.min(p.x);
            x1 = x1.max(p.x);
            y0 = y0.min(p.y);
            y1 = y1.max(p.y);
        }
        eprintln!(
            "aim x {x} some {some}/{} ground x {x0}..{x1} y {y0}..{y1} mount {:?}",
            view.len(),
            spec.mount.rotation_centre
        );
        for k in paints_in_view(&scene, &view, 0.15) {
            eprintln!("hit {} {:?}", scene.paints[k].id, scene.paints[k].bbox);
        }
    }

    #[test]
    fn sums_round_trip_and_compare() {
        let sums = vec![Sum {
            path: "clip.mov".into(),
            files: 1,
            bytes: 10,
            fnv1a64: 0xdead_beef,
        }];
        assert_eq!(sums_from_json(&sums_json(&sums)), Some(sums.clone()));
        assert!(compare_sums("x", "t", &sums, Ok(sums.as_slice())).is_empty());
        let mut other = sums.clone();
        other[0].fnv1a64 ^= 1;
        assert_eq!(compare_sums("x", "t", &sums, Ok(other.as_slice())).len(), 1);
    }
}
