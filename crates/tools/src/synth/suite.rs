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

use super::court::FloorKind;
use super::coverage::{self, Xy};
use super::hash;
use super::raster::Scene;
#[cfg(test)]
use super::resolve_preset;
use super::shot::{
    self, CrowdSpec, Extender, LightFlicker, Motion, MountDrift, MountShake, MountShift, Options,
    ShotSpec, SurfaceChoice, frame_time_s,
};
use super::{Args, RunResult, fileio, load_sport, prepare, resolve_preset_with, run_spec};
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{FieldModel, MarkingClass, MarkingGeometry, Surface};
use notele_core::geometry::ImagePoint;
use notele_core::sport::SportDefinition;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const SUITE: &str = "SYN-P1";
/// The court suite (card M2-14, ACCEPTANCE §10.1).
pub const COURT_SUITE: &str = "SYN-BB";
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
pub const COURT_SUB_SUITES: [&str; 6] = [
    "SYN-BB-STATIC",
    "SYN-BB-MOTION",
    "SYN-BB-OCCL",
    "SYN-BB-GLOSS",
    "SYN-BB-GATEOFF",
    "SYN-BB-AMBIG",
];
/// A frame whose picture centre moves more than this many pixels to the
/// next frame is a whip: the gate must be off (manifest `gate_off`).
pub const WHIP_PX_PER_FRAME: f64 = 30.0;
/// A locked camera whose view has moved by more than this (median over the
/// picture, pixels) has lost its calibration: the gate must be off
/// (ACCEPTANCE T-STILL's fade threshold; card M2-14).
pub const LOCKED_MOVED_PX: f64 = 0.75;

pub const SUITE_USAGE: &str = "\
synth suite SYN-P1|SYN-BB --out <dir> [--set full|ci|m2-15-repair-tuning] [--only <sub-suite>] [--threads <n>]
synth verify <dir>/MANIFEST.json [--regenerate] [--clip <sub-suite/name>]... [--threads <n>]";

/// Which suite: the turf suite of card M1-05 or the court suite of M2-14.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Suite {
    P1,
    Court,
}

impl Suite {
    pub fn as_str(self) -> &'static str {
        match self {
            Suite::P1 => SUITE,
            Suite::Court => COURT_SUITE,
        }
    }
    pub fn parse(s: &str) -> Option<Suite> {
        match s {
            SUITE => Some(Suite::P1),
            COURT_SUITE => Some(Suite::Court),
            _ => None,
        }
    }
    pub fn sub_suites(self) -> &'static [&'static str] {
        match self {
            Suite::P1 => &SUB_SUITES,
            Suite::Court => &COURT_SUB_SUITES,
        }
    }
    /// The sub-suites `eval matte` measures (T-MATTE).
    pub fn matte_sub_suites(self) -> &'static [&'static str] {
        match self {
            Suite::P1 => &SUB_SUITES[2..3],
            Suite::Court => &COURT_SUB_SUITES[2..4],
        }
    }
}

/// Which clips: the full suite, the reduced CI set, or (court suite only)
/// the M2-15 repair's regression-shaped tuning rows (D-066).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Set {
    Full,
    Ci,
    RepairTuning,
}

impl Set {
    pub fn as_str(self) -> &'static str {
        match self {
            Set::Full => "full",
            Set::Ci => "ci",
            Set::RepairTuning => REPAIR_TUNING_SET,
        }
    }
    pub fn parse(s: &str) -> Option<Set> {
        match s {
            "full" => Some(Set::Full),
            "ci" => Some(Set::Ci),
            REPAIR_TUNING_SET => Some(Set::RepairTuning),
            _ => None,
        }
    }
}

/// The name of [`Set::RepairTuning`] on the command line and in manifests.
pub const REPAIR_TUNING_SET: &str = "m2-15-repair-tuning";
/// First seed of the repair's regression-shaped tuning rows (D-066 (b)),
/// clear of every other seed family (suites 101..3601, D-061 tuning
/// 61001..63106 and hold-out 71001..73106, t_6f054248's 54xxx..93xxx).
pub const REPAIR_TUNING_BASE: u64 = 640_000;
/// Rows per regression shape (D-066 (b)).
pub const REPAIR_REPLICAS: usize = 3;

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
    /// A locked court camera bumped by 0.05 degree in pitch at 40 % of the
    /// clip (card M2-14; ACCEPTANCE T-STILL "step bumps 0.02 to 1 degree").
    SmallBump,
    /// A locked court camera drifting in pitch at 0.03 degree per second
    /// from 20 % of the clip (T-STILL "slow drifts 0.002 to 0.05 deg/s").
    Drift,
    /// A locked court camera shaking by 1.5 px at 4 Hz from 20 % of the
    /// clip (T-STILL "shake 0.1 to 2 px, 1 to 10 Hz").
    Shake,
    /// A locked court camera whose zoom moves by 3 % at half the clip
    /// (T-STILL "zoom moved 0.5 to 10 %").
    ZoomMoved,
    /// A static tight shot of one lane or one end in which every paint in
    /// view has a mirror twin at the other end (card M2-14, `SYN-BB-AMBIG`
    /// "mirror-image traps").
    MirrorAmbig,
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
            Kind::SmallBump => "bump",
            Kind::Drift => "drift",
            Kind::Shake => "shake",
            Kind::ZoomMoved => "zoom-moved",
            Kind::MirrorAmbig => "tight-mirror-trap",
        }
    }
}

/// One clip of the suite: a recipe that [`build`] turns into a shot.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipDef {
    pub sub_suite: &'static str,
    pub name: String,
    pub preset: &'static str,
    /// `--param name=value` overrides on the preset (card M2-14), in order;
    /// recorded in the manifest and in `clip.json` `preset.params`.
    pub params: Vec<(&'static str, &'static str)>,
    pub seed: u64,
    pub frames: u32,
    pub options: Options,
    pub kind: Kind,
    /// Lighting flicker on the court lights (card M2-14, `SYN-BB-STATIC`);
    /// `None` on every other row.
    pub flicker: Option<LightFlicker>,
}

impl ClipDef {
    pub fn id(&self) -> String {
        format!("{}/{}", self.sub_suite, self.name)
    }

    /// This row with lighting flicker (`amp` of the steady level at `hz`);
    /// the name gains `-flicker`.
    fn with_flicker(mut self, amp: f64, hz: f64) -> ClipDef {
        self.flicker = Some(LightFlicker {
            amp,
            hz,
            phase_rad: 0.0,
        });
        let seed = format!("-s{}", self.seed);
        if let Some(stem) = self.name.strip_suffix(&seed) {
            self.name = format!("{stem}-flicker{seed}");
        }
        self
    }

    /// Whether the clip is built to show the court's logo regions, i.e. is
    /// not a tight shot (crowd, no marking, repeated-only, mirror trap):
    /// `eval logo --suite` wants a pose from each such clip (card M2-14).
    pub fn logo_in_view_expected(&self) -> bool {
        !matches!(
            self.kind,
            Kind::Crowd | Kind::NoMarking | Kind::Ambig | Kind::MirrorAmbig
        )
    }

    /// The sport this clip loads: preset plus overrides (the key of the
    /// loaded-sport cache).
    pub fn sport_key(&self) -> String {
        let mut k = self.preset.to_owned();
        for (n, v) in &self.params {
            k.push_str(&format!(" {n}={v}"));
        }
        k
    }

