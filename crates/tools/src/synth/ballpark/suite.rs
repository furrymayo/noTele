//! `synth suite SYN-BSB` (card MB-03a; docs/ACCEPTANCE.md §11.1): the
//! ballpark suite's parts `venues` (the eight `SYN-BSB-VENUES` venues and
//! the stand-in), `opcam` (`SYN-BSB-OPCAM`: every rendered motion parameter
//! of MB-06a and the four lighting parameters at five levels, joint-worst
//! and a whole synthetic game, on the stand-in) and `gateoff`
//! (`SYN-BSB-GATEOFF`). `occl`, `net` and `dirt` are card MB-03b's.
//!
//! Layout under `--out`: `MANIFEST.json`; `SYN-BSB-VENUES/<v01..v08>/` and
//! `stand-in/` with `venue.json`, `cf-pregame/`, `cf-game/`, `high-home/`,
//! `contact-cf.ppm`, `contact-hh.ppm`; `SYN-BSB-OPCAM/<axis>/L<k>/`,
//! `joint-worst/`, `game/`; `SYN-BSB-GATEOFF/<case>/`.
//!
//! **Disk.** Kept media (VENUES, the stand-in, GATEOFF) is sized at most
//! [`KEPT_BUDGET_BYTES`] at 1080p; the plan's exact byte estimate is printed
//! before rendering and the run refuses to start when free space less the
//! estimate is under [`FREE_FLOOR_BYTES`]. OPCAM media is pruned by default:
//! each clip is rendered, its T-FILEIO and checksums recorded, `eval
//! camera-motion` run on it in process (its report kept beside the truth),
//! then its `clip.mov` deleted; `synth verify <MANIFEST> --regenerate --clip
//! <id>` re-renders it and matches the recorded checksums on the same host
//! scope. `--keep-media` keeps it.

use super::clip::{self, Built, CameraKind, Event, LightChoice, Pattern, Recipe, TrackKind};
use super::head;
use super::light::Timeline;
use super::park::Park;
use super::venue;
use crate::synth::hash;
use crate::synth::motion::clip::LABEL;
use crate::synth::motion::model::{LEVELS, OpcamModel};
use crate::synth::motion::track::{Framing, Phase};
use crate::synth::motion::{ClipPlan, clip_sums, sweep_plans};
use crate::synth::shot::{Extender, MountBump, MountMove, ShotSpec, frame_time_s};
use crate::synth::suite::{file_checksum, host_scope};
use notele_core::geometry::ImageSize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub const SUITE: &str = "SYN-BSB";
pub const MANIFEST_FORMAT: &str = "notele-synth-bsb-manifest";
pub const PLAN_FORMAT: &str = "notele-synth-bsb-plan";
pub const MANIFEST_VERSION: u32 = 1;
pub const PARTS: [&str; 3] = ["venues", "opcam", "gateoff"];
pub const MB03B_PARTS: [&str; 3] = ["occl", "net", "dirt"];
/// Kept media at most 32 GB (decimal).
pub const KEPT_BUDGET_BYTES: u64 = 32_000_000_000;
/// The run refuses when free space less the estimate is under 25 GiB.
pub const FREE_FLOOR_BYTES: u64 = 25 * 1024 * 1024 * 1024;
/// The plan's truth estimate per frame, bytes.
pub const TRUTH_BYTES_PER_FRAME: u64 = 12_000;
/// The pruned media's marker.
pub const PRUNED: &str = "pruned (regenerable: synth verify --regenerate --clip <id>)";

pub const USAGE: &str = "\
synth suite SYN-BSB --out <dir> [--part venues,opcam,gateoff] [--plan-only] [--keep-media]
      [--seed <n>] [--threads <n>] [--opcam-raster half|full] [--frozen-light]
      [--venue <id>[,<id>...]] [--axis <axis>[,<axis>...]] [--levels <k>[,<k>...]] [--case <case>[,<case>...]]
  parts occl, net, dirt are card MB-03b's; --venue/--axis/--levels/--case select a subset
  (the manifest says so); --frozen-light is the follow check's negative control";

/// The per-frame gate expectation of a GATEOFF case.
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    pub case: String,
    /// `(t0, t1, "off", reason)`; outside every span the gate is on.
    pub spans: Vec<(f64, f64, String)>,
    pub on_reason: String,
}

impl Gate {
    pub fn at(&self, t: f64) -> (&'static str, &str) {
        match self.spans.iter().find(|s| t >= s.0 && t < s.1) {
            Some(s) => ("off", s.2.as_str()),
            None => ("on", self.on_reason.as_str()),
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "case": self.case,
            "off": self.spans.iter().map(|s| json!({ "t0_s": s.0, "t1_s": s.1, "reason": s.2 })).collect::<Vec<_>>(),
            "on_reason": self.on_reason,
        })
    }
}

/// The GATEOFF cases: id and what they put in the clip.
pub const CASES: [(&str, &str); 11] = [
    (
        "whip-after-contact",
        "a whip pan after the delivery (MB-06a's whip event)",
    ),
    (
        "cut-to-camera",
        "a cut to another camera (MB-06a's cut event)",
    ),
    ("extender-step", "a 2x range extender switched in mid-hold"),
    (
        "zoom-beyond-references",
        "a zoom to 0.6 of the narrowest reference's width, beyond every reference's validated +/-15 % focal ratio (SPEC §21.4)",
    ),
    (
        "uncovered-framing",
        "a pan 30 ft toward first base: a framing no reference covers",
    ),
    (
        "bump",
        "a short mount jolt (4 mrad, 6 Hz, decaying in 0.15 s)",
    ),
    (
        "chalk-wear-at-bat",
        "box chalk wearing from fresh to 95 % over the at-bat",
    ),
    (
        "shimmer-shake-beyond",
        "shake and shimmer at 1.5 times the sweep's top (4.5 px RMS, 2.25 px RMS)",
    ),
    (
        "hard-shadow-edge",
        "lighting beyond the sweep's end: the game time after 3.5 h whose shadows change most of a reference framing",
    ),
    (
        "towers-on-dusk",
        "the towers switched on at dusk mid-hold, a step in level and colour",
    ),
    (
        "moved-camera",
        "the head translated 1.5 m mid-hold (parallax no image warp follows)",
    ),
];

fn case_overrides(case: &str) -> Vec<(&'static str, &'static str)> {
    let mut v = vec![
        ("timeline.batters", "L,R"),
        ("timeline.pitches_per_batter", "1"),
        ("timeline.lead_in_s", "0.1"),
        ("corrections.delivery_s", "1.0"),
    ];
    match case {
        "whip-after-contact" => v.extend([
            ("events.whip.enabled", "true"),
            ("events.whip.at_pitch", "0"),
            ("events.whip.hold_s", "0.2"),
        ]),
        "cut-to-camera" => v.extend([
            ("events.cut.enabled", "true"),
            ("events.cut.at_pitch", "0"),
            ("events.cut.frames", "15"),
        ]),
        "shimmer-shake-beyond" => v.extend([
            ("shake.amplitude_px", "4.5"),
            ("shimmer.displacement_px", "2.25"),
        ]),
        _ => {}
    }
    v
}

