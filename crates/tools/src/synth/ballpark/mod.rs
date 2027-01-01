//! `notele-tools synth --preset bsb-<preset>`: the ballpark generator (card
//! MB-03a; docs/PLAN.md MB-03a; docs/ACCEPTANCE.md §11.1 `SYN-BSB`;
//! docs/SPEC.md §4, §6, §21). Synthetic: every output is labelled so, and
//! nothing here describes real footage.
//!
//! - [`venue`]: the eight `SYN-BSB-VENUES` recipes and the stand-in.
//! - [`park`]: the ground, the mound solid, the pad, wall and stands, the
//!   chalk and paint per surface, the shadow casters and the towers.
//! - [`light`]: sun and sky, towers, dusk, cloud steps, the compressed game
//!   time and the generated drift measure.
//! - [`head`]: the CF head per venue (MB-06a's track, unchanged draws), the
//!   pre-game references and the high-home camera.
//! - [`render`]: the renderer over the ground plus surface planes.
//! - [`measure`]: the reprojection check on ground and plane markings.
//! - [`clip`]: one clip's recipe, render loop and ground truth.
//! - [`suite`]: `synth suite SYN-BSB` and `synth verify --regenerate`.
//!
//! Not here (card MB-03b): players, bat, ball, umpire, the net drawn in the
//! picture, dirt behaviour and cast shadows of people. A venue declares its
//! net (truth only). Plane graphics fail closed until MB-04: the truth
//! carries the zone's true corners with `expected_gain` 0.

pub mod clip;
pub mod head;
pub mod light;
pub mod measure;
pub mod park;
pub mod render;
pub mod suite;
pub mod venue;

#[cfg(test)]
mod tests;

use clip::{Event, LightChoice, Pattern, Recipe, Rig, TrackKind};
use notele_core::geometry::ImageSize;
use notele_core::sport::SportDefinition;
use serde_json::json;
use std::path::PathBuf;

pub const USAGE: &str = "\
synth --preset bsb-ncaa|bsb-nfhs|bsb-mlb --out <dir> [--venue v01..v08|stand-in] [--camera cf|high-home]
      [--motion cf-operated|static] [--light pregame|game|day|night|dusk] [--seed <n>] [--frames <n>]
      [--param <group>.<name>=<value>]... [--raster full|half|<W>x<H>] [--threads <n>] [--contact-sheet <file.ppm>]
  defaults: --venue stand-in --camera cf --motion cf-operated (static for high-home) --light game;
  --frames truncates the motion model's timeline (default: all of it; high-home 60)";

/// The zone's wrong-graphic limit of the loaded sport, inches (the data
/// value `zone_wrong_limit`, D-078; never hard-coded).
pub fn zone_limit_in(sport: &SportDefinition) -> Option<f64> {
    sport
        .constants()
        .iter()
        .find(|c| c.name == "zone_wrong_limit")
        .and_then(|c| match c.value {
            // Rounded to a micro-inch: the file's 3 in is 0.0762 m, which
            // divides back to 2.9999999999999996 in.
            notele_core::sport::Value::Length(m) => Some((m / venue::IN * 1e6).round() / 1e6),
            _ => None,
        })
}