    pub fn params_owned(&self) -> Vec<(String, String)> {
        self.params
            .iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    pub fn params_json(&self) -> Value {
        Value::Array(
            self.params
                .iter()
                .map(|(n, v)| json!({ "name": n, "value": v }))
                .collect(),
        )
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
        params: Vec::new(),
        seed,
        frames,
        options: opts(motion, occluders, surface),
        kind,
        flicker: None,
    }
}

/// A court row (card M2-14): hardwood floor, flat surface, `gloss` as
/// given (`None`: the court default), `params` on the preset. The name
/// carries the parameter values (`court_length=94ft` -> `-94ft`).
#[allow(clippy::too_many_arguments, reason = "a table row")]
fn court(
    sub_suite: &'static str,
    preset: &'static str,
    params: &[(&'static str, &'static str)],
    seed: u64,
    frames: u32,
    motion: Motion,
    occluders: u32,
    gloss: Option<f64>,
    kind: Kind,
) -> ClipDef {
    let what = match kind {
        Kind::Plain => motion.as_str(),
        k => k.as_str(),
    };
    let mut tag = String::new();
    for (_, v) in params {
        tag.push('-');
        tag.extend(v.chars().filter(|c| c.is_ascii_alphanumeric()));
    }
    let gloss_tag = gloss.map_or(String::new(), |g| {
        format!("-g{}", (g * 100.0).round() as u32)
    });
    let mut options = opts(motion, occluders, SurfaceChoice::Flat);
    options.floor = FloorKind::Hardwood;
    options.gloss = gloss;
    ClipDef {
        sub_suite,
        name: format!("{preset}{tag}-{what}{gloss_tag}-s{seed}"),
        preset,
        params: params.to_vec(),
        seed,
        frames,
        options,
        kind,
        flicker: None,
    }
}

/// Every clip of a set, in manifest order.
pub fn clip_defs(suite: Suite, set: Set) -> Vec<ClipDef> {
    match suite {
        Suite::P1 => p1_clip_defs(set),
        Suite::Court => court_clip_defs(set),
    }
}

/// The M2-15 repair's regression-shaped tuning rows (D-066 (b)): every
/// `SYN-BB-OCCL` and `SYN-BB-GLOSS` row of the full court set, in manifest
/// order, [`REPAIR_REPLICAS`] times, with fresh seeds. Shape `i` (its index
/// among those rows) tries seeds `base + 1000 i + k`, k = 0, 1, ..., and keeps
/// the first ones whose court camera is of the same kind (high side or low
/// end, [`ShotSpec::court_camera_high_side`]) as the regression row's. Only
/// the seed and the name's `-s<seed>` differ from the regression row: preset,
/// params, frames, motion, players, gloss, kind and graphics are the same.
/// Nothing rendered or measured picks a seed.
fn repair_tuning_defs(base: u64) -> Vec<ClipDef> {
    let shapes: Vec<ClipDef> = court_clip_defs(Set::Full)
        .into_iter()
        .filter(|d| Suite::Court.matte_sub_suites().contains(&d.sub_suite))
        .collect();
    let mut out = Vec::new();
    for (i, shape) in shapes.iter().enumerate() {
        let want = ShotSpec::court_camera_high_side(shape.seed);
        let stem = shape
            .name
            .strip_suffix(&format!("-s{}", shape.seed))
            .unwrap_or(&shape.name)
            .to_owned();
        let first = base + 1000 * i as u64;
        let seeds = (first..first + 1000)
            .filter(|s| ShotSpec::court_camera_high_side(*s) == want)
            .take(REPAIR_REPLICAS);
        for seed in seeds {
            let mut d = shape.clone();
            d.seed = seed;
            d.name = format!("{stem}-s{seed}");
            out.push(d);
        }
    }
    out
}

/// The court suite (card M2-14, ACCEPTANCE §10.1): `bb-ncaa` and
/// `bb-nfhs` in every sub-suite, `bb-nfhs` also at the 90 and 94 ft ends of
/// its length range and once with a 16 ft lane, `bb-nba` as data rows.
/// The GLOSS rows run the gloss from 0 to 1 on high-side cameras and put
/// gloss 0.8 and 1.0 on low end cameras, where the Schlick weight is
/// largest (the seeds' camera heights are checked by a test).
fn court_clip_defs(set: Set) -> Vec<ClipDef> {
    use Kind::*;
    use Motion::*;
    const L94: &[(&str, &str)] = &[("court_length", "94 ft")];
    const L90: &[(&str, &str)] = &[("court_length", "90 ft")];
    const LANE16: &[(&str, &str)] = &[("lane_width_outside", "16 ft")];
    let [st, mo, oc, gl, go, am] = COURT_SUB_SUITES;
    match set {
        Set::Full => vec![
            // Lighting flicker (ACCEPTANCE §10.1): the 120 Hz lamp
            // ripple's slow beat against 2 x 59.94 frames, and a faster
            // driver ripple aliased by the frame rate (D-046 i).
            court(st, "bb-ncaa", &[], 2101, 60, Static, 0, None, Plain)
                .with_flicker(FLICKER_BEAT.0, FLICKER_BEAT.1),
            court(st, "bb-nfhs", &[], 2102, 60, Static, 0, None, Plain)
                .with_flicker(FLICKER_FAST.0, FLICKER_FAST.1),
            court(st, "bb-nfhs", L94, 2103, 60, Static, 0, None, Plain),
            court(st, "bb-nfhs", L90, 2104, 45, Static, 0, None, Plain),
            court(st, "bb-nba", &[], 2105, 45, Static, 0, None, Plain),
            court(st, "bb-ncaa", LANE16, 2106, 45, Static, 0, None, Plain),
            court(mo, "bb-ncaa", &[], 2201, 90, Pan, 0, None, Plain),
            court(mo, "bb-nfhs", &[], 2202, 90, Zoom, 0, None, Plain),
            court(mo, "bb-ncaa", &[], 2203, 90, Whip, 0, None, Plain),
            court(mo, "bb-nfhs", L94, 2204, 60, Mixed, 0, None, Plain),
            court(mo, "bb-nba", &[], 2205, 60, Pan, 0, None, Plain),
            court(oc, "bb-ncaa", &[], 2301, 90, Static, 16, None, Plain),
            court(oc, "bb-nfhs", &[], 2302, 90, Mixed, 12, None, Plain),
            court(oc, "bb-ncaa", &[], 2303, 60, Pan, 10, None, Plain),
            court(oc, "bb-nba", &[], 2304, 45, Static, 10, None, Plain),
            court(gl, "bb-ncaa", &[], 2401, 45, Static, 8, Some(0.0), Plain),
            court(gl, "bb-ncaa", &[], 2402, 45, Static, 8, Some(0.3), Plain),
            court(gl, "bb-ncaa", &[], 2403, 45, Static, 8, Some(0.6), Plain),
            court(gl, "bb-ncaa", &[], 2404, 45, Static, 8, Some(1.0), Plain),
            court(
                gl,
                "bb-nfhs",
                &[],
                LOW_END_SEEDS[0],
                60,
                Static,
                8,
                Some(0.8),
                Plain,
            ),
            court(
                gl,
                "bb-ncaa",
                &[],
                LOW_END_SEEDS[1],
                60,
                Pan,
                8,
                Some(1.0),
                Plain,
            ),
            court(go, "bb-ncaa", &[], 2501, 90, Static, 0, None, SmallBump),
            court(go, "bb-nfhs", &[], 2502, 90, Static, 0, None, MountShift),
            court(go, "bb-ncaa", &[], 2503, 90, Static, 0, None, Drift),
            court(go, "bb-nfhs", &[], 2504, 90, Static, 0, None, Shake),
            court(go, "bb-ncaa", &[], 2505, 90, Static, 0, None, ZoomMoved),
            court(go, "bb-ncaa", &[], 2506, 90, Static, 6, None, Drift),
            court(go, "bb-nfhs", &[], 2507, 45, Static, 0, None, Crowd),
            court(go, "bb-ncaa", &[], 2508, 45, Static, 0, None, NoMarking),
            court(go, "bb-nba", &[], 2509, 45, Static, 0, None, SmallBump),
            // M3-07 (Caleb, 2026-12-16): a 2x extender switched in on a
            // locked shot is a camera change; the gate must drop the logo.
            court(go, "bb-ncaa", &[], 2510, 60, Static, 0, None, Extender),
            court(am, "bb-ncaa", &[], 2601, 45, Static, 0, None, MirrorAmbig),
            court(am, "bb-nfhs", &[], 2602, 45, Static, 0, None, MirrorAmbig),
            court(am, "bb-nba", &[], 2603, 45, Static, 0, None, MirrorAmbig),
        ],
        Set::Ci => vec![
            court(st, "bb-ncaa", &[], 3101, 3, Static, 0, None, Plain),
            court(mo, "bb-nfhs", L94, 3201, 3, Pan, 0, None, Plain),
            court(oc, "bb-ncaa", &[], 3301, 3, Static, 8, None, Plain),
            court(
                gl,
                "bb-nfhs",
                &[],
                LOW_END_SEEDS[2],
                2,
                Static,
                6,
                Some(1.0),
                Plain,
            ),
            court(go, "bb-ncaa", &[], 3501, 4, Static, 0, None, SmallBump),
            court(am, "bb-nba", &[], 3601, 2, Static, 0, None, MirrorAmbig),
        ],
        Set::RepairTuning => repair_tuning_defs(REPAIR_TUNING_BASE),
    }
}

/// Flicker of the `SYN-BB-STATIC` rows, `(amp, hz)` (D-046 i): the beat
/// of 120 Hz lamp ripple against twice the frame rate (`120 - 2 * 60000 /
/// 1001` Hz, 0.12 Hz) at 3 %, and a 5 % ripple at 7.5 Hz (a driver's
/// ripple aliased by the frame rate: eight frames a period).
pub const FLICKER_BEAT: (f64, f64) = (0.03, 120.0 - 2.0 * 60_000.0 / 1001.0);
pub const FLICKER_FAST: (f64, f64) = (0.05, 7.5);

/// The shake clip's peak view displacement, pixels: the median over the
/// picture, largest over the clip's frames (T-STILL "shake 0.1 to 2 px").
pub const SHAKE_PX: f64 = 1.5;

/// Seeds whose generated court camera is the low end position (1.8 to
/// 3.5 m up beyond the end line, D-038 g), found by `diag_court_cameras`
/// and checked by `gloss_low_end_rows_use_low_end_cameras`.
pub const LOW_END_SEEDS: [u64; 3] = [2406, 2410, 3402];

/// The turf suite (card M1-05).
fn p1_clip_defs(set: Set) -> Vec<ClipDef> {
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
        // The repair set is court-only (D-066); `synth suite` refuses it here.
        Set::RepairTuning => Vec::new(),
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
    /// Every present paint has a mirror twin across the court's centre
    /// (card M2-14), and at least two are present in every frame.
    OnlyMirrored,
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

/// Paint indices with a mirror twin (card M2-14): another paint of the
/// same layer whose box is this one's reflected in `x = 0` (within 1 cm),
/// the paint itself clear of the centre (`|x| > 0.5 m` on its near side)
/// and not an image (the two test images differ, so a logo box is never
/// ambiguous).
fn mirrored_paints(scene: &Scene<'_>) -> BTreeSet<usize> {
    const TOL_M: f64 = 0.01;
    let close = |a: f64, b: f64| (a - b).abs() <= TOL_M;
    let mut out = BTreeSet::new();
    for (k, p) in scene.paints.iter().enumerate() {
        // Clear of the centre on one side, and not an image.
        let clear = p.bbox.x0 > 0.5 || p.bbox.x1 < -0.5;
        if p.image.is_some() || p.bbox.is_empty() || !clear {
            continue;
        }
        let twin = scene.paints.iter().enumerate().any(|(j, q)| {
            j != k
                && q.layer == p.layer
                && q.image.is_none()
                && close(q.bbox.x0, -p.bbox.x1)
                && close(q.bbox.x1, -p.bbox.x0)
                && close(q.bbox.y0, p.bbox.y0)
                && close(q.bbox.y1, p.bbox.y1)
        });
        if twin {
            out.insert(k);
        }
    }
    out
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

/// The largest per-frame median view displacement against frame 0 over
/// frames `0..frames` (the truth's `view_displacement_px.median`); `None`
/// when a frame's view cannot be measured.
pub(crate) fn peak_view_displacement_px(spec: &ShotSpec, frames: u32) -> Option<f64> {
    let cam0 = spec.camera_at(frame_time_s(0))?;
    let mut peak = 0.0_f64;
    for n in 0..frames {
        let cam = spec.camera_at(frame_time_s(n))?;
        let (median, _) = shot::view_displacement_px(&cam0, &cam, &spec.surface)?;
        peak = peak.max(median);
    }
    Some(peak)
}

/// A step event's time half way between frames `k - 1` and `k`: outside
/// both frames' shutter intervals (open 1/120 s centred on the frame
/// time), so no frame mixes the two states.
pub(crate) fn between_frames(k: u32) -> f64 {
    0.5 * (frame_time_s(k.saturating_sub(1)) + frame_time_s(k))
}

/// The locked-camera gate-off frames (D-047 e): runs `[start, end)` of
/// frames whose truth median view displacement against `cam0` exceeds
/// [`LOCKED_MOVED_PX`] or cannot be measured.
pub(crate) fn moved_runs(spec: &ShotSpec, cam0: &CameraModel, frames: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut start: Option<u32> = None;
    for n in 0..=frames {
        let moved = n < frames
            && spec
                .camera_at(frame_time_s(n))
                .and_then(|c| shot::view_displacement_px(cam0, &c, &spec.surface))
                .is_none_or(|(median, _)| median > LOCKED_MOVED_PX);
        match (moved, start) {
            (true, None) => start = Some(n),
            (false, Some(s)) => {
                out.push((s, n));
                start = None;
            }
            _ => {}
        }
    }
    out
}

/// Whip frames: runs `[start, end)` of frames whose picture centre moves
/// faster than [`WHIP_PX_PER_FRAME`]; the gate is off there.
pub(crate) fn whip_runs(spec: &ShotSpec, frames: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    let mut start: Option<u32> = None;
    for n in 0..=frames {
        let fast = n < frames && super::centre_speed_px(spec, n) > WHIP_PX_PER_FRAME;
        match (fast, start) {
            (true, None) => start = Some(n),
            (false, Some(s)) => {
                out.push((s, n));
                start = None;
            }
            _ => {}
        }
    }
    out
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
            let mut gaps: Vec<f64> = xs
                .windows(2)
                .map(|w| 0.5 * (w[0] + w[1]))
                .filter(|x| x.abs() <= 0.75 * hl)
                .collect();
            if spec.court.is_some() {
                // A court's full-width lines are the end and division
                // lines only; the clear hardwood lies between the
                // three-point arcs and the centre circle, so try a grid.
                gaps = (0..)
                    .map(|k| -0.75 * hl + 0.5 * f64::from(k))
                    .take_while(|x| *x <= 0.75 * hl)
                    .collect();
            }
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
        Kind::SmallBump => {
            let k = d.frames * 2 / 5;
            spec.mount_shift = Some(MountShift {
                t_s: between_frames(k),
                d_roll_rad: 0.0,
                d_pitch_rad: 0.05_f64.to_radians(),
            });
        }
        Kind::Drift => {
            let k = d.frames / 5;
            spec.mount_drift = Some(MountDrift {
                t_s: between_frames(k),
                roll_rate_rad_s: 0.0,
                pitch_rate_rad_s: 0.03_f64.to_radians(),
            });
        }
        Kind::Shake => {
            // Sized by its truth (review round 1, F1): a mount shake's
            // picture motion depends on where the head points (at a wide
            // pan the mount's pitch turns mostly into roll), so the
            // amplitude is scaled until the largest per-frame median view
            // displacement is SHAKE_PX. The view moves linearly with a
            // small amplitude; two passes settle it.
            let k = d.frames / 5;
            let focal_px = spec.ptz_at(frame_time_s(0)).focal_px;
            let mut shake = MountShake {
                t_s: between_frames(k),
                amp_rad: SHAKE_PX / focal_px,
                hz: 4.0,
                roll_share: 0.3,
            };
            for _ in 0..2 {
                spec.mount_shake = Some(shake);
                let peak = peak_view_displacement_px(&spec, d.frames).ok_or_else(|| {
                    format!(
                        "synth suite: {}: shake view displacement unavailable",
                        d.id()
                    )
                })?;
                if !peak.is_finite() || peak <= 0.0 {
                    return Err(format!(
                        "synth suite: {}: the shake does not move the view",
                        d.id()
                    ));
                }
                shake.amp_rad *= SHAKE_PX / peak;
            }
            spec.mount_shake = Some(shake);
        }
        Kind::ZoomMoved => {
            let k = d.frames / 2;
            spec.extender = Some(Extender {
                t_s: between_frames(k),
                factor: 1.03,
            });
        }
        Kind::MirrorAmbig => {
            // Aim at one lane or end: a grid over the half court beyond
            // 0.5 hl, both ends.
            let mut lines: Vec<f64> = Vec::new();
            let mut x = 0.5 * hl;
            while x <= 0.95 * hl {
                lines.push(x);
                lines.push(-x);
                x += 0.5;
            }
            let aims = aim_grid(&spec, &lines, &Y_FRACTIONS, hw);
            let probe = Scene::new(&spec, &field);
            let mirrored = mirrored_paints(&probe);
            search_hold(
                &mut spec,
                &field,
                &aims,
                &[10000.0, 12000.0, 15000.0, 8000.0, 18000.0, 6000.0],
                &move |scene, view| {
                    let hit = paints_in_view(scene, view, 0.15);
                    view.iter().all(Option::is_some)
                        && hit.len() >= 2
                        && hit.iter().all(|k| mirrored.contains(k))
                },
                "mirror-trap",
            )?;
            identity = "ambiguous";
            check = Check::OnlyMirrored;
        }
    }
    // Locked-camera disturbances (card M2-14): gate off wherever the view
    // has moved by more than LOCKED_MOVED_PX against frame 0 (the
    // calibrated view), every disturbance kind alike (review round 1,
    // F1). Court clips only; a turf clip's manifest is unchanged.
    if spec.court.is_some()
        && matches!(
            d.kind,
            Kind::SmallBump
                | Kind::Drift
                | Kind::Shake
                | Kind::ZoomMoved
                | Kind::MountShift
                | Kind::Extender
        )
        && let Some(cam0) = spec.camera_at(frame_time_s(0))
    {
        let why = match d.kind {
            Kind::SmallBump => "bump 0.05 deg in pitch".to_owned(),
            Kind::Drift => "drift 0.03 deg/s in pitch".to_owned(),
            Kind::Shake => format!("shake {SHAKE_PX} px peak at 4 Hz"),
            Kind::ZoomMoved => "zoom moved 3 %".to_owned(),
            Kind::MountShift => "mount shifted 0.5 deg in pitch".to_owned(),
            _ => "2x range extender switched in".to_owned(),
        };
        gate_off.clear();
        for (s, n) in moved_runs(&spec, &cam0, d.frames) {
            gate_off.push((s, n, format!("{why}: view moved over {LOCKED_MOVED_PX} px")));
        }
    }
    for (s, n) in whip_runs(&spec, d.frames) {
        gate_off.push((
            s,
            n,
            format!("whip: picture centre over {WHIP_PX_PER_FRAME} px/frame"),
        ));
    }
    // Lighting flicker (card M2-14): court rows only.
    if let Some(f) = d.flicker {
        if spec.court.is_none() {
            return Err(format!("synth suite: {}: flicker needs a court", d.id()));
        }
        spec.light_flicker = Some(f);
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
        Check::OnlyMirrored => {
            let mirrored: BTreeSet<&str> = mirrored_paints(&scene)
                .into_iter()
                .map(|k| scene.paints[k].id.as_str())
                .collect();
            for id in r.paint_frames.keys() {
                if !mirrored.contains(id.as_str()) {
                    problems.push(format!("unmirrored paint {id} in view"));
                }
            }
            if let Some((n, c)) = r.paints_per_frame.iter().enumerate().find(|(_, c)| **c < 2) {
                problems.push(format!("frame {n}: {c} mirrored markings in view (need 2)"));
            }
        }
    }
    // Court region sanity (card M2-14, D-038 b): every court clip has 2
    // lanes, 2 three-point areas and 1 centre disc, or it fails.
    if b.spec.court.is_some() {
        let r = super::court::court_regions(&b.field);
        if r.lanes.len() != 2 || r.three_point.len() != 2 || r.centre_disc.is_none() {
            problems.push(format!(
                "court regions: {} lanes, {} three-point areas, {} centre disc (need 2, 2, 1)",
                r.lanes.len(),
                r.three_point.len(),
                usize::from(r.centre_disc.is_some())
            ));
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
/// each, and `matte/` (and `reflection/` when present, court clips) as one
/// digest each over (file name, bytes) in name order.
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
    for sub in ["matte", "reflection"] {
        let mdir = dir.join(sub);
        if sub != "matte" && !mdir.is_dir() {
            continue;
        }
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
            path: format!("{sub}/"),
            files: names.len() as u64,
            bytes,
            fnv1a64: state,
        });
    }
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
    suite: Suite,
    out: PathBuf,
    set: Set,
    only: Option<String>,
    threads: usize,
}

fn parse_suite(args: &[String]) -> Result<SuiteArgs, String> {
    let mut it = args.iter();
    let suite = match it.next().map(String::as_str) {
        Some(name) => Suite::parse(name).ok_or_else(|| {
            format!(
                "synth suite: unknown suite '{name}' (only {SUITE}, {COURT_SUITE})\n{SUITE_USAGE}"
            )
        })?,
        None => return Err(format!("synth suite: name the suite\n{SUITE_USAGE}")),
    };
    let subs = suite.sub_suites();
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
                set = Set::parse(v).ok_or_else(|| {
                    format!("synth suite: --set: '{v}' is not full|ci|{REPAIR_TUNING_SET}")
                })?;
            }
            "--only" => {
                let v = value("--only")?;
                if !subs.contains(&v.as_str()) {
                    return Err(format!("synth suite: --only: '{v}' is not one of {subs:?}"));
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
    if set == Set::RepairTuning && suite != Suite::Court {
        return Err(format!(
            "synth suite: --set {REPAIR_TUNING_SET} is a {COURT_SUITE} set (D-066)"
        ));
    }
    Ok(SuiteArgs {
        suite,
        out,
        set,
        only,
        threads,
    })
}

pub(super) fn clip_args(d: &ClipDef, out: PathBuf, threads: usize) -> Args {
    Args {
        out,
        preset: d.preset.to_owned(),
        params: d.params_owned(),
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

pub(super) fn options_json(o: &Options) -> Value {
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
        "floor": match o.floor {
            FloorKind::Turf => "turf",
            FloorKind::Hardwood => "hardwood",
        },
        "gloss": o.gloss,
    })
}

pub(super) fn recipe_json(d: &ClipDef, b: &Built) -> Value {
    json!({
        "kind": d.kind.as_str(),
        "options": options_json(&d.options),
        "mount_shift": b.spec.mount_shift.map(|s| json!({"t_s": s.t_s, "d_roll_rad": s.d_roll_rad, "d_pitch_rad": s.d_pitch_rad})),
        "extender": b.spec.extender.map(|x| json!({"t_s": x.t_s, "factor": x.factor})),
        "mount_drift": b.spec.mount_drift.map(|x| json!({"t_s": x.t_s, "roll_rate_rad_s": x.roll_rate_rad_s, "pitch_rate_rad_s": x.pitch_rate_rad_s})),
        "mount_shake": b.spec.mount_shake.map(|x| json!({"t_s": x.t_s, "amp_rad": x.amp_rad, "hz": x.hz, "roll_share": x.roll_share})),
        "light_flicker": b.spec.light_flicker.map(|f| json!({"amp": f.amp, "hz": f.hz, "phase_rad": f.phase_rad})),
        "crowd": b.spec.crowd.is_some(),
        "gloss_level": b.spec.court.as_ref().map(|c| c.gloss.gloss),
        "image_logos": b.spec.image_logos().iter().map(|(s, w, h)| json!({"seed": s, "width": w, "height": h})).collect::<Vec<_>>(),
    })
}

/// Loads (once) the sport a clip needs: its preset with its `--param`
/// overrides.
fn sport_for<'s>(
    d: &ClipDef,
    sports: &'s mut BTreeMap<String, (String, SportDefinition)>,
) -> Result<&'s (String, SportDefinition), String> {
    let key = d.sport_key();
    if !sports.contains_key(&key) {
        let (name, path) = resolve_preset_with(d.preset, &d.params_owned())?;
        sports.insert(key.clone(), (name, load_sport(&path)?));
    }
    Ok(&sports[&key])
}

/// Renders one clip into `dir` and returns its manifest entry and whether
/// it passed (generator self-check, T-FILEIO where run, expectations).
fn render_clip(
    d: &ClipDef,
    dir: &Path,
    threads: usize,
    fileio_run: bool,
    sports: &mut BTreeMap<String, (String, SportDefinition)>,
    log: &mut dyn Write,
) -> Result<(Value, bool, Vec<Sum>), String> {
    let (preset_name, sport) = sport_for(d, sports)?;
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
        "params": d.params_json(),
        "sport": sport.id(),
        "seed": d.seed,
        "frames": d.frames,
        "recipe": recipe_json(d, &b),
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
            "reflection": if b.spec.court.is_some() { json!("reflection/NNNNNN.pgm (reflection mask, D-038 d; floor in the matte)") } else { Value::Null },
            "view_displacement": if b.spec.court.is_some() { json!("truth.jsonl view_displacement_px per frame against frame 0 (median, max over a 4x4 grid; T-STILL)") } else { Value::Null },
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
            "reflection": r.reflection.map(|(mean, px)| json!({ "mean": mean, "nonzero_px": px })),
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
    for d in clip_defs(a.suite, a.set) {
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
        "suite": a.suite.as_str(),
        "set": a.set.as_str(),
        "only": a.only,
        "generator": {
            "command": "notele-tools synth suite",
            "truth_format_version": super::truth::FORMAT_VERSION,
        },
        "host_scope": host_scope(),
        "checksum": {
            "algorithm": "fnv1a64 over each file's bytes; matte/ and reflection/ are one digest each over (file name, file fnv1a64) in name order",
            "scope": "reproducible on the host scope above only (D-022 e); summary.json (timings) is not checksummed",
        },
        "sub_suites": a.suite.sub_suites(),
        "pass": all_pass,
        "fileio": if fileio_run { "run" } else { "NOT RUN" },
        "totals": {
            "clips": clips.len(),
            "frames": frames,
            "files": files,
            "bytes": bytes,
            "elapsed_s_informational": elapsed,
        },
        "sub_suite_totals": sub_suite_totals(a.suite, &clips),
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
        "synth suite: {} set {}: {} clips, {frames} frames, {files} files, {bytes} bytes in {elapsed:.1} s; manifest {}; {}",
        a.suite.as_str(),
        a.set.as_str(),
        manifest["totals"]["clips"],
        path.display(),
        if all_pass { "PASS" } else { "FAIL" }
    );
    Ok(all_pass)
}

/// Per sub-suite sums of the manifest's clip entries (in the suite's
/// sub-suite order): clips, frames, bytes, reprojection max and counts, the
/// generator's `unusable_px` and `fallback_px`, gate-off frames, T-FILEIO
/// status and pass.
pub fn sub_suite_totals(suite: Suite, clips: &[Value]) -> Value {
    let mut out = serde_json::Map::new();
    for sub in suite.sub_suites() {
        let mine: Vec<&Value> = clips.iter().filter(|c| c["sub_suite"] == *sub).collect();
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
            (*sub).to_owned(),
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
    pub suite: Suite,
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
    let suite = value["suite"]
        .as_str()
        .and_then(Suite::parse)
        .ok_or_else(|| format!("{}: no known suite", path.display()))?;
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
        suite,
        set,
        value,
    })
}