/// The frames a case renders.
fn case_frames(case: &str) -> u32 {
    match case {
        "whip-after-contact" => 120,
        "hard-shadow-edge" | "zoom-beyond-references" | "uncovered-framing" => 160,
        _ => 90,
    }
}

/// Applies a GATEOFF case to a built shot and light; returns its gate.
pub fn apply_case(
    case: &str,
    spec: &mut ShotSpec,
    light: &mut Timeline,
    park: &Park,
) -> Result<Gate, String> {
    let on = "a pitch framing held, inside the sweep".to_owned();
    let mut gate = Gate {
        case: case.into(),
        spans: Vec::new(),
        on_reason: on,
    };
    let end = 1.0e9;
    let hold0 = spec
        .opcam
        .as_deref()
        .and_then(|t| {
            t.segs
                .iter()
                .find(|s| s.phase == Phase::Delivery)
                .map(|s| (s.t0, s.t1))
        })
        .unwrap_or((0.1, 1.1));
    let mid = 0.5 * (hold0.0 + hold0.1);
    match case {
        "whip-after-contact" | "cut-to-camera" => {
            let track = spec.opcam.as_deref().ok_or("case needs the CF camera")?;
            for s in &track.segs {
                if matches!(s.phase, Phase::WhipOut | Phase::WhipHold | Phase::WhipBack) {
                    gate.spans.push((
                        s.t0,
                        s.t1 + 0.1,
                        "whip pan: the image moves beyond any registration".into(),
                    ));
                }
            }
            if let Some(c) = track.cut {
                gate.spans.push((
                    c.t0,
                    c.t1 + 0.05,
                    "cut to another camera: the frame shows no reference".into(),
                ));
            }
        }
        "extender-step" => {
            spec.extender = Some(Extender {
                t_s: mid,
                factor: 2.0,
            });
            gate.spans.push((
                mid,
                end,
                "extender in: the focal doubled, beyond every reference's validated range".into(),
            ));
        }
        "zoom-beyond-references" | "uncovered-framing" => {
            let refs = head::references(&clip::default_model()?);
            let track = spec
                .opcam
                .as_deref_mut()
                .ok_or("case needs the CF camera")?;
            let first = track
                .segs
                .iter()
                .find(|s| s.phase == Phase::Delivery)
                .map(|s| s.from);
            let base = first.unwrap_or(refs[2].framing);
            let target = if case == "zoom-beyond-references" {
                let narrow = refs
                    .iter()
                    .map(|r| r.framing.width_ft)
                    .fold(f64::INFINITY, f64::min);
                Framing {
                    width_ft: 0.6 * narrow,
                    ..base
                }
            } else {
                Framing {
                    h_ft: base.h_ft - 30.0,
                    ..base
                }
            };
            let mut t_move = end;
            for s in &mut track.segs {
                if s.batter == 1 {
                    if s.phase == Phase::Reframe {
                        t_move = t_move.min(s.t0);
                        s.from = base;
                    } else {
                        s.from = target;
                    }
                    s.to = target;
                }
            }
            let reason = if case == "zoom-beyond-references" {
                "zoomed beyond every reference's validated focal ratio"
            } else {
                "a framing no reference covers"
            };
            gate.spans.push((t_move, end, reason.into()));
        }
        "bump" => {
            spec.mount_bump = Some(MountBump {
                t_s: mid,
                amp_rad: 4e-3,
                decay_s: 0.15,
                hz: 6.0,
            });
            gate.spans.push((
                mid,
                mid + 1.0,
                "mount bump: the head jolts (decays below 0.1 px after about 1 s)".into(),
            ));
        }
        "chalk-wear-at-bat" => {
            let t1 = frame_time_s(case_frames(case));
            light.wear_ramp = Some((0.0, t1, 0.0, 0.95));
            gate.spans.push((
                0.5 * t1,
                end,
                "box chalk worn beyond half over the at-bat".into(),
            ));
        }
        "shimmer-shake-beyond" => {
            gate.spans.push((
                0.0,
                end,
                "shake and shimmer beyond the sweep's upper end".into(),
            ));
        }
        "hard-shadow-edge" => {
            // The pattern puts visit 2 at the chosen game time (see plans).
            let track = spec.opcam.as_deref().ok_or("case needs the CF camera")?;
            let t_move = track
                .segs
                .iter()
                .find(|s| s.phase == Phase::Reframe)
                .map_or(end, |s| s.t0);
            gate.spans.push((t_move, end, "a hard shadow edge across most of the reference's patches (lighting beyond the sweep's end)".into()));
        }
        "towers-on-dusk" => {
            let on_at = light.schedule.sunset_s().unwrap_or(0.0) + light.schedule.dusk_min * 60.0;
            light.segments = vec![(0.0, on_at - mid, false)];
            light.wear = vec![clip::GAME_WEAR];
            gate.spans.push((
                mid,
                end,
                "the towers came on: a step in level and colour against every reference".into(),
            ));
        }
        "moved-camera" => {
            spec.mount_move = Some(MountMove {
                t_s: mid,
                d_m: [0.0, 1.5, 0.0],
            });
            gate.spans.push((
                mid,
                end,
                "the head moved: parallax breaks the warp model".into(),
            ));
        }
        other => return Err(format!("synth suite SYN-BSB: no GATEOFF case '{other}'")),
    }
    let _ = park;
    Ok(gate)
}

/// One clip of the suite.
#[derive(Clone, Debug)]
pub struct SuiteClip {
    pub path: String,
    pub part: &'static str,
    pub sub_suite: &'static str,
    pub recipe: Recipe,
    pub keep: bool,
    pub eval: bool,
    pub axis: Option<String>,
    pub level: Option<u32>,
    pub plan: Option<Value>,
    /// For the follow check: the lighting axis or `game`.
    pub follow: Option<String>,
}

/// The preset each venue is rendered with.
pub fn venue_preset(id: &str) -> &'static str {
    match id {
        "v02" | "v05" | "v08" => "nfhs",
        "v03" | "v06" => "mlb",
        _ => "ncaa",
    }
}

fn seed_of(seed: u64, path: &str) -> u64 {
    hash::fnv1a64(format!("{seed}/{path}").as_bytes())
}

fn with(m: &OpcamModel, overrides: &[(&str, &str)]) -> Result<OpcamModel, String> {
    let mut m = m.clone();
    for (k, v) in overrides {
        m.apply_override(k, v)?;
    }
    Ok(m)
}

/// A realised plan of `m` with `protected` parameters (MB-06a's realise).
fn realised(
    path: &str,
    m: OpcamModel,
    protected: &[&str],
    seed: u64,
) -> Result<(OpcamModel, Value), String> {
    let p = ClipPlan::new(
        path.into(),
        "suite".into(),
        None,
        seed,
        m,
        protected.iter().map(|s| (*s).to_owned()).collect(),
    )?;
    Ok((
        p.model.clone(),
        json!({ "adjustments": p.adjustments, "intended_outside": p.intended_outside }),
    ))
}

/// Options of a suite run.
#[derive(Clone, Debug)]
pub struct Opts {
    pub out: PathBuf,
    pub parts: Vec<String>,
    pub plan_only: bool,
    pub keep_media: bool,
    pub seed: u64,
    pub threads: usize,
    pub opcam_raster: ImageSize,
    pub frozen: bool,
    pub venues: Option<Vec<String>>,
    pub axes: Option<Vec<String>>,
    pub levels: Vec<u32>,
    pub cases: Option<Vec<String>>,
}