/// The parsed command line.
#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub out: PathBuf,
    pub preset: String,
    pub venue: String,
    pub camera: Rig,
    pub held: bool,
    pub light: LightChoice,
    pub seed: u64,
    pub frames: Option<u32>,
    pub params: Vec<(String, String)>,
    pub raster: ImageSize,
    pub threads: usize,
    pub contact_sheet: Option<PathBuf>,
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut out = None;
    let mut preset = None;
    let mut venue_id = "stand-in".to_owned();
    let mut camera = Rig::Cf;
    let mut motion: Option<String> = None;
    let mut light = LightChoice::Game;
    let mut seed = 1u64;
    let mut frames = None;
    let mut params = Vec::new();
    let mut raster = ImageSize::HD_1080;
    let mut threads = 0usize;
    let mut contact_sheet = None;
    let mut it = args.iter();
    while let Some(flag) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("synth: {flag} needs a value\n{USAGE}"))
        };
        match flag.as_str() {
            "--out" => out = Some(PathBuf::from(value()?)),
            "--preset" => {
                let v = value()?;
                let (sport, p) = match crate::presets::resolve(v) {
                    Some(Ok(x)) => x,
                    Some(Err(e)) => return Err(format!("synth: --preset {e}")),
                    None => {
                        return Err(format!(
                            "synth: --preset '{v}' is not a baseball name (bsb-ncaa, bsb-nfhs, bsb-mlb)"
                        ));
                    }
                };
                if sport != "baseball" {
                    return Err(format!("synth: --preset '{v}' is not a baseball name"));
                }
                preset = Some(p.to_owned());
            }
            "--venue" => {
                let v = value()?;
                venue::by_id(v).map_err(|e| format!("synth: {e}"))?;
                venue_id = v.clone();
            }
            "--camera" => {
                let v = value()?;
                camera = Rig::parse(v)
                    .ok_or_else(|| format!("synth: --camera '{v}' is not cf|high-home"))?;
            }
            "--motion" => {
                let v = value()?;
                if v != "cf-operated" && v != "static" {
                    return Err(format!(
                        "synth: --motion '{v}' is not cf-operated|static (a ballpark preset)"
                    ));
                }
                motion = Some(v.clone());
            }
            "--light" => {
                let v = value()?;
                light = LightChoice::parse(v).ok_or_else(|| {
                    format!("synth: --light '{v}' is not pregame|game|day|night|dusk")
                })?;
            }
            "--seed" => {
                let v = value()?;
                seed = v
                    .parse()
                    .map_err(|_| format!("synth: --seed: '{v}' is not a whole number"))?;
            }
            "--frames" => {
                let v = value()?;
                frames = Some(v.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("synth: --frames: '{v}' must be a whole number >= 1")
                })?);
            }
            "--param" => params.push(crate::synth::parse_param(value()?)?),
            "--raster" => raster = crate::synth::motion::parse_raster(value()?)?,
            "--threads" => {
                let v = value()?;
                threads = v.parse::<usize>().ok().filter(|n| *n > 0).ok_or_else(|| {
                    format!("synth: --threads: '{v}' must be a whole number >= 1")
                })?;
            }
            "--contact-sheet" => contact_sheet = Some(PathBuf::from(value()?)),
            other => {
                return Err(format!(
                    "synth: unexpected argument '{other}' for a ballpark preset\n{USAGE}"
                ));
            }
        }
    }
    let preset =
        preset.ok_or_else(|| format!("synth: --preset bsb-<preset> is required\n{USAGE}"))?;
    let out = out.ok_or_else(|| format!("synth: --out <dir> is required\n{USAGE}"))?;
    let held = match (camera, motion.as_deref()) {
        (Rig::HighHome, Some("cf-operated")) => {
            return Err("synth: --motion cf-operated drives the CF camera only; the high-home camera is static (--motion static)".into());
        }
        (Rig::Cf, Some("static")) => true,
        _ => false,
    };
    Ok(Args {
        out,
        preset,
        venue: venue_id,
        camera,
        held,
        light,
        seed,
        frames,
        params,
        raster,
        threads,
        contact_sheet,
    })
}

/// The recipe of a single-clip command line.
pub fn recipe(a: &Args) -> Result<Recipe, String> {
    let mut m = clip::default_model()?;
    for (k, v) in &a.params {
        m.apply_override(k, v)?;
    }
    let protected: Vec<String> = a
        .params
        .iter()
        .map(|(k, _)| k.clone())
        .filter(|k| m.param(k).is_some())
        .collect();
    let plan = crate::synth::motion::ClipPlan::new(
        String::new(),
        "single".into(),
        None,
        a.seed,
        m,
        protected,
    )?;
    Ok(Recipe {
        preset: a.preset.clone(),
        venue: a.venue.clone(),
        camera: a.camera,
        track: if a.held {
            TrackKind::Held
        } else {
            TrackKind::Model
        },
        light: a.light,
        pattern: Pattern::Steady,
        event: Event::None,
        frozen: false,
        fresh_chalk: false,
        seed: a.seed,
        frames: a.frames,
        raster: a.raster,
        model: plan.model,
        case: None,
    })
}

/// `synth --preset bsb-<preset> ...`.
pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    crate::synth::fileio::require_tools()?;
    let r = recipe(&a)?;
    let b = clip::build(&r)?;
    let mut log = std::io::stderr();
    let _ = writeln_log(
        &mut log,
        &format!(
            "synth ballpark: bsb-{} at {} ({}), {} camera, light {}, {}",
            r.preset,
            r.venue,
            b.park.venue.light.as_str(),
            r.camera.as_str(),
            r.light.as_str(),
            clip::head_summary(&b)
        ),
    );
    let (res, tiles) = clip::render_clip(
        &b,
        &a.out,
        a.threads,
        true,
        &json!({ "kind": "single" }),
        a.contact_sheet.is_some(),
        &mut log,
    )?;
    if let Some(p) = &a.contact_sheet {
        crate::synth::sheet::write_ppm(p, &tiles).map_err(|e| format!("{}: {e}", p.display()))?;
        let side = p.with_extension("json");
        let text = serde_json::to_string_pretty(&json!({
            "label": crate::synth::motion::clip::LABEL,
            "preset": format!("bsb-{}", r.preset),
            "venue": r.venue,
            "camera": r.camera.as_str(),
            "light": r.light.as_str(),
            "frames": crate::synth::sheet::select_frames(res.frames),
            "note": "synthetic contact sheet (2 x 3 tiles, 480 x 270 each, box-filtered, no overlay); not real footage",
        }))
        .map_err(|e| format!("{e}"))?;
        std::fs::write(&side, text + "\n").map_err(|e| format!("{}: {e}", side.display()))?;
    }
    Ok(res.passes())
}

fn writeln_log(log: &mut dyn std::io::Write, s: &str) -> std::io::Result<()> {
    writeln!(log, "{s}")
}