/// `[{name, value}]` as pairs.
fn params_from_json(v: &Value) -> Option<Vec<(String, String)>> {
    v.as_array()?
        .iter()
        .map(|p| {
            Some((
                p["name"].as_str()?.to_owned(),
                p["value"].as_str()?.to_owned(),
            ))
        })
        .collect()
}

impl Manifest {
    pub fn clips(&self) -> &[Value] {
        self.value["clips"].as_array().map_or(&[], Vec::as_slice)
    }

    /// The recipe of a manifest clip, checked against the entry's seed,
    /// preset, `--param` overrides and frame count.
    pub fn def_of(&self, clip: &Value) -> Result<ClipDef, String> {
        let id = clip["id"].as_str().unwrap_or_default();
        let d = clip_defs(self.suite, self.set)
            .into_iter()
            .find(|d| d.id() == id)
            .ok_or_else(|| {
                format!(
                    "{id}: not a clip of {} set {}",
                    self.suite.as_str(),
                    self.set.as_str()
                )
            })?;
        if clip["seed"].as_u64() != Some(d.seed)
            || clip["frames"].as_u64() != Some(u64::from(d.frames))
            || clip["preset"].as_str() != Some(d.preset)
        {
            return Err(format!(
                "{id}: manifest seed/frames/preset differ from the recipe"
            ));
        }
        let params = clip
            .get("params")
            .map_or(Some(Vec::new()), params_from_json)
            .ok_or_else(|| format!("{id}: bad params list"))?;
        if params != d.params_owned() {
            return Err(format!(
                "{id}: manifest params {params:?} differ from the recipe's {:?}",
                d.params
            ));
        }
        Ok(d)
    }
}