const HALF: ImageSize = ImageSize {
    width: 960,
    height: 540,
};

/// The lighting axes of the OPCAM part.
pub const LIGHT_AXES: [&str; 4] = [
    "lighting.time_since_references_h",
    "lighting.dusk_min",
    "lighting.cloud_step_stops",
    "lighting.cloud_step_s",
];

/// The suite's clips.
pub fn plans(o: &Opts) -> Result<Vec<SuiteClip>, String> {
    let base = clip::default_model()?;
    let mut out = Vec::new();
    let want = |p: &str| o.parts.iter().any(|x| x == p);
    let full = ImageSize::HD_1080;
    if want("venues") {
        for v in venue::VENUES.iter() {
            if o.venues
                .as_ref()
                .is_some_and(|l| !l.iter().any(|x| x == v.id))
            {
                continue;
            }
            let dir = if v.id == "stand-in" {
                "stand-in".to_owned()
            } else {
                format!("SYN-BSB-VENUES/{}", v.id)
            };
            let sub = if v.id == "stand-in" {
                "stand-in"
            } else {
                "SYN-BSB-VENUES"
            };
            let preset = venue_preset(v.id).to_owned();
            let mk = |name: &str,
                      camera: CameraKind,
                      track: TrackKind,
                      light: LightChoice,
                      model: OpcamModel,
                      frames: Option<u32>|
             -> SuiteClip {
                let path = format!("{dir}/{name}");
                SuiteClip {
                    recipe: Recipe {
                        preset: preset.clone(),
                        venue: v.id.into(),
                        camera,
                        track,
                        light,
                        pattern: Pattern::Steady,
                        event: Event::None,
                        frozen: false,
                        fresh_chalk: false,
                        seed: seed_of(o.seed, &path),
                        frames,
                        raster: full,
                        model,
                        case: None,
                    },
                    path,
                    part: "venues",
                    sub_suite: sub,
                    keep: true,
                    eval: false,
                    axis: None,
                    level: None,
                    plan: None,
                    follow: None,
                }
            };
            let (game_model, game_plan) = realised(
                &format!("{dir}/cf-game"),
                with(
                    &base,
                    &[
                        ("timeline.batters", "L,R"),
                        ("timeline.pitches_per_batter", "1"),
                        ("corrections.delivery_s", "1.0"),
                    ],
                )?,
                &["corrections.delivery_s"],
                o.seed,
            )?;
            out.push(mk(
                "cf-pregame",
                CameraKind::Cf,
                TrackKind::Pregame,
                LightChoice::Pregame,
                base.clone(),
                None,
            ));
            let mut g = mk(
                "cf-game",
                CameraKind::Cf,
                TrackKind::Model,
                LightChoice::Game,
                game_model,
                None,
            );
            g.plan = Some(game_plan);
            out.push(g);
            out.push(mk(
                "high-home",
                CameraKind::HighHome,
                TrackKind::Model,
                LightChoice::Pregame,
                base.clone(),
                Some(45),
            ));
        }
    }
    if want("opcam") {
        let axis_ok = |a: &str| o.axes.as_ref().is_none_or(|l| l.iter().any(|x| x == a));
        let mk = |path: String,
                  model: OpcamModel,
                  pattern: Pattern,
                  event: Event,
                  axis: Option<String>,
                  level: Option<u32>,
                  plan: Value,
                  follow: Option<String>| SuiteClip {
            recipe: Recipe {
                preset: "ncaa".into(),
                venue: "stand-in".into(),
                camera: CameraKind::Cf,
                track: TrackKind::Model,
                light: LightChoice::Game,
                pattern,
                event,
                frozen: o.frozen && follow.is_some(),
                fresh_chalk: follow.is_some(),
                seed: seed_of(o.seed, &path),
                frames: None,
                raster: o.opcam_raster,
                model,
                case: None,
            },
            path,
            part: "opcam",
            sub_suite: "SYN-BSB-OPCAM",
            keep: o.keep_media,
            eval: true,
            axis,
            level,
            plan: Some(plan),
            follow,
        };
        let motion_axes: Vec<String> = base
            .params
            .iter()
            .filter(|p| p.rendered())
            .map(|p| p.key())
            .filter(|k| axis_ok(k))
            .collect();
        if !motion_axes.is_empty() {
            for p in sweep_plans(&base, &motion_axes, &o.levels, o.seed)? {
                out.push(mk(
                    format!("SYN-BSB-OPCAM/{}", p.path),
                    p.model.clone(),
                    Pattern::Steady,
                    Event::None,
                    Some(p.axis.clone()),
                    p.level,
                    json!({ "adjustments": p.adjustments, "protected": p.protected, "intended_outside": p.intended_outside, "seed_rule": "the clip's seed is the FNV-1a 64 of <seed>/<path>" }),
                    None,
                ));
            }
        }
        for axis in LIGHT_AXES {
            if !axis_ok(axis) {
                continue;
            }
            let (batters, pattern, event) = match axis {
                "lighting.dusk_min" => ("L,R,L,R,L,R", None, Event::Dusk),
                "lighting.time_since_references_h" => ("L,R,L,R", None, Event::None),
                _ => ("L,R,L,R", None, Event::Cloud),
            };
            let _: Option<Pattern> = pattern;
            for &k in &o.levels {
                let path = format!("SYN-BSB-OPCAM/{axis}/L{k}");
                let mut m = with(
                    &base,
                    &[
                        ("timeline.batters", batters),
                        ("timeline.pitches_per_batter", "1"),
                    ],
                )?;
                let lvl = m.param(axis).map_or(0.0, |p| p.level(k));
                m.set_value(axis, lvl)?;
                let (m, plan) = realised(&path, m, &[axis], o.seed)?;
                let t = m.value("lighting.time_since_references_h");
                let pattern = if axis == "lighting.dusk_min" {
                    Pattern::Visits {
                        pregame: 2,
                        game_h: vec![t + 0.25, t + 0.25, t + 0.75, t + 0.75],
                    }
                } else {
                    Pattern::Visits {
                        pregame: 2,
                        game_h: vec![t],
                    }
                };
                out.push(mk(
                    path,
                    m,
                    pattern,
                    event,
                    Some(axis.into()),
                    Some(k),
                    plan,
                    Some(axis.into()),
                ));
            }
        }
        if axis_ok("joint-worst") {
            let mut m = base.clone();
            for p in &mut m.params {
                p.value = p.worst();
            }
            let (m, plan) = realised("SYN-BSB-OPCAM/joint-worst", m, &[], o.seed)?;
            let t = m.value("lighting.time_since_references_h");
            out.push(mk(
                "SYN-BSB-OPCAM/joint-worst".into(),
                m,
                Pattern::Visits {
                    pregame: 0,
                    game_h: vec![t],
                },
                Event::Cloud,
                Some("joint-worst".into()),
                None,
                plan,
                None,
            ));
        }
        if axis_ok("game") {
            let mut batters = Vec::new();
            let mut game_h = Vec::new();
            for k in 0..8 {
                batters.extend(["L", "R"]);
                if k > 0 {
                    game_h.extend([0.5 * f64::from(k), 0.5 * f64::from(k)]);
                }
            }
            let b = batters.join(",");
            let (m, plan) = realised(
                "SYN-BSB-OPCAM/game",
                with(
                    &base,
                    &[
                        ("timeline.batters", b.as_str()),
                        ("timeline.pitches_per_batter", "1"),
                    ],
                )?,
                &[],
                o.seed,
            )?;
            out.push(mk(
                "SYN-BSB-OPCAM/game".into(),
                m,
                Pattern::Visits { pregame: 2, game_h },
                Event::None,
                Some("game".into()),
                None,
                plan,
                Some("game".into()),
            ));
        }
    }
    if want("gateoff") {
        for (case, _) in CASES {
            if o.cases
                .as_ref()
                .is_some_and(|l| !l.iter().any(|x| x == case))
            {
                continue;
            }
            let path = format!("SYN-BSB-GATEOFF/{case}");
            let ov = case_overrides(case);
            let protected: Vec<&str> = ov
                .iter()
                .map(|(k, _)| *k)
                .filter(|k| base.param(k).is_some())
                .collect();
            let (m, plan) = realised(&path, with(&base, &ov)?, &protected, o.seed)?;
            let (light, pattern) = match case {
                "towers-on-dusk" => (LightChoice::Dusk, Pattern::Steady),
                "hard-shadow-edge" => (
                    LightChoice::Game,
                    Pattern::Visits {
                        pregame: 1,
                        game_h: vec![hard_shadow_game_h(&m, o.seed)?],
                    },
                ),
                "chalk-wear-at-bat" => (LightChoice::Pregame, Pattern::Steady),
                _ => (LightChoice::Game, Pattern::Steady),
            };
            out.push(SuiteClip {
                recipe: Recipe {
                    preset: "ncaa".into(),
                    venue: "stand-in".into(),
                    camera: CameraKind::Cf,
                    track: TrackKind::Model,
                    light,
                    pattern,
                    event: Event::None,
                    frozen: false,
                    fresh_chalk: false,
                    seed: seed_of(o.seed, &path),
                    frames: Some(case_frames(case)),
                    raster: full,
                    model: m,
                    case: Some(case.into()),
                },
                path,
                part: "gateoff",
                sub_suite: "SYN-BSB-GATEOFF",
                keep: true,
                eval: false,
                axis: None,
                level: None,
                plan: Some(plan),
                follow: None,
            });
        }
    }
    Ok(out)
}

/// The hard-shadow case's game time: of 3.75 to 7 h in quarter hours (the
/// sun up), the one whose generated drift on the L-narrow reference is
/// largest, h.
pub fn hard_shadow_game_h(m: &OpcamModel, seed: u64) -> Result<f64, String> {
    let r = Recipe {
        preset: "ncaa".into(),
        venue: "stand-in".into(),
        camera: CameraKind::Cf,
        track: TrackKind::Model,
        light: LightChoice::Game,
        pattern: Pattern::Steady,
        event: Event::None,
        frozen: false,
        fresh_chalk: false,
        seed,
        frames: Some(1),
        raster: HALF,
        model: m.clone(),
        case: None,
    };
    let b = clip::build(&r)?;
    let cam = b.ref_cams.get(2).cloned().ok_or("no L-narrow reference")?;
    let mut best = (3.75, -1.0);
    for q in 15..=28 {
        let g = 0.25 * f64::from(q);
        let st = super::light::state_at(&b.light.schedule, g * 3600.0, 1.0);
        if st.sun_level < 0.5 {
            continue;
        }
        let (share, _) = clip::shadow_changed_share(&b, &cam, &st);
        if share > best.1 + 1e-12 {
            best = (g, share);
        }
    }
    Ok(best.0)
}

/// Frames of a clip without building its shot (for the plan).
fn clip_frames(c: &SuiteClip) -> Result<u32, String> {
    Ok(clip::build(&c.recipe)?.spec.frames)
}

fn v210_frame_bytes(r: ImageSize) -> u64 {
    (crate::synth::colour::v210_row_bytes(r.width) * r.height as usize) as u64
}

/// Free bytes on the file system holding `dir` (`df -k`), when it can be
/// read.
pub fn free_bytes(dir: &Path) -> Option<u64> {
    let probe = if dir.exists() {
        dir.to_path_buf()
    } else {
        dir.parent()
            .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
    };
    let out = std::process::Command::new("df")
        .arg("-k")
        .arg(&probe)
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let avail: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail * 1024)
}

pub fn parse(args: &[String]) -> Result<Opts, String> {
    let mut o = Opts {
        out: PathBuf::new(),
        parts: PARTS.iter().map(|s| (*s).to_owned()).collect(),
        plan_only: false,
        keep_media: false,
        seed: 1,
        threads: 0,
        opcam_raster: HALF,
        frozen: false,
        venues: None,
        axes: None,
        levels: (0..LEVELS).collect(),
        cases: None,
    };
    let mut out = None;
    let mut it = args.iter();
    let list = |v: &str| {
        v.split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
    };
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("synth suite SYN-BSB: {flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--out" => out = Some(PathBuf::from(value()?)),
            "--part" => {
                let p = list(value()?);
                for x in &p {
                    if MB03B_PARTS.contains(&x.as_str()) {
                        return Err(format!(
                            "synth suite SYN-BSB: --part {x} is card MB-03b's (players, net and dirt); this card renders venues, opcam and gateoff"
                        ));
                    }
                    if !PARTS.contains(&x.as_str()) {
                        return Err(format!(
                            "synth suite SYN-BSB: --part '{x}' is not one of venues, opcam, gateoff (occl, net, dirt: MB-03b)"
                        ));
                    }
                }
                o.parts = p;
            }
            "--plan-only" => o.plan_only = true,
            "--keep-media" => o.keep_media = true,
            "--frozen-light" => o.frozen = true,
            "--seed" => {
                o.seed = value()?
                    .parse()
                    .map_err(|_| "synth suite SYN-BSB: --seed needs a whole number")?
            }
            "--threads" => {
                o.threads = value()?
                    .parse()
                    .map_err(|_| "synth suite SYN-BSB: --threads needs a whole number")?
            }
            "--opcam-raster" => {
                o.opcam_raster = match value()?.as_str() {
                    "half" => HALF,
                    "full" => ImageSize::HD_1080,
                    v => {
                        return Err(format!(
                            "synth suite SYN-BSB: --opcam-raster '{v}' is not half|full"
                        ));
                    }
                }
            }
            "--venue" => {
                let l = list(value()?);
                for v in &l {
                    venue::by_id(v)?;
                }
                o.venues = Some(l);
            }
            "--axis" => o.axes = Some(list(value()?)),
            "--case" => {
                let l = list(value()?);
                for c in &l {
                    if !CASES.iter().any(|(k, _)| k == c) {
                        return Err(format!(
                            "synth suite SYN-BSB: --case '{c}' is not one of {}",
                            CASES.iter().map(|c| c.0).collect::<Vec<_>>().join(", ")
                        ));
                    }
                }
                o.cases = Some(l);
            }
            "--levels" => {
                o.levels = list(value()?)
                    .iter()
                    .map(|s| {
                        s.parse::<u32>()
                            .ok()
                            .filter(|k| *k < LEVELS)
                            .ok_or("synth suite SYN-BSB: --levels are 0..4")
                    })
                    .collect::<Result<_, _>>()?;
            }
            other => {
                return Err(format!(
                    "synth suite SYN-BSB: unexpected argument '{other}'\n{USAGE}"
                ));
            }
        }
    }
    o.out = out.ok_or_else(|| format!("synth suite SYN-BSB: --out <dir> is required\n{USAGE}"))?;
    Ok(o)
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let text = serde_json::to_string_pretty(v).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