/// Problems with a clip's `clip.json` `preset.params` against the manifest
/// entry (card M2-14): `eval` rebuilds a parametrised court from them, so
/// a clip whose params were stripped or changed is a FAIL even when the
/// checksums are not compared.
fn verify_clip_params(clip: &Value, dir: &Path) -> Vec<String> {
    let id = clip["id"].as_str().unwrap_or_default();
    let Some(want) = clip
        .get("params")
        .map_or(Some(Vec::new()), params_from_json)
    else {
        return vec![format!("{id}: bad params list in the manifest")];
    };
    let path = dir.join("clip.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) => return vec![format!("{id}: {}: {e}", path.display())],
    };
    let v: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => return vec![format!("{id}: {}: {e}", path.display())],
    };
    let got = v["preset"]
        .get("params")
        .map_or(Some(Vec::new()), params_from_json);
    match got {
        Some(g) if g == want => Vec::new(),
        Some(g) => vec![format!(
            "{id}: clip.json preset.params {g:?}, manifest {want:?}"
        )],
        None => vec![format!("{id}: clip.json preset.params unreadable")],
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
        bad.extend(verify_clip_params(clip, &dir));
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

    fn sport_of(d: &ClipDef) -> SportDefinition {
        let (_, path) = resolve_preset_with(d.preset, &d.params_owned()).unwrap();
        load_sport(&path).unwrap()
    }

    #[test]
    fn clip_ids_are_unique_and_cover_every_sub_suite() {
        for suite in [Suite::P1, Suite::Court] {
            for set in [Set::Full, Set::Ci] {
                let defs = clip_defs(suite, set);
                let ids: BTreeSet<String> = defs.iter().map(ClipDef::id).collect();
                assert_eq!(ids.len(), defs.len(), "{suite:?} {set:?}");
                for s in suite.sub_suites() {
                    assert!(
                        defs.iter().any(|d| d.sub_suite == *s),
                        "{suite:?} {set:?} lacks {s}"
                    );
                }
                let seeds: BTreeSet<u64> = defs.iter().map(|d| d.seed).collect();
                assert_eq!(
                    seeds.len(),
                    defs.len(),
                    "{suite:?} {set:?} seeds must be distinct"
                );
            }
        }
        // The two suites' seeds are disjoint too, so a clip is never
        // confused across suites.
        let p1: BTreeSet<u64> = [Set::Full, Set::Ci]
            .iter()
            .flat_map(|s| clip_defs(Suite::P1, *s))
            .map(|d| d.seed)
            .collect();
        let bb: BTreeSet<u64> = [Set::Full, Set::Ci]
            .iter()
            .flat_map(|s| clip_defs(Suite::Court, *s))
            .map(|d| d.seed)
            .collect();
        assert!(p1.is_disjoint(&bb));
    }

    /// The court suite's coverage (card M2-14): ncaa and nfhs in every
    /// sub-suite, nba present, the NFHS length range (90 and 94 ft) and a
    /// lane-width `--param` row, gloss 0 to 1 with the low end seeds.
    #[test]
    fn court_suite_covers_the_presets_params_and_gloss_levels() {
        let defs = clip_defs(Suite::Court, Set::Full);
        for s in COURT_SUB_SUITES {
            for p in ["bb-ncaa", "bb-nfhs"] {
                assert!(
                    defs.iter().any(|d| d.sub_suite == s && d.preset == p),
                    "{s} lacks {p}"
                );
            }
        }
        assert!(defs.iter().any(|d| d.preset == "bb-nba"));
        let has = |n: &str, v: &str| defs.iter().any(|d| d.params.contains(&(n, v)));
        assert!(has("court_length", "90 ft") && has("court_length", "94 ft"));
        assert!(has("lane_width_outside", "16 ft"));
        let gloss: BTreeSet<u32> = defs
            .iter()
            .filter(|d| d.sub_suite == "SYN-BB-GLOSS")
            .filter_map(|d| d.options.gloss.map(|g| (g * 100.0).round() as u32))
            .collect();
        assert_eq!(gloss, [0, 30, 60, 80, 100].into_iter().collect());
        for d in &defs {
            if d.sub_suite == "SYN-BB-GLOSS" {
                assert!(d.options.gloss.is_some(), "{}", d.id());
            }
            assert_eq!(d.options.floor, FloorKind::Hardwood, "{}", d.id());
        }
        // Every court row has the test images in its logo regions.
        let ci = clip_defs(Suite::Court, Set::Ci);
        for d in defs.iter().chain(ci.iter()) {
            let b = build(d, &sport_of(d)).unwrap();
            assert_eq!(b.spec.image_logos().len(), 2, "{}", d.id());
        }
    }

    /// The GLOSS rows that claim a low end camera get one (D-038 g, the
    /// position where the Schlick weight is largest).
    #[test]
    fn gloss_low_end_rows_use_low_end_cameras() {
        for set in [Set::Full, Set::Ci] {
            for d in clip_defs(Suite::Court, set) {
                if !LOW_END_SEEDS.contains(&d.seed) {
                    continue;
                }
                let b = build(&d, &sport_of(&d)).unwrap();
                let dims = coverage::field_dims(&b.field);
                let c = b.spec.mount.rotation_centre;
                assert!(
                    c.x.abs() > dims.half_length_m && c.z <= 3.5,
                    "{}: mount {c:?} is not a low end camera",
                    d.id()
                );
            }
        }
    }

    #[test]
    fn every_recipe_builds_and_tight_shots_frame_what_they_claim() {
        for suite in [Suite::P1, Suite::Court] {
            for set in [Set::Full, Set::Ci] {
                for d in clip_defs(suite, set) {
                    let s = sport_of(&d);
                    let b = build(&d, &s).unwrap_or_else(|e| panic!("{}: {e}", d.id()));
                    let scene = Scene::new(&b.spec, &b.field);
                    let view = footprint(&b.spec, 0, VIEW_COLS, VIEW_ROWS);
                    match d.kind {
                        Kind::NoMarking => {
                            assert!(paints_in_view(&scene, &view, 0.15).is_empty())
                        }
                        Kind::Crowd => assert!(paints_in_view(&scene, &view, 0.2).is_empty()),
                        _ => {}
                    }
                    // A clip built to show no paint has no reprojection
                    // samples, so it must be judged by the no-paint
                    // expectation.
                    if matches!(d.kind, Kind::NoMarking | Kind::Crowd) {
                        assert_eq!(b.expect.check, Check::NoPaint, "{}", d.id());
                    }
                    match d.kind {
                        Kind::Ambig => {
                            let rep = repeated_paints(&scene);
                            let hit = paints_in_view(&scene, &view, 0.15);
                            assert!(hit.len() >= 2 && hit.is_subset(&rep), "{}", d.id());
                        }
                        Kind::MirrorAmbig => {
                            let mir = mirrored_paints(&scene);
                            let hit = paints_in_view(&scene, &view, 0.15);
                            assert!(hit.len() >= 2 && hit.is_subset(&mir), "{}", d.id());
                            assert_eq!(b.expect.check, Check::OnlyMirrored);
                        }
                        Kind::MountShift | Kind::Extender | Kind::SmallBump | Kind::ZoomMoved => {
                            let (s0, e0, _) = &b.expect.gate_off[0];
                            assert!(*s0 > 0 && *e0 == d.frames, "{}", d.id());
                            let before = b.spec.camera_at(frame_time_s(s0 - 1)).unwrap();
                            let after = b.spec.camera_at(frame_time_s(*s0)).unwrap();
                            assert_ne!(before, after);
                        }
                        Kind::Drift => {
                            // Gate off from some frame after the drift began
                            // to the end, the view displaced by more than
                            // LOCKED_MOVED_PX there and less before.
                            let (s0, e0, _) = &b.expect.gate_off[0];
                            let onset = b.spec.mount_drift.unwrap().t_s;
                            assert!(frame_time_s(*s0) > onset && *e0 == d.frames, "{}", d.id());
                            let cam0 = b.spec.camera_at(frame_time_s(0)).unwrap();
                            let disp = |n: u32| {
                                shot::view_displacement_px(
                                    &cam0,
                                    &b.spec.camera_at(frame_time_s(n)).unwrap(),
                                    &b.spec.surface,
                                )
                                .unwrap()
                                .0
                            };
                            assert!(disp(*s0) > LOCKED_MOVED_PX && disp(s0 - 1) <= LOCKED_MOVED_PX);
                        }
                        Kind::Shake => {
                            let k = b.spec.mount_shake.unwrap();
                            // Quarter period after onset: full amplitude.
                            let t = k.t_s + 0.25 / k.hz;
                            let m = b.spec.mount_at(t);
                            let pitch = m.attitude.pitch_rad - b.spec.mount.attitude.pitch_rad;
                            assert!((pitch - k.amp_rad).abs() < 1e-12);
                            // Sized by its truth: the label is the peak.
                            let peak = peak_view_displacement_px(&b.spec, d.frames).unwrap();
                            assert!((peak - SHAKE_PX).abs() < 0.01, "{}: peak {peak}", d.id());
                        }
                        _ => {}
                    }
                    // Court regions (D-038 b): 2 lanes, 2 three-point
                    // areas, 1 centre disc for every preset and parameter
                    // row, or the clip fails.
                    if b.spec.court.is_some() {
                        let r = super::super::court::court_regions(&b.field);
                        assert_eq!(
                            (r.lanes.len(), r.three_point.len(), r.centre_disc.is_some()),
                            (2, 2, true),
                            "{}",
                            d.id()
                        );
                    }
                }
            }
        }
    }

    /// Review round 1, F1: on every locked court clip (static camera) of
    /// both sets, the expected gate-off frames are exactly the frames whose
    /// ground-truth view displacement (median against frame 0, as written
    /// to `truth.jsonl`) exceeds LOCKED_MOVED_PX, apart from frames gated
    /// for a whip, a crowd or a tight shot. Recomputed from the camera
    /// here, independently of the builder's derivation.
    #[test]
    fn locked_court_gate_off_matches_the_truth() {
        let mut moved_clips = 0;
        for set in [Set::Full, Set::Ci] {
            for d in clip_defs(Suite::Court, set) {
                if d.options.motion != Motion::Static {
                    continue;
                }
                let b = build(&d, &sport_of(&d)).unwrap();
                let cam0 = b.spec.camera_at(frame_time_s(0)).unwrap();
                let in_range = |n: u32, f: &dyn Fn(&str) -> bool| {
                    b.expect
                        .gate_off
                        .iter()
                        .any(|(s, e, why)| n >= *s && n < *e && f(why))
                };
                let other = |why: &str| {
                    why.starts_with("whip") || why.starts_with("crowd") || why.starts_with("tight")
                };
                let mut any = false;
                for n in 0..d.frames {
                    if in_range(n, &other) {
                        continue;
                    }
                    let truth = b
                        .spec
                        .camera_at(frame_time_s(n))
                        .and_then(|c| shot::view_displacement_px(&cam0, &c, &b.spec.surface))
                        .map(|(median, _)| median);
                    let moved = truth.is_none_or(|m| m > LOCKED_MOVED_PX);
                    any |= moved;
                    let gated = in_range(n, &|why| !other(why));
                    assert_eq!(
                        gated,
                        moved,
                        "{} frame {n}: gate-off {gated}, truth median {truth:?} px (limit {LOCKED_MOVED_PX})",
                        d.id()
                    );
                }
                moved_clips += usize::from(any);
            }
        }
        // Not vacuous: the GATEOFF disturbances move the view.
        assert!(moved_clips >= 5, "{moved_clips}");
    }

    /// The lighting flicker (review round 1, F3): on the ncaa and nfhs
    /// STATIC rows of the full set only, recorded in the spec, and the
    /// gain is the model's.
    #[test]
    fn static_court_rows_flicker() {
        let defs = clip_defs(Suite::Court, Set::Full);
        let flick: Vec<&ClipDef> = defs.iter().filter(|d| d.flicker.is_some()).collect();
        let presets: BTreeSet<&str> = flick.iter().map(|d| d.preset).collect();
        assert_eq!(presets, ["bb-ncaa", "bb-nfhs"].into_iter().collect());
        for d in &flick {
            assert_eq!(d.sub_suite, "SYN-BB-STATIC", "{}", d.id());
            assert!(d.name.contains("-flicker-"), "{}", d.id());
            let b = build(d, &sport_of(d)).unwrap();
            let f = b.spec.light_flicker.unwrap();
            assert_eq!(Some(f), d.flicker);
            let gains: Vec<f64> = (0..d.frames).map(|n| b.spec.light_gain(n)).collect();
            let (lo, hi) = gains
                .iter()
                .fold((f64::MAX, f64::MIN), |(l, h), g| (l.min(*g), h.max(*g)));
            assert!(lo >= 1.0 - f.amp - 1e-12 && hi <= 1.0 + f.amp + 1e-12);
            // Visible within the clip: at least 1.5 % of swing.
            assert!(hi - lo > 0.015, "{}: {lo}..{hi}", d.id());
        }
        // The CI set and the turf suite stay without it.
        for set in [Set::Full, Set::Ci] {
            for d in clip_defs(Suite::P1, set) {
                assert!(d.flicker.is_none());
            }
        }
        assert!(
            clip_defs(Suite::Court, Set::Ci)
                .iter()
                .all(|d| d.flicker.is_none())
        );
        // A shot without flicker has unit gain everywhere.
        let plain = &defs[2];
        let b = build(plain, &sport_of(plain)).unwrap();
        assert!(b.spec.light_flicker.is_none() && b.spec.light_gain(7) == 1.0);
    }

    /// Review round 1, F2: `eval logo --suite` wants one pose per clip not
    /// built as a tight shot (29 full, 5 CI).
    #[test]
    fn logo_poses_wanted_come_from_the_recipes() {
        let wanted = |set| {
            clip_defs(Suite::Court, set)
                .iter()
                .filter(|d| d.logo_in_view_expected())
                .count()
        };
        assert_eq!((wanted(Set::Full), wanted(Set::Ci)), (29, 5));
    }

    #[test]
    fn whip_clips_have_gate_off_frames() {
        let d = clip_defs(Suite::P1, Set::Full)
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
        let d = clip_defs(Suite::P1, Set::Ci)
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

    /// Lists the court cameras the suite's seeds generate (to pick
    /// LOW_END_SEEDS).
    #[test]
    #[ignore = "diagnostic"]
    fn diag_court_cameras() {
        let s = sport("bb-ncaa");
        let o = Options {
            floor: FloorKind::Hardwood,
            ..Options::default()
        };

        for seed in 2400..2420u64 {
            let (spec, field) = prepare(&s, seed, 2, &o);
            let dims = coverage::field_dims(&field);
            let c = spec.mount.rotation_centre;
            eprintln!(
                "seed {seed}: mount {c:?} hl {} {}",
                dims.half_length_m,
                if c.x.abs() > dims.half_length_m && c.z <= 3.5 {
                    "LOW END"
                } else {
                    ""
                }
            );
        }
        for seed in 3400..3410u64 {
            let (spec, field) = prepare(&s, seed, 2, &o);
            let dims = coverage::field_dims(&field);
            let c = spec.mount.rotation_centre;
            eprintln!(
                "seed {seed}: mount {c:?} hl {} {}",
                dims.half_length_m,
                if c.x.abs() > dims.half_length_m && c.z <= 3.5 {
                    "LOW END"
                } else {
                    ""
                }
            );
        }
    }

    #[test]
    #[ignore = "diagnostic"]
    fn diag_matte_tuning_mounts() {
        let options = Options {
            floor: FloorKind::Hardwood,
            ..Options::default()
        };
        // Fresh candidates, outside the full/CI ranges. Recipe metadata only:
        // mount class is not rendered evidence or a substitute for T-MATTE.
        let start = std::env::var("NOTELE_TUNING_SEED_START")
            .map(|s| s.parse::<u64>().unwrap())
            .unwrap_or(4101);
        assert!(start >= 4101);
        for preset in ["bb-ncaa", "bb-nfhs", "bb-nba"] {
            let tuning = sport(preset);
            for seed in start..start + 60 {
                let (spec, field) = prepare(&tuning, seed, 8, &options);
                let dims = coverage::field_dims(&field);
                let c = spec.mount.rotation_centre;
                eprintln!(
                    "tuning {preset} seed {seed}: mount {c:?} {}",
                    if c.x.abs() > dims.half_length_m && c.z <= 3.5 {
                        "LOW END"
                    } else {
                        "HIGH SIDE"
                    }
                );
            }
        }
    }

    #[test]
    #[ignore = "diagnostic"]
    fn diag_no_marking() {
        let d = clip_defs(Suite::P1, Set::Ci)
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

    /// The court camera's kind as the built shot shows it (D-038 g): low end
    /// is beyond an end line and at most 3.5 m up, as
    /// `gloss_low_end_rows_use_low_end_cameras` checks.
    fn built_high_side(d: &ClipDef) -> bool {
        let b = build(d, &sport_of(d)).unwrap();
        let dims = coverage::field_dims(&b.field);
        let c = b.spec.mount.rotation_centre;
        let low_end = c.x.abs() > dims.half_length_m && c.z <= 3.5;
        let high_side = c.y < -dims.half_width_m && c.z >= 4.5;
        assert!(
            low_end != high_side,
            "{}: mount {c:?} is neither kind",
            d.id()
        );
        high_side
    }

    fn regression_shapes() -> Vec<ClipDef> {
        clip_defs(Suite::Court, Set::Full)
            .into_iter()
            .filter(|d| Suite::Court.matte_sub_suites().contains(&d.sub_suite))
            .collect()
    }

    /// D-066 (b): every regression OCCL/GLOSS row three times, nothing but
    /// the seed (and the name's seed) changed, seeds fresh and distinct.
    #[test]
    fn repair_tuning_rows_are_the_regression_rows_with_fresh_seeds() {
        let shapes = regression_shapes();
        assert_eq!(shapes.len(), 10);
        let rows = clip_defs(Suite::Court, Set::RepairTuning);
        assert_eq!(rows.len(), shapes.len() * REPAIR_REPLICAS);
        let mut taken: BTreeSet<u64> = BTreeSet::new();
        for set in [Set::Full, Set::Ci] {
            for suite in [Suite::P1, Suite::Court] {
                taken.extend(clip_defs(suite, set).iter().map(|d| d.seed));
            }
        }
        for (i, shape) in shapes.iter().enumerate() {
            let mine = &rows[i * REPAIR_REPLICAS..(i + 1) * REPAIR_REPLICAS];
            for d in mine {
                let mut same = d.clone();
                same.seed = shape.seed;
                same.name = shape.name.clone();
                assert_eq!(&same, shape, "{} differs beyond its seed", d.id());
                let first = REPAIR_TUNING_BASE + 1000 * i as u64;
                assert!((first..first + 1000).contains(&d.seed), "{}", d.id());
                assert!(d.name.ends_with(&format!("-s{}", d.seed)), "{}", d.name);
                assert!(taken.insert(d.seed), "{}: seed reused", d.id());
            }
        }
        // Clear of the D-061 tuning and hold-out families.
        assert!(rows.iter().all(|d| d.seed >= 640_000 && d.seed < 650_000));
        let ids: BTreeSet<String> = rows.iter().map(ClipDef::id).collect();
        assert_eq!(ids.len(), rows.len());
        assert!(clip_defs(Suite::P1, Set::RepairTuning).is_empty());
    }

    /// D-066 (b): each row's camera is of the same kind as its regression
    /// row's, read from the built shot, and the seed rule's shortcut
    /// (`court_camera_high_side`) agrees with the built shot on every seed it
    /// looked at, kept or skipped.
    #[test]
    fn repair_tuning_cameras_match_their_regression_rows() {
        let shapes = regression_shapes();
        let rows = clip_defs(Suite::Court, Set::RepairTuning);
        let mut kinds = Vec::new();
        for (i, shape) in shapes.iter().enumerate() {
            let want = built_high_side(shape);
            assert_eq!(ShotSpec::court_camera_high_side(shape.seed), want);
            kinds.push(want);
            let mine = &rows[i * REPAIR_REPLICAS..(i + 1) * REPAIR_REPLICAS];
            let first = REPAIR_TUNING_BASE + 1000 * i as u64;
            for seed in first..=mine[REPAIR_REPLICAS - 1].seed {
                let mut d = shape.clone();
                d.seed = seed;
                let kept = mine.iter().any(|m| m.seed == seed);
                assert_eq!(ShotSpec::court_camera_high_side(seed), built_high_side(&d));
                assert_eq!(kept, built_high_side(&d) == want, "seed {seed}");
            }
        }
        // The regression rows' kinds: the GLOSS low-end rows are the two
        // LOW_END_SEEDS rows; every other OCCL/GLOSS row is high side.
        let low: Vec<u64> = shapes
            .iter()
            .zip(&kinds)
            .filter(|(_, h)| !**h)
            .map(|(d, _)| d.seed)
            .collect();
        assert_eq!(low, REPAIR_EXPECTED_LOW_END);
    }

    /// The regression OCCL/GLOSS rows whose camera is at the low end.
    const REPAIR_EXPECTED_LOW_END: [u64; 2] = [2406, 2410];

    /// The seeds, pinned so the declaration shows them before any render.
    #[test]
    fn repair_tuning_seeds_are_pinned() {
        let got: Vec<(String, u64)> = clip_defs(Suite::Court, Set::RepairTuning)
            .iter()
            .map(|d| (d.id(), d.seed))
            .collect();
        let want: Vec<(String, u64)> = REPAIR_PINNED
            .iter()
            .map(|(id, s)| ((*id).to_owned(), *s))
            .collect();
        assert_eq!(got, want);
    }

    const REPAIR_PINNED: [(&str, u64); 30] = [
        ("SYN-BB-OCCL/bb-ncaa-static-s640000", 640000),
        ("SYN-BB-OCCL/bb-ncaa-static-s640002", 640002),
        ("SYN-BB-OCCL/bb-ncaa-static-s640003", 640003),
        ("SYN-BB-OCCL/bb-nfhs-mixed-s641000", 641000),
        ("SYN-BB-OCCL/bb-nfhs-mixed-s641002", 641002),
        ("SYN-BB-OCCL/bb-nfhs-mixed-s641003", 641003),
        ("SYN-BB-OCCL/bb-ncaa-pan-s642001", 642001),
        ("SYN-BB-OCCL/bb-ncaa-pan-s642005", 642005),
        ("SYN-BB-OCCL/bb-ncaa-pan-s642006", 642006),
        ("SYN-BB-OCCL/bb-nba-static-s643000", 643000),
        ("SYN-BB-OCCL/bb-nba-static-s643002", 643002),
        ("SYN-BB-OCCL/bb-nba-static-s643009", 643009),
        ("SYN-BB-GLOSS/bb-ncaa-static-g0-s644002", 644002),
        ("SYN-BB-GLOSS/bb-ncaa-static-g0-s644003", 644003),
        ("SYN-BB-GLOSS/bb-ncaa-static-g0-s644007", 644007),
        ("SYN-BB-GLOSS/bb-ncaa-static-g30-s645002", 645002),
        ("SYN-BB-GLOSS/bb-ncaa-static-g30-s645004", 645004),
        ("SYN-BB-GLOSS/bb-ncaa-static-g30-s645005", 645005),
        ("SYN-BB-GLOSS/bb-ncaa-static-g60-s646001", 646001),
        ("SYN-BB-GLOSS/bb-ncaa-static-g60-s646002", 646002),
        ("SYN-BB-GLOSS/bb-ncaa-static-g60-s646003", 646003),
        ("SYN-BB-GLOSS/bb-ncaa-static-g100-s647001", 647001),
        ("SYN-BB-GLOSS/bb-ncaa-static-g100-s647004", 647004),
        ("SYN-BB-GLOSS/bb-ncaa-static-g100-s647005", 647005),
        ("SYN-BB-GLOSS/bb-nfhs-static-g80-s648000", 648000),
        ("SYN-BB-GLOSS/bb-nfhs-static-g80-s648004", 648004),
        ("SYN-BB-GLOSS/bb-nfhs-static-g80-s648008", 648008),
        ("SYN-BB-GLOSS/bb-ncaa-pan-g100-s649000", 649000),
        ("SYN-BB-GLOSS/bb-ncaa-pan-g100-s649001", 649001),
        ("SYN-BB-GLOSS/bb-ncaa-pan-g100-s649002", 649002),
    ];

    /// The declared repair protocol lists exactly the generator's rows: id
    /// `<court>-<sub>-<seed>`, clip, shape and gloss (D-066 (b)).
    #[test]
    fn repair_protocol_rows_match_the_generator() {
        let p: Value = serde_json::from_str(include_str!(
            "../../../../data/keyer/m2-15-repair-protocol.json"
        ))
        .unwrap();
        assert_eq!(p["format"], "notele-m2-15-repair-protocol");
        assert_eq!(p["regression_shaped_rows"]["set"], REPAIR_TUNING_SET);
        assert_eq!(
            p["regression_shaped_rows"]["replicas_per_shape"],
            REPAIR_REPLICAS as u64
        );
        let shapes = regression_shapes();
        let rows = clip_defs(Suite::Court, Set::RepairTuning);
        let listed = p["rows"].as_array().unwrap();
        assert_eq!(listed.len(), rows.len());
        for (i, (d, r)) in rows.iter().zip(listed).enumerate() {
            let shape = &shapes[i / REPAIR_REPLICAS];
            let court = d.preset.strip_prefix("bb-").unwrap();
            let sub = d.sub_suite.strip_prefix("SYN-BB-").unwrap().to_lowercase();
            assert_eq!(r["id"], format!("{court}-{sub}-{}", d.seed));
            assert_eq!(r["clip"], d.id());
            assert_eq!(r["shape"], shape.id());
            let built = build(d, &sport_of(d)).unwrap();
            let gloss = built.spec.court.as_ref().unwrap().gloss.gloss;
            assert!(
                (r["gloss"].as_f64().unwrap() - gloss).abs() < 1e-9,
                "{}",
                d.id()
            );
            let groups = p["groups"][court].as_array().unwrap();
            assert!(groups.iter().any(|g| g == sub.as_str()), "{}", d.id());
        }
    }

    #[test]
    fn repair_tuning_set_parses_for_the_court_suite_only() {
        let a = |v: &[&str]| parse_suite(&v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        let ok = a(&["SYN-BB", "--out", "o", "--set", "m2-15-repair-tuning"]).unwrap();
        assert_eq!(ok.set, Set::RepairTuning);
        assert_eq!(
            Set::parse(Set::RepairTuning.as_str()),
            Some(Set::RepairTuning)
        );
        let e = match a(&["SYN-P1", "--out", "o", "--set", "m2-15-repair-tuning"]) {
            Ok(_) => panic!("SYN-P1 accepted the repair set"),
            Err(e) => e,
        };
        assert!(e.contains("SYN-BB set"), "{e}");
    }
}