fn subset_json(o: &Opts) -> Value {
    json!({
        "parts": o.parts,
        "venues": o.venues,
        "axes": o.axes,
        "levels": o.levels,
        "cases": o.cases,
        "subset": o.venues.is_some() || o.axes.is_some() || o.cases.is_some() || o.levels.len() != LEVELS as usize || o.parts.len() != PARTS.len(),
        "frozen_light": o.frozen,
    })
}

/// The plan: every clip with its frames and bytes, and the estimate.
fn plan_json(o: &Opts, clips: &[SuiteClip], frames: &[u32]) -> (Value, u64, u64) {
    let mut kept = 0u64;
    let mut transient = 0u64;
    let rows: Vec<Value> = clips
        .iter()
        .zip(frames)
        .map(|(c, &f)| {
            let media = u64::from(f) * v210_frame_bytes(c.recipe.raster);
            let truth = u64::from(f) * TRUTH_BYTES_PER_FRAME;
            if c.keep {
                kept += media + truth;
            } else {
                transient = transient.max(media);
                kept += truth;
            }
            json!({
                "path": c.path,
                "part": c.part,
                "sub_suite": c.sub_suite,
                "venue": c.recipe.venue,
                "preset": format!("bsb-{}", c.recipe.preset),
                "camera": c.recipe.camera.as_str(),
                "light": c.recipe.light.as_str(),
                "axis": c.axis,
                "level": c.level,
                "case": c.recipe.case,
                "seed": c.recipe.seed,
                "frames": f,
                "raster": [c.recipe.raster.width, c.recipe.raster.height],
                "media_bytes": media,
                "media": if c.keep { "kept" } else { "pruned after eval" },
            })
        })
        .collect();
    let v = json!({
        "format": PLAN_FORMAT,
        "format_version": MANIFEST_VERSION,
        "label": LABEL,
        "suite": SUITE,
        "seed": o.seed,
        "selection": subset_json(o),
        "clips": rows,
        "counts": {
            "clips": clips.len(),
            "venues": clips.iter().filter(|c| c.part == "venues").count(),
            "opcam": clips.iter().filter(|c| c.part == "opcam").count(),
            "gateoff": clips.iter().filter(|c| c.part == "gateoff").count(),
            "frames": frames.iter().map(|&f| u64::from(f)).sum::<u64>(),
        },
        "estimate": {
            "kept_bytes": kept,
            "kept_budget_bytes": KEPT_BUDGET_BYTES,
            "opcam_transient_bytes": transient,
            "definition": "kept = sum over kept clips of frames x v210 frame bytes (5 529 600 at 1080p) + frames x 12 000 truth bytes; pruned OPCAM clips add their truth and reports; the transient peak is the largest pruned clip's media",
            "free_floor_bytes": FREE_FLOOR_BYTES,
        },
    });
    (v, kept, transient)
}

/// `synth suite SYN-BSB`.
pub fn main(args: &[String]) -> Result<bool, String> {
    let o = parse(args)?;
    let clips = plans(&o)?;
    let frames: Vec<u32> = clips.iter().map(clip_frames).collect::<Result<_, _>>()?;
    let (plan, kept, transient) = plan_json(&o, &clips, &frames);
    eprintln!(
        "synth suite SYN-BSB: {} clips ({} venues, {} opcam, {} gateoff), {} frames; kept media and truth estimate {} bytes ({:.2} GB, budget {} GB at 1080p), OPCAM transient peak {} bytes",
        clips.len(),
        plan["counts"]["venues"],
        plan["counts"]["opcam"],
        plan["counts"]["gateoff"],
        plan["counts"]["frames"],
        kept,
        kept as f64 / 1e9,
        KEPT_BUDGET_BYTES / 1_000_000_000,
        transient
    );
    if kept > KEPT_BUDGET_BYTES {
        return Err(format!(
            "synth suite SYN-BSB: the kept estimate {kept} bytes exceeds the {KEPT_BUDGET_BYTES} byte budget"
        ));
    }
    if o.plan_only {
        write_json(&o.out.join("PLAN.json"), &plan)?;
        eprintln!("synth suite SYN-BSB: plan only, PLAN.json written; nothing rendered");
        return Ok(true);
    }
    crate::synth::fileio::require_tools()?;
    if let Some(free) = free_bytes(&o.out) {
        let need = kept + transient;
        if free < need || free - need < FREE_FLOOR_BYTES {
            return Err(format!(
                "synth suite SYN-BSB: refusing to start: {free} bytes free, the estimate is {need} bytes, which would leave under the {FREE_FLOOR_BYTES} byte floor"
            ));
        }
    }
    prepare_root(&o.out)?;
    // The plan first, so an interrupted run's directory is still the
    // suite's (a rerun replaces it).
    write_json(&o.out.join("PLAN.json"), &plan)?;
    let mut rows = Vec::new();
    let mut all_pass = true;
    let mut follow_points: Vec<FollowPoint> = Vec::new();
    let mut log = std::io::stderr();
    let mut sheets: std::collections::BTreeMap<String, Vec<Option<crate::synth::sheet::Tile>>> =
        Default::default();
    for c in &clips {
        let dir = o.out.join(&c.path);
        let b = clip::build(&c.recipe)?;
        let want_tiles = c.part == "venues";
        let extra = json!({ "suite": SUITE, "sub_suite": c.sub_suite, "path": c.path, "axis": c.axis, "level": c.level, "plan": c.plan });
        let (r, tiles) =
            clip::render_clip(&b, &dir, o.threads, true, &extra, want_tiles, &mut log)?;
        all_pass &= r.passes();
        if want_tiles {
            let vdir = c
                .path
                .rsplit_once('/')
                .map_or(String::new(), |x| x.0.to_owned());
            if c.recipe.camera == CameraKind::HighHome {
                sheets.insert(format!("{vdir}/contact-hh.ppm"), tiles);
            } else {
                let e = sheets
                    .entry(format!("{vdir}/contact-cf.ppm"))
                    .or_insert_with(|| vec![None; crate::synth::sheet::TILES]);
                let off = if c.recipe.track == TrackKind::Pregame {
                    0
                } else {
                    3
                };
                for (k, t) in tiles
                    .into_iter()
                    .filter(Option::is_some)
                    .take(3)
                    .enumerate()
                {
                    e[off + k] = t;
                }
            }
            if c.path.ends_with("cf-pregame") {
                write_json(
                    &dir.parent()
                        .map_or_else(PathBuf::new, Path::to_path_buf)
                        .join("venue.json"),
                    &venue_json(&b),
                )?;
            }
        }
        let files = clip_sums(&dir)?;
        let mut eval = Value::Null;
        let mut media = "kept".to_owned();
        if c.eval {
            eval = run_eval(&dir, o.threads)?;
            match c.follow.as_deref() {
                Some("game") => follow_points.extend(game_bins(&dir, &r)?),
                Some(f) => follow_points.push(follow_point(f, c.level, &dir, &r)?),
                None => {}
            }
            if !c.keep {
                std::fs::remove_file(dir.join("clip.mov"))
                    .map_err(|e| format!("{}: {e}", dir.display()))?;
                media = PRUNED.replace("<id>", &c.path);
            }
        }
        rows.push(json!({
            "id": c.path,
            "path": c.path,
            "part": c.part,
            "sub_suite": c.sub_suite,
            "label": LABEL,
            "recipe": c.recipe.to_json(),
            "venue": c.recipe.venue,
            "preset": format!("bsb-{}", c.recipe.preset),
            "camera": c.recipe.camera.as_str(),
            "light": c.recipe.light.as_str(),
            "axis": c.axis,
            "level": c.level,
            "case": c.recipe.case,
            "seed": c.recipe.seed,
            "frames": r.frames,
            "expected_gate": b.gate.as_ref().map(Gate::to_json),
            "truth_files": ["clip.json", "truth.jsonl", "summary.json"],
            "pass": r.passes(),
            "reprojection": r.reprojection.to_json(),
            "fileio": if r.probe_problems.is_empty() && r.decode_problems.is_empty() { "PASS" } else { "FAIL" },
            "net_rendered": false,
            "net_rendered_by": "MB-03b",
            "framing_scale": framing_scale(&b),
            "files": files,
            "media": media,
            "eval_camera_motion": eval,
            "plan": c.plan,
        }));
    }
    for (p, tiles) in &sheets {
        let path = o.out.join(p);
        crate::synth::sheet::write_ppm(&path, tiles)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        write_json(
            &path.with_extension("json"),
            &json!({ "label": LABEL, "sheet": p, "note": "synthetic contact sheet: pre-game tiles then game tiles (CF), or the high-home clip; no overlay" }),
        )?;
    }
    let follow = follow_check(&follow_points, o.frozen);
    let zone = super::zone_limit_in(
        &Park::build(&clip::sport_path()?, "ncaa", venue::by_id("stand-in")?)?.sport,
    );
    let manifest = json!({
        "format": MANIFEST_FORMAT,
        "format_version": MANIFEST_VERSION,
        "label": LABEL,
        "suite": SUITE,
        "seed": o.seed,
        "selection": subset_json(&o),
        "zone_limits": { "gating_in": zone, "reported_in": [1.5, 3.0] },
        "venues": venue::VENUES.iter().map(|v| json!({ "id": v.id, "preset": format!("bsb-{}", venue_preset(v.id)), "recipe": v.to_json(), "net_rendered": false, "net_rendered_by": "MB-03b" })).collect::<Vec<_>>(),
        "host_scope": host_scope(),
        "checksum": {
            "algorithm": "fnv1a64 over each file's bytes (clip.mov, clip.json, truth.jsonl)",
            "scope": "reproducible on the host scope above only (D-022 e); summary.json (timings) is not checksummed",
        },
        "plan_estimate": plan["estimate"],
        "follow_check": follow,
        "clips": rows,
        "matte": "none (no occluders until MB-03b)",
    });
    write_json(&o.out.join("MANIFEST.json"), &manifest)?;
    eprintln!(
        "synth suite SYN-BSB: {} clips, MANIFEST.json written; follow check {}; {}",
        clips.len(),
        follow["verdict"],
        if all_pass { "PASS" } else { "FAIL" }
    );
    let follow_ok = follow["verdict"] != "FAIL";
    Ok(all_pass && follow_ok)
}

fn prepare_root(out: &Path) -> Result<(), String> {
    if out.exists() {
        let mut entries = std::fs::read_dir(out).map_err(|e| format!("{}: {e}", out.display()))?;
        if entries.next().is_some() {
            let ours = |name: &str, f: &str| {
                std::fs::read_to_string(out.join(name))
                    .ok()
                    .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                    .is_some_and(|v| v["format"] == f)
            };
            if !(ours("MANIFEST.json", MANIFEST_FORMAT) || ours("PLAN.json", PLAN_FORMAT)) {
                return Err(format!(
                    "{}: exists, is not empty and holds no {MANIFEST_FORMAT} manifest; refusing to overwrite",
                    out.display()
                ));
            }
            std::fs::remove_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
        }
    }
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))
}

/// Per frame width and px per inch at the plate, over the clip (frame 0
/// and the references), for MB-04's availability per framing width.
fn framing_scale(b: &Built) -> Value {
    let p = head::plate_point(&b.park);
    let f0 = b
        .spec
        .camera_at(0.0)
        .and_then(|c| super::measure::plate_scale(&c, p));
    json!({
        "frame0": f0.map(|(w, ppi)| json!({ "frame_width_at_plate_ft": w, "px_per_inch_at_plate": ppi })),
        "references": b.refs.iter().map(|r| json!({ "id": r.id, "frame_width_at_plate_ft": r.framing.width_ft, "px_per_inch_at_plate": 1920.0 / (r.framing.width_ft * 12.0) })).collect::<Vec<_>>(),
        "per_frame": "truth.jsonl framing.frame_width_at_plate_ft and px_per_inch_at_plate",
    })
}

/// A venue's `venue.json`.
pub fn venue_json(b: &Built) -> Value {
    let refs: Vec<Value> = match b.spec.opcam.as_deref() {
        Some(t) => b
            .refs
            .iter()
            .zip(&b.ref_cams)
            .map(|(r, c)| head::reference_json(r, c, &t.geometry))
            .collect(),
        None => Vec::new(),
    };
    json!({
        "format": "notele-synth-bsb-venue",
        "format_version": 1,
        "label": LABEL,
        "venue": b.park.venue.to_json(),
        "preset": format!("bsb-{}", b.recipe.preset),
        "geometry": b.park.geometry_json(),
        "cf_head_m": head::cf_head(&b.park),
        "cf_head_note": "the CF head (rotation centre, nodal offset 0) in the field frame; it looks at the plate point",
        "plate_point_m": head::plate_point(&b.park),
        "high_home": { "head_m": head::high_home_head(&b.park).0, "aim_m": head::high_home_head(&b.park).1, "frame_width_at_aim_ft": head::HIGH_HOME_WIDTH_FT },
        "references": refs,
        "references_rule": "the pre-game pitch framings: the right- and left-handed batter framings (the model's mid pan and tilt offsets) at the two widths the model's nominal framings use, w sqrt(step) and w / sqrt(step); never updated during a game (SPEC §18)",
        "light": b.light.schedule.to_json(),
        "zone_limits": { "gating_in": super::zone_limit_in(&b.park.sport), "reported_in": [1.5, 3.0] },
    })
}

/// `eval camera-motion` on a clip, in process; the report stays beside the
/// truth. Returns a summary.
fn run_eval(dir: &Path, threads: usize) -> Result<Value, String> {
    use crate::eval::camera_motion::{run_clip, truth::ClipTruth, write_reports};
    let model = OpcamModel::default_model()?;
    let threads = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        threads
    };
    let t = ClipTruth::load(dir)?;
    let mut sink = std::io::sink();
    let r = run_clip(
        &dir.join("clip.mov"),
        Some(&t),
        LABEL,
        &model,
        None,
        threads,
        &mut sink,
    )?;
    write_reports(dir, &r)?;
    let j = &r.json;
    Ok(json!({
        "report": "camera-motion.json",
        "recovery_ok": r.recovery_ok(),
        "inside_every_range": j["range_check"]["inside_every_range"],
        "lighting_mean_share": j["lighting_drift"]["mean_share"],
        "lighting_time_source": j["lighting_drift"]["time_source"],
    }))
}

/// One point of the follow check: a lighting-axis clip or a game time bin.
#[derive(Clone, Debug, PartialEq)]
pub struct FollowPoint {
    pub axis: String,
    pub level: Option<u32>,
    /// Game time bin (h) for `game`.
    pub bin_h: Option<f64>,
    pub eval_share: Option<f64>,
    pub generated: f64,
    pub frames: usize,
}

/// The follow check's thresholds (declared in DECISIONS before measuring).
pub const FOLLOW_FLOOR: f64 = 0.15;
pub const FOLLOW_TOLERANCE: f64 = 0.03;
pub const FOLLOW_SPEARMAN: f64 = 0.6;

/// The points of one clip: per frame of the eval's lighting series that is
/// a game-segment frame of the truth, both shares; `game` per game time.
fn follow_point(
    axis: &str,
    level: Option<u32>,
    dir: &Path,
    r: &clip::ClipResult,
) -> Result<FollowPoint, String> {
    let rep: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("camera-motion.json"))
            .map_err(|e| format!("{}: {e}", dir.display()))?,
    )
    .map_err(|e| format!("camera-motion.json: {e}"))?;
    let frames: Vec<(usize, f64, f64)> = rep["lighting_drift"]["frames"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|f| {
                    Some((
                        f["frame"].as_u64()? as usize,
                        f["share_below_0_5"].as_f64()?,
                        f["time_since_references_s"].as_f64().unwrap_or(0.0),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    let game: Vec<(f64, f64, f64)> = frames
        .iter()
        .filter_map(|&(n, e, g)| r.drift.get(n).filter(|d| d.0).map(|d| (e, d.2, g)))
        .collect();
    let mean = |v: &[f64]| (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64);
    Ok(FollowPoint {
        axis: axis.into(),
        level,
        bin_h: None,
        eval_share: mean(&game.iter().map(|x| x.0).collect::<Vec<_>>()),
        generated: mean(&game.iter().map(|x| x.1).collect::<Vec<_>>()).unwrap_or(0.0),
        frames: game.len(),
    })
}

/// Spearman's rank correlation (average ranks for ties).
pub fn spearman(x: &[f64], y: &[f64]) -> Option<f64> {
    let n = x.len();
    if n < 3 || y.len() != n {
        return None;
    }
    let ranks = |v: &[f64]| {
        let mut idx: Vec<usize> = (0..n).collect();
        idx.sort_by(|&a, &b| v[a].total_cmp(&v[b]));
        let mut r = vec![0.0; n];
        let mut i = 0;
        while i < n {
            let mut j = i;
            while j + 1 < n && (v[idx[j + 1]] - v[idx[i]]).abs() <= 1e-12 {
                j += 1;
            }
            let avg = 0.5 * (i + j) as f64;
            for k in i..=j {
                r[idx[k]] = avg;
            }
            i = j + 1;
        }
        r
    };
    let (rx, ry) = (ranks(x), ranks(y));
    let m = (n as f64 - 1.0) / 2.0;
    let (mut sxy, mut sxx, mut syy) = (0.0, 0.0, 0.0);
    for i in 0..n {
        let (a, b) = (rx[i] - m, ry[i] - m);
        sxy += a * b;
        sxx += a * a;
        syy += b * b;
    }
    (sxx > 0.0 && syy > 0.0).then(|| sxy / (sxx * syy).sqrt())
}

/// The judged follow check over the lighting axes and `game` (Accept 3).
pub fn follow_check(points: &[FollowPoint], frozen: bool) -> Value {
    if points.is_empty() {
        return json!({ "verdict": "NOT RUN", "reason": "no lighting-axis clip in this run" });
    }
    let thresholds = json!({ "floor": FOLLOW_FLOOR, "tolerance": FOLLOW_TOLERANCE, "spearman_min": FOLLOW_SPEARMAN, "declared": "docs/DECISIONS.md (MB-03a), before measuring" });
    let pts: Vec<Value> = points.iter().map(|p| json!({ "axis": p.axis, "level": p.level, "bin_h": p.bin_h, "eval_share": p.eval_share, "generated_share": p.generated, "frames": p.frames })).collect();
    let max_gen = points.iter().map(|p| p.generated).fold(0.0, f64::max);
    let missing: Vec<String> = points
        .iter()
        .filter(|p| p.eval_share.is_none())
        .map(|p| format!("{} L{:?}", p.axis, p.level))
        .collect();
    if max_gen <= 0.0 {
        let quiet = points
            .iter()
            .filter_map(|p| p.eval_share)
            .all(|e| e <= FOLLOW_FLOOR);
        return json!({
            "verdict": "no drift",
            "reason": "the generated drift is zero on every point (the light is frozen at the references' state or nothing changed); the check judges nothing",
            "eval_within_floor": quiet,
            "frozen_light": frozen,
            "thresholds": thresholds,
            "points": pts,
        });
    }
    if points.iter().filter(|p| p.eval_share.is_some()).count() < 3 {
        return json!({
            "verdict": "NOT JUDGED",
            "reason": "fewer than 3 points with an eval share (a subset run): no rank correlation; the full suite has 20 lighting-axis clips and game/'s time bins",
            "frozen_light": frozen,
            "thresholds": thresholds,
            "points": pts,
        });
    }
    let mut problems = Vec::new();
    if !missing.is_empty() {
        problems.push(format!("no eval share on {}", missing.join(", ")));
    }
    if let Some(p0) = points
        .iter()
        .find(|p| p.axis == "lighting.time_since_references_h" && p.level == Some(0))
        && let Some(e) = p0.eval_share
        && e > FOLLOW_FLOOR
    {
        problems.push(format!(
            "time axis level 0: eval share {e:.4} above the floor {FOLLOW_FLOOR}"
        ));
    }
    let mut axes: Vec<&str> = points.iter().map(|p| p.axis.as_str()).collect();
    axes.dedup();
    for a in axes {
        let mut series: Vec<&FollowPoint> = points.iter().filter(|p| p.axis == a).collect();
        series.sort_by(|x, y| {
            x.level
                .cmp(&y.level)
                .then(x.bin_h.unwrap_or(0.0).total_cmp(&y.bin_h.unwrap_or(0.0)))
        });
        for w in series.windows(2) {
            let (p, q) = (w[0], w[1]);
            if let (Some(ep), Some(eq)) = (p.eval_share, q.eval_share)
                && q.generated >= p.generated - 1e-12
                && eq < ep - FOLLOW_TOLERANCE
            {
                problems.push(format!("{a}: eval share falls {ep:.4} -> {eq:.4} where the generated drift does not fall ({:.4} -> {:.4})", p.generated, q.generated));
            }
        }
    }
    let both: Vec<(f64, f64)> = points
        .iter()
        .filter_map(|p| p.eval_share.map(|e| (e, p.generated)))
        .collect();
    let rho = spearman(
        &both.iter().map(|b| b.0).collect::<Vec<_>>(),
        &both.iter().map(|b| b.1).collect::<Vec<_>>(),
    );
    match rho {
        Some(r) if r >= FOLLOW_SPEARMAN => {}
        Some(r) => problems.push(format!("Spearman {r:.3} below {FOLLOW_SPEARMAN}")),
        None => problems.push("too few points for a rank correlation".into()),
    }
    json!({
        "verdict": if problems.is_empty() { "PASS" } else { "FAIL" },
        "spearman": rho,
        "problems": problems,
        "frozen_light": frozen,
        "thresholds": thresholds,
        "points": pts,
        "definition": "per lighting-axis clip (and per game time bin of game/): eval camera-motion's lighting drift share (patches below NCC 0.5 against the clip's first hold per framing) and the generated share (light.shadow_changed_share), each the mean over the same game-segment hold frames",
    })
}

/// Splits the `game` clip into game time bins (visit pairs).
pub fn game_bins(dir: &Path, r: &clip::ClipResult) -> Result<Vec<FollowPoint>, String> {
    let rep: Value = serde_json::from_str(
        &std::fs::read_to_string(dir.join("camera-motion.json"))
            .map_err(|e| format!("{}: {e}", dir.display()))?,
    )
    .map_err(|e| format!("camera-motion.json: {e}"))?;
    let mut bins: std::collections::BTreeMap<i64, (Vec<f64>, Vec<f64>)> = Default::default();
    for f in rep["lighting_drift"]["frames"]
        .as_array()
        .cloned()
        .unwrap_or_default()
    {
        let (Some(n), Some(e), Some(g)) = (
            f["frame"].as_u64(),
            f["share_below_0_5"].as_f64(),
            f["time_since_references_s"].as_f64(),
        ) else {
            continue;
        };
        let Some(d) = r.drift.get(n as usize).filter(|d| d.0) else {
            continue;
        };
        let key = (g / 1800.0).round() as i64;
        let b = bins.entry(key).or_default();
        b.0.push(e);
        b.1.push(d.2);
    }
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len().max(1) as f64;
    Ok(bins
        .into_iter()
        .map(|(k, (e, g))| FollowPoint {
            axis: "game".into(),
            level: None,
            bin_h: Some(0.5 * k as f64),
            eval_share: Some(mean(&e)),
            generated: mean(&g),
            frames: e.len(),
        })
        .collect())
}

/// `synth verify <MANIFEST> --regenerate --clip <id>`: re-renders one clip
/// of a SYN-BSB manifest into a scratch directory beside it and compares
/// its files with the recorded checksums.
pub fn main_regenerate(manifest: &Path, id: &str, threads: usize) -> Result<bool, String> {
    let file = if manifest.is_dir() {
        manifest.join("MANIFEST.json")
    } else {
        manifest.to_path_buf()
    };
    let root = file.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    let m: Value = serde_json::from_str(
        &std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?,
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    if m["format"] != MANIFEST_FORMAT {
        return Err(format!(
            "{}: not a {MANIFEST_FORMAT} manifest",
            file.display()
        ));
    }
    if m["host_scope"] != host_scope() {
        eprintln!(
            "synth verify: warning: the host scope differs from the manifest's; checksums are only reproducible on the same scope (D-022 e)"
        );
    }
    let clips = m["clips"].as_array().ok_or("manifest: no clips")?;
    let c = clips
        .iter()
        .find(|c| c["id"] == id)
        .ok_or_else(|| format!("synth verify: no clip '{id}' in the manifest"))?;
    let recipe = Recipe::from_json(&c["recipe"])?;
    let b = clip::build(&recipe)?;
    let dir = root.join(id);
    let extra: Value = serde_json::from_str::<Value>(
        &std::fs::read_to_string(dir.join("clip.json"))
            .map_err(|e| format!("{}: {e}", dir.display()))?,
    )
    .map_err(|e| format!("clip.json: {e}"))?["ballpark"]["extra"]
        .clone();
    let scratch = root.join(".regenerate").join(id);
    let (r, _) = clip::render_clip(
        &b,
        &scratch,
        threads,
        true,
        &extra,
        false,
        &mut std::io::stderr(),
    )?;
    let got = clip_sums(&scratch)?;
    let same = got == c["files"];
    if same {
        // The media comes back: move it in place, drop the scratch copy.
        let mov = scratch.join("clip.mov");
        std::fs::rename(&mov, dir.join("clip.mov"))
            .map_err(|e| format!("{}: {e}", mov.display()))?;
    }
    let _ = std::fs::remove_dir_all(root.join(".regenerate"));
    eprintln!(
        "synth verify --regenerate {id}: {} frames re-rendered, T-FILEIO {}, files {} the manifest's checksums; {}",
        r.frames,
        if r.probe_problems.is_empty() && r.decode_problems.is_empty() {
            "PASS"
        } else {
            "FAIL"
        },
        if same { "match" } else { "DIFFER from" },
        if same && r.passes() { "PASS" } else { "FAIL" }
    );
    Ok(same && r.passes())
}

/// Whether a path is a SYN-BSB manifest.
pub fn is_manifest(path: &Path) -> bool {
    let p = if path.is_dir() {
        path.join("MANIFEST.json")
    } else {
        path.to_path_buf()
    };
    std::fs::read_to_string(p)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .is_some_and(|v| v["format"] == MANIFEST_FORMAT)
}

/// `synth verify` on a SYN-BSB manifest without regeneration: every clip's
/// present files against the recorded checksums (a pruned clip's media is
/// skipped and said so).
pub fn main_verify(path: &Path) -> Result<bool, String> {
    let file = if path.is_dir() {
        path.join("MANIFEST.json")
    } else {
        path.to_path_buf()
    };
    let root = file.parent().map_or_else(PathBuf::new, Path::to_path_buf);
    let m: Value = serde_json::from_str(
        &std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?,
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    let mut bad = 0;
    let mut pruned = 0;
    let clips = m["clips"].as_array().cloned().unwrap_or_default();
    for c in &clips {
        let id = c["id"].as_str().unwrap_or("");
        let dir = root.join(id);
        for f in c["files"].as_array().cloned().unwrap_or_default() {
            let name = f["path"].as_str().unwrap_or("");
            let p = dir.join(name);
            if name == "clip.mov"
                && !p.exists()
                && c["media"].as_str().is_some_and(|m| m.starts_with("pruned"))
            {
                pruned += 1;
                continue;
            }
            match file_checksum(&p) {
                Ok((h, len))
                    if format!("{h:016x}") == f["fnv1a64"].as_str().unwrap_or("")
                        && Some(len) == f["bytes"].as_u64() => {}
                _ => {
                    eprintln!("synth verify: {id}/{name} differs from the manifest");
                    bad += 1;
                }
            }
        }
    }
    eprintln!(
        "synth verify: {} clips, {bad} files differ, {pruned} pruned media not checked (regenerate with --regenerate --clip <id>); {}",
        clips.len(),
        if bad == 0 { "PASS" } else { "FAIL" }
    );
    Ok(bad == 0)
}
