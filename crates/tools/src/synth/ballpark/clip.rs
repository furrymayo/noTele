//! One ballpark clip (card MB-03a): its recipe (everything the bytes are a
//! function of), the shot and light timeline built from it, the render
//! loop, the measurements and the ground truth.
//!
//! `clip.json` records the recipe whole (with the realised motion model),
//! so `eval camera-motion` and `synth verify --regenerate` rebuild the same
//! shot from it; the MB-06a `opcam` block is kept as MB-06a writes it and
//! the ballpark's own block is added beside it (added, not renamed).

use super::head::{self, Reference};
use super::light::{CloudStep, Schedule, Timeline};
use super::measure::{self as bmeasure, Result2};
use super::park::{GROUND, Park, SKY};
use super::render::{self, Scene};
use super::venue::{self, FT, IN, LightKind};
use crate::synth::motion::clip::{LABEL, TRUTH_GRID, frame_truth, sim_json, subframe_cameras};
use crate::synth::motion::model::OpcamModel;
use crate::synth::motion::similarity::{camera_motion, grid_points, solve_n};
use crate::synth::motion::track::{Phase, Track};
use crate::synth::raster::{Shading, Window};
use crate::synth::shot::{ShotSpec, frame_time_s};
use crate::synth::{colour, fileio, mov, sheet};
use notele_core::camera::{CameraModel, Projection};
use notele_core::geometry::{ImagePoint, ImageSize, SurfacePoint};
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::io::Write;
use std::path::Path;
use std::time::Instant;

/// `clip.json`'s format.
pub const FORMAT: &str = "notele-synth-ballpark";
pub const FORMAT_VERSION: u32 = 1;
/// Box-chalk wear in game segments.
pub const GAME_WEAR: f64 = 0.55;
/// Batter heights by visit (in), cycled: the zone truth's state.
pub const BATTER_HEIGHTS_IN: [f64; 4] = [72.0, 75.0, 69.0, 78.0];
/// The generated drift's subsample spacing, 1080p-equivalent px.
pub const DRIFT_GRID_PX: f64 = 8.0;
/// The plane graphics' expected gain and its reason (fail closed, MB-04).
pub const FAIL_CLOSED: &str = "plane graphics fail closed until MB-04 (no plane e95)";

/// Which camera.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rig {
    Cf,
    HighHome,
}

impl Rig {
    pub fn as_str(self) -> &'static str {
        match self {
            Rig::Cf => "cf",
            Rig::HighHome => "high-home",
        }
    }
    pub fn parse(s: &str) -> Option<Rig> {
        match s {
            "cf" => Some(Rig::Cf),
            "high-home" => Some(Rig::HighHome),
            _ => None,
        }
    }
}

/// The CF camera's timeline: the motion model's, or the pre-game reference
/// holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Model,
    Pregame,
    /// `--motion static` on the CF camera: the first batter's framing held
    /// for the model timeline's length, no shake, no shimmer.
    Held,
}

/// `--light`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LightChoice {
    Pregame,
    Game,
    Day,
    Night,
    Dusk,
}

impl LightChoice {
    pub fn as_str(self) -> &'static str {
        match self {
            LightChoice::Pregame => "pregame",
            LightChoice::Game => "game",
            LightChoice::Day => "day",
            LightChoice::Night => "night",
            LightChoice::Dusk => "dusk",
        }
    }
    pub fn parse(s: &str) -> Option<LightChoice> {
        [
            LightChoice::Pregame,
            LightChoice::Game,
            LightChoice::Day,
            LightChoice::Night,
            LightChoice::Dusk,
        ]
        .into_iter()
        .find(|c| c.as_str() == s)
    }
}

/// How a clip's light timeline is laid out over its batter visits.
#[derive(Clone, Debug, PartialEq)]
pub enum Pattern {
    /// One segment: game time 0 (`pregame`) or the model's
    /// `lighting.time_since_references_h`.
    Steady,
    /// The first `pregame` visits at game time 0 (the references' light);
    /// visit `pregame + i` ends at `game_h[i]` hours (the last value
    /// repeats; it starts that long before, never before 0).
    Visits { pregame: usize, game_h: Vec<f64> },
}

/// A light event of the clip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    None,
    /// The sun covered (first game visit) and uncovered (second) by
    /// `lighting.cloud_step_stops` over `lighting.cloud_step_s`.
    Cloud,
    /// The day-to-dusk schedule with sunset at the first game visit's game
    /// time less 15 min: sky light falling over `lighting.dusk_min`, then
    /// the towers.
    Dusk,
}

/// Everything a clip's bytes are a function of.
#[derive(Clone, Debug, PartialEq)]
pub struct Recipe {
    pub preset: String,
    pub venue: String,
    pub camera: Rig,
    pub track: TrackKind,
    pub light: LightChoice,
    pub pattern: Pattern,
    pub event: Event,
    /// The light frozen at the references' state (negative control).
    pub frozen: bool,
    /// Game segments keep fresh box chalk (the lighting axes, so their
    /// drift is the light's alone).
    pub fresh_chalk: bool,
    pub seed: u64,
    /// Truncation of the timeline (`--frames`), frames.
    pub frames: Option<u32>,
    pub raster: ImageSize,
    /// The realised motion model (MB-06a; its `--param` overrides inside).
    pub model: OpcamModel,
    /// A `SYN-BSB-GATEOFF` case.
    pub case: Option<String>,
}

fn pattern_json(p: &Pattern) -> Value {
    match p {
        Pattern::Steady => json!({ "kind": "steady" }),
        Pattern::Visits { pregame, game_h } => {
            json!({ "kind": "visits", "pregame": pregame, "game_h": game_h })
        }
    }
}

impl Recipe {
    pub fn to_json(&self) -> Value {
        json!({
            "preset": self.preset,
            "venue": self.venue,
            "camera": self.camera.as_str(),
            "track": match self.track { TrackKind::Model => "model", TrackKind::Pregame => "pregame", TrackKind::Held => "held" },
            "light": self.light.as_str(),
            "pattern": pattern_json(&self.pattern),
            "event": match self.event { Event::None => "none", Event::Cloud => "cloud", Event::Dusk => "dusk" },
            "frozen_light": self.frozen,
            "fresh_chalk": self.fresh_chalk,
            "seed": self.seed,
            "frames": self.frames,
            "raster": [self.raster.width, self.raster.height],
            "model": self.model.to_json(),
            "case": self.case,
        })
    }

    pub fn from_json(v: &Value) -> Result<Recipe, String> {
        let s = |k: &str| {
            v[k].as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("ballpark recipe: no {k}"))
        };
        let pattern = match v["pattern"]["kind"].as_str() {
            Some("visits") => Pattern::Visits {
                pregame: v["pattern"]["pregame"].as_u64().unwrap_or(0) as usize,
                game_h: v["pattern"]["game_h"]
                    .as_array()
                    .map(|a| a.iter().filter_map(Value::as_f64).collect())
                    .unwrap_or_default(),
            },
            _ => Pattern::Steady,
        };
        Ok(Recipe {
            preset: s("preset")?,
            venue: s("venue")?,
            camera: Rig::parse(&s("camera")?).ok_or("ballpark recipe: camera")?,
            track: match v["track"].as_str() {
                Some("pregame") => TrackKind::Pregame,
                Some("held") => TrackKind::Held,
                _ => TrackKind::Model,
            },
            light: LightChoice::parse(&s("light")?).ok_or("ballpark recipe: light")?,
            pattern,
            event: match v["event"].as_str() {
                Some("cloud") => Event::Cloud,
                Some("dusk") => Event::Dusk,
                _ => Event::None,
            },
            frozen: v["frozen_light"].as_bool().unwrap_or(false),
            fresh_chalk: v["fresh_chalk"].as_bool().unwrap_or(false),
            seed: v["seed"].as_u64().ok_or("ballpark recipe: seed")?,
            frames: v["frames"].as_u64().map(|n| n as u32),
            raster: ImageSize {
                width: v["raster"][0].as_u64().unwrap_or(1920) as u32,
                height: v["raster"][1].as_u64().unwrap_or(1080) as u32,
            },
            model: OpcamModel::from_json(&v["model"])?,
            case: v["case"].as_str().map(str::to_owned),
        })
    }
}

/// A built clip: the park, the shot, the light timeline and the
/// references.
pub struct Built {
    pub recipe: Recipe,
    pub park: Park,
    pub spec: ShotSpec,
    pub light: Timeline,
    pub refs: Vec<Reference>,
    pub ref_cams: Vec<CameraModel>,
    /// The case's per-frame gate expectation (GATEOFF clips).
    pub gate: Option<super::suite::Expectation>,
}

/// The baseball sport file of the workspace.
pub fn sport_path() -> Result<std::path::PathBuf, String> {
    Ok(crate::workspace::root()?.join("data/sports/baseball.toml"))
}

/// The start of each batter visit after the first: the middle of the
/// reframe into it (a camera move).
fn visit_starts(track: &Track) -> Vec<f64> {
    let mut out = vec![0.0];
    for b in 1..track.batters.len() {
        if let Some(s) = track
            .segs
            .iter()
            .find(|s| s.phase == Phase::Reframe && s.batter == b)
        {
            out.push(0.5 * (s.t0 + s.t1));
        }
    }
    out
}

/// The first hold of visit `b`: its `(t0, t1)`.
fn visit_hold(track: &Track, b: usize) -> Option<(f64, f64)> {
    track
        .segs
        .iter()
        .find(|s| {
            s.batter == b
                && matches!(s.phase, Phase::Delivery | Phase::LeadIn)
                && (b > 0 || s.phase == Phase::Delivery)
        })
        .map(|s| (s.t0, s.t1))
}

/// The light timeline of a recipe over its track (`None` track: static).
pub fn light_timeline(r: &Recipe, park: &Park, track: Option<&Track>) -> Timeline {
    let m = &r.model;
    let t_h = m.value("lighting.time_since_references_h");
    let dusk_min = m.value("lighting.dusk_min");
    let mut schedule = Schedule::of(&park.venue, dusk_min);
    match r.light {
        LightChoice::Day => schedule.kind = LightKind::Day,
        LightChoice::Night => schedule.kind = LightKind::Night,
        LightChoice::Dusk => {
            // Mid-dusk at the game time: sunset half a dusk before.
            schedule.kind = LightKind::DayToDusk;
            schedule.start_solar_h =
                super::light::sunset_hour() - (t_h * 3600.0 - 30.0 * dusk_min) / 3600.0;
        }
        LightChoice::Pregame | LightChoice::Game => {}
    }
    let mut tl = match (&r.pattern, track) {
        (Pattern::Visits { pregame, game_h }, Some(track)) => {
            let starts = visit_starts(track);
            let mut segments = vec![(0.0, 0.0, true)];
            let mut wear = vec![0.0];
            for (i, &t0) in starts.iter().enumerate().skip(*pregame) {
                let g = game_h
                    .get(i - pregame)
                    .or(game_h.last())
                    .copied()
                    .unwrap_or(t_h);
                // The visit ends at its game time (never before 0), so no
                // frame passes the axis value it stands for.
                let t_end = starts.get(i + 1).copied().unwrap_or(track.duration_s);
                segments.push((t0, (g * 3600.0 - (t_end - t0)).max(0.0), false));
                wear.push(if r.fresh_chalk { 0.0 } else { GAME_WEAR });
            }
            Timeline {
                schedule,
                segments,
                clouds: Vec::new(),
                wear,
                wear_ramp: None,
                frozen: false,
                towers_on_at_s: None,
            }
        }
        _ => match r.light {
            LightChoice::Pregame => Timeline::steady(schedule, 0.0, true, 0.0),
            _ => Timeline::steady(schedule, t_h * 3600.0, false, GAME_WEAR),
        },
    };
    match (r.event, track) {
        (Event::Cloud, Some(track)) => {
            let stops = m.value("lighting.cloud_step_stops");
            let dur = m.value("lighting.cloud_step_s");
            let covered = (-stops).exp2();
            let game: Vec<usize> = tl
                .segments
                .iter()
                .enumerate()
                .filter(|(_, s)| !s.2)
                .map(|(i, _)| i)
                .collect();
            let first_visit = |seg: usize| -> Option<usize> {
                let t0 = tl.segments.get(seg)?.0;
                visit_starts(track)
                    .iter()
                    .position(|&s| (s - t0).abs() < 1e-9)
            };
            if let Some(b) = game.first().and_then(|&g| first_visit(g))
                && let Some((h0, _)) = visit_hold(track, b)
            {
                tl.clouds.push(CloudStep {
                    t0_s: h0 + 0.2,
                    dur_s: dur,
                    from: 1.0,
                    to: covered,
                });
            }
            if let Some(b) = game.get(1).and_then(|&g| first_visit(g))
                && let Some((h0, _)) = visit_hold(track, b)
            {
                tl.clouds.push(CloudStep {
                    t0_s: h0 + 0.2,
                    dur_s: dur,
                    from: covered,
                    to: 1.0,
                });
            }
        }
        (Event::Dusk, _) => {
            let g_first = tl
                .segments
                .iter()
                .find(|s| !s.2)
                .map_or(t_h * 3600.0, |s| s.1);
            tl.schedule.kind = LightKind::DayToDusk;
            tl.schedule.start_solar_h =
                super::light::sunset_hour() - (g_first - 15.0 * 60.0) / 3600.0;
        }
        _ => {}
    }
    tl.frozen = r.frozen;
    tl
}

/// Builds a recipe's park, shot and light.
pub fn build(r: &Recipe) -> Result<Built, String> {
    let venue = venue::by_id(&r.venue)?;
    let park = Park::build(&sport_path()?, &r.preset, venue)?;
    let refs: Vec<Reference> = head::references(&r.model).to_vec();
    let (mut spec, track_for_light) = match r.camera {
        Rig::Cf => {
            let track = match r.track {
                TrackKind::Model => head::game_track(&r.model, r.seed, r.raster, &park)?,
                TrackKind::Pregame => head::pregame_track(&r.model, r.seed, r.raster, &park)?.0,
                TrackKind::Held => {
                    let mut t = head::game_track(&r.model, r.seed, r.raster, &park)?;
                    let first = t
                        .batters
                        .first()
                        .map_or(0, |b| crate::synth::motion::track::hand_index(b));
                    let f = t.nominal[first];
                    t.segs = vec![crate::synth::motion::track::Seg {
                        phase: Phase::LeadIn,
                        t0: 0.0,
                        t1: t.duration_s,
                        from: f,
                        to: f,
                        batter: 0,
                        pitch: None,
                        correction: None,
                    }];
                    t.returns.clear();
                    t.cut = None;
                    t.shake.amplitude_px = 0.0;
                    t.shimmer = None;
                    t
                }
            };
            let frames = r.frames.map_or(track.frames(), |f| f.min(track.frames()));
            let t = track.clone();
            (
                head::cf_spec(&r.model, r.seed, r.raster, track, frames)?,
                Some(t),
            )
        }
        Rig::HighHome => {
            let frames = r.frames.unwrap_or(60);
            let noise = r.model.num("noise.sigma_y_codes");
            (
                head::high_home_spec(&park, r.seed, r.raster, frames, noise)?,
                None,
            )
        }
    };
    let mut light = light_timeline(r, &park, track_for_light.as_ref());
    let gate = match &r.case {
        Some(c) => Some(super::suite::apply_case(c, &mut spec, &mut light)?),
        None => None,
    };
    let ref_cams = match spec.opcam.as_deref() {
        Some(track) => refs
            .iter()
            .filter_map(|f| head::framing_camera(track, &spec, &f.framing))
            .collect::<Vec<_>>(),
        None => Vec::new(),
    };
    if r.camera == Rig::Cf && ref_cams.len() != refs.len() {
        return Err("synth ballpark: a reference framing is outside the optics' range".into());
    }
    Ok(Built {
        recipe: r.clone(),
        park,
        spec,
        light,
        refs,
        ref_cams,
        gate,
    })
}

/// The 8-parameter homography from `src` to `dst` (1080p px), least squares
/// with `h33 = 1` on coordinates centred at the frame centre and scaled by
/// 1/1000; returned in 1080p px, row-major.
pub fn fit_homography(src: &[(f64, f64)], dst: &[(f64, f64)]) -> Option<[f64; 9]> {
    if src.len() < 4 || src.len() != dst.len() {
        return None;
    }
    let k = 1e-3;
    let (cx, cy) = (960.0, 540.0);
    let mut a = vec![vec![0.0; 8]; 8];
    let mut b = vec![0.0; 8];
    for (&(x, y), &(u, v)) in src.iter().zip(dst) {
        let (x, y, u, v) = ((x - cx) * k, (y - cy) * k, (u - cx) * k, (v - cy) * k);
        for (row, rhs) in [
            ([x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y], u),
            ([0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y], v),
        ] {
            for i in 0..8 {
                for j in 0..8 {
                    a[i][j] += row[i] * row[j];
                }
                b[i] += row[i] * rhs;
            }
        }
    }
    let h = solve_n(&mut a, &mut b)?;
    // Denormalise: H = T^-1 Hn T with T = scale k about the centre.
    let hn = [[h[0], h[1], h[2]], [h[3], h[4], h[5]], [h[6], h[7], 1.0]];
    let t = [[k, 0.0, -k * cx], [0.0, k, -k * cy], [0.0, 0.0, 1.0]];
    let ti = [[1.0 / k, 0.0, cx], [0.0, 1.0 / k, cy], [0.0, 0.0, 1.0]];
    let mul = |p: [[f64; 3]; 3], q: [[f64; 3]; 3]| {
        let mut r = [[0.0; 3]; 3];
        for i in 0..3 {
            for j in 0..3 {
                r[i][j] = (0..3).map(|m| p[i][m] * q[m][j]).sum();
            }
        }
        r
    };
    let m = mul(ti, mul(hn, t));
    let s = m[2][2];
    if !(s.is_finite() && s.abs() > 1e-15) {
        return None;
    }
    Some([
        m[0][0] / s,
        m[0][1] / s,
        m[0][2] / s,
        m[1][0] / s,
        m[1][1] / s,
        m[1][2] / s,
        m[2][0] / s,
        m[2][1] / s,
        1.0,
    ])
}

/// The shutter-mean image motion from a reference to a frame on the truth
/// grid (1080p px): the pairs.
/// Matching point lists, 1080p px.
type Pairs = (Vec<(f64, f64)>, Vec<(f64, f64)>);

fn motion_pairs(reference: &CameraModel, frame: &[CameraModel], points: &[(f64, f64)]) -> Pairs {
    let k = f64::from(reference.raster.width) / 1920.0;
    let (mut src, mut dst) = (Vec::new(), Vec::new());
    'pts: for &(x, y) in points {
        let Some(ray) = reference.pixel_ray(ImagePoint::new(x * k, y * k)) else {
            continue;
        };
        let p = ray.at(100.0);
        let (mut sx, mut sy) = (0.0, 0.0);
        for c in frame {
            let Some(q) = c.project(p) else { continue 'pts };
            sx += q.u;
            sy += q.v;
        }
        let n = frame.len().max(1) as f64;
        src.push((x, y));
        dst.push((sx / n / k, sy / n / k));
    }
    (src, dst)
}

/// The zone graphic of the sport (graphic 1 on `plate_front`) at a batter
/// height, trims 0: its plane corners, 3D corners and image positions.
pub fn zone_truth(park: &Park, cam: &CameraModel, height_in: f64) -> Value {
    use notele_core::scene::{Anchor, Shape};
    use notele_core::sport::Value as SV;
    let s0 = park.sport.initial_state();
    let Ok(s) = park
        .sport
        .apply(&s0, "set_batter", &[("height", SV::Length(height_in * IN))])
    else {
        return json!({ "error": "set_batter refused" });
    };
    let built = park.sport.graphics(&s, &BTreeSet::new());
    let mut out = Vec::new();
    for g in &built.graphics {
        let (
            Anchor::Field {
                origin,
                heading_rad,
                surface,
            },
            Shape::Outline { vertices, width_m },
        ) = (&g.anchor, &g.shape)
        else {
            continue;
        };
        let Some(pid) = surface.plane() else { continue };
        let Some(plane) = park.field.plane(pid) else {
            continue;
        };
        let (sh, ch) = heading_rad.sin_cos();
        let corners: Vec<Value> = vertices
            .iter()
            .map(|v| {
                let uv = SurfacePoint::new(
                    origin.x + ch * v.x - sh * v.y,
                    origin.y + sh * v.x + ch * v.y,
                );
                let p = plane.point(uv);
                let img = cam.project(p);
                json!({
                    "plane_uv_m": [uv.x, uv.y],
                    "field_m": [p.x, p.y, p.z],
                    "image_px": img.map(|q| json!([q.u, q.v])),
                })
            })
            .collect();
        out.push(json!({
            "graphic": g.id.0,
            "surface": pid.as_str(),
            "outline_width_m": width_m,
            "wrong_limit_m": g.wrong_limit_m,
            "batter_height_in": height_in,
            "top_trim_in": 0.0,
            "bottom_trim_in": 0.0,
            "corners": corners,
            "expected_gain": 0,
            "reason": FAIL_CLOSED,
        }));
    }
    Value::Array(out)
}

/// The generated drift of a frame: the share of the frame's surface pixels
/// on a fixed subsample grid (every [`DRIFT_GRID_PX`] 1080p px) whose
/// direct-sun visibility or tower state differs by more than 0.5 between
/// the frame's light and the references' (game time 0), at the same
/// surface point.
pub fn shadow_changed_share(b: &Built, cam: &CameraModel, st: &super::light::State) -> (f64, u64) {
    let rs = b.light.reference_state();
    let raster = b.spec.raster;
    let step = DRIFT_GRID_PX * f64::from(raster.width) / 1920.0;
    let (mut n, mut changed) = (0u64, 0u64);
    let mut y = 0.5 * step;
    while y < f64::from(raster.height) {
        let mut x = 0.5 * step;
        while x < f64::from(raster.width) {
            if let Some(h) = cam
                .pixel_ray(ImagePoint::new(x, y))
                .and_then(|r| b.park.hit(&r))
                && !h.back
            {
                n += 1;
                let nrm = b.park.normal(&h);
                if super::light::changed(&b.park, st, &rs, h.point, nrm) {
                    changed += 1;
                }
            }
            x += step;
        }
        y += step;
    }
    (
        if n > 0 {
            changed as f64 / n as f64
        } else {
            0.0
        },
        n,
    )
}

/// What one clip produced.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipResult {
    pub frames: u32,
    pub reprojection: Result2,
    pub fileio_run: bool,
    pub probe_problems: Vec<String>,
    pub decode_problems: Vec<String>,
    pub mov_bytes: u64,
    pub total_s: f64,
    pub render_s: f64,
    /// Per frame: (game-segment frame, hold frame, generated drift share).
    pub drift: Vec<(bool, bool, f64)>,
}

impl ClipResult {
    pub fn passes(&self) -> bool {
        self.reprojection.passes()
            && self.probe_problems.is_empty()
            && self.decode_problems.is_empty()
    }
}

fn write_json(path: &Path, v: &Value) -> Result<(), String> {
    let text = serde_json::to_string_pretty(v).map_err(|e| format!("{}: {e}", path.display()))?;
    std::fs::write(path, text + "\n").map_err(|e| format!("{}: {e}", path.display()))
}

/// `clip.json`: a function of the recipe only.
pub fn clip_json(b: &Built, extra: &Value) -> Value {
    let s = &b.spec;
    let r = &b.recipe;
    let zone_limit = super::zone_limit_in(&b.park.sport);
    let mut clip = json!({
        "format": FORMAT,
        "format_version": FORMAT_VERSION,
        "label": LABEL,
        "generator": "notele-tools synth (ballpark, card MB-03a)",
        "seed": r.seed,
        "preset": { "name": format!("bsb-{}", r.preset), "sport": "baseball", "preset": r.preset },
        "frames": s.frames,
        "frame_rate": { "num": crate::synth::shot::RATE.num, "den": crate::synth::shot::RATE.den },
        "video": {
            "width": s.raster.width,
            "height": s.raster.height,
            "scan": "progressive",
            "sampling": "4:2:2 chroma co-sited with even luma samples",
            "bit_depth": 10,
            "colorimetry": "BT.709 primaries, transfer and matrix",
            "range": "limited (Y' 64..940, Cb/Cr 64..960)",
            "codec": "v210 in QuickTime (clip.mov), timescale 60000, sample duration 1001",
            "frame_hash": "fnv1a64 over the Planar16 bytes (Y', Cb, Cr planes, little-endian u16)",
        },
        "mount": crate::synth::truth::mount_json(&s.mount),
        "optics": crate::synth::truth::optics_json(&s.optics),
        "noise": { "sigma_y_codes": s.noise.sigma_y_codes, "sigma_c_codes": s.noise.sigma_c_codes },
        "shutter": { "open_s": s.shutter.open_s, "px_per_subframe": s.shutter.px_per_subframe, "max_subframes": s.shutter.max_subframes },
        "matte": "none (no occluders until MB-03b)",
        "ballpark": {
            "label": LABEL,
            "recipe": r.to_json(),
            "venue": b.park.venue.to_json(),
            "references": b.refs.iter().zip(&b.ref_cams).map(|(rf, c)| s.opcam.as_deref().map(|t| head::reference_json(rf, c, &t.geometry))).collect::<Vec<_>>(),
            "light": b.light.to_json(),
            "zone_limits": { "gating_in": zone_limit, "reported_in": [1.5, 3.0], "source": "zone_wrong_limit of data/sports/baseball.toml (D-078)" },
            "net": { "declared": b.park.venue.net, "net_rendered": false, "net_rendered_by": "MB-03b" },
            "not_rendered": "players, bat, ball, umpire, the net, dirt behaviour and cast shadows of people (card MB-03b)",
            "plane_graphics": { "expected_gain": 0, "reason": FAIL_CLOSED },
            "gate": b.gate.as_ref().map(super::suite::Expectation::to_json),
            "extra": extra,
        },
    });
    if let Some(track) = s.opcam.as_deref() {
        let scale_ft = track
            .geometry
            .ft_per_px(track.geometry.focal_1080(track.nominal[0].width_ft));
        clip["opcam"] = json!({
            "label": LABEL,
            "units": "pixel quantities are 1080p-equivalent px (a 1920-wide raster); this clip's raster px are 1080p-equivalent px times width / 1920",
            "raster_scale": track.scale(),
            "seed": r.seed,
            "model": r.model.to_json(),
            "values": r.model.values_json(),
            "track": track.to_json(),
            "path_note": "the shot's `path` is not followed: pan, tilt and focal come from `opcam.track` at every subframe time",
            "occluders": 0,
            "measure_clean": "the clean measurement pass (the 0.05 px reprojection check) renders without shimmer; the full render samples the scene at p + d(p, t_frame)",
            "truth_motion": "per frame: the shutter-mean image similarity against frame 0's camera and against each nominal framing's camera (no shake), fitted on a 9 x 5 grid; ballpark.references: against each of the venue's references (similarity and 8-parameter homography)",
            "scale": {
                "frame0_ft_per_px": scale_ft,
                "definition": "plate-plane ft per 1080p-equivalent px = slant distance (ft) / focal (1080p px); the report's scale source for a synth clip",
            },
            "extra": extra,
        });
    }
    clip
}

/// Makes `out` an empty clip directory (a previous clip is replaced).
pub fn prepare_dir(out: &Path) -> Result<(), String> {
    crate::synth::motion::clip::prepare_clip_dir(out)
}

/// One frame's ballpark truth.
fn frame_line(
    b: &Built,
    n: u32,
    cam: &CameraModel,
    hashes: [u64; 2],
    clean: &render::FrameOut,
    full: &render::FrameOut,
    extras: &FrameExtras,
) -> (Value, bool, bool, f64) {
    let t = frame_time_s(n);
    let s = &b.spec;
    let st = b.light.state(t);
    let since = st.game_s;
    let (share, samples) = shadow_changed_share(b, cam, &st);
    let mut light = st.to_json(since);
    light["shadow_changed_share"] = json!(share);
    light["shadow_changed_samples"] = json!(samples);
    light["pregame"] = json!(b.light.pregame(t));
    light["box_chalk_wear"] = json!(b.light.wear(t));
    let r = cam.rotation().m;
    let mut cov = std::collections::BTreeMap::<usize, f64>::new();
    for tch in &clean.touches {
        *cov.entry(usize::from(tch.paint)).or_insert(0.0) += tch.coverage;
    }
    let mut faces = std::collections::BTreeMap::<String, u64>::new();
    for &sf in &clean.surf {
        let name = match sf {
            GROUND => "ground".to_owned(),
            SKY => "sky".to_owned(),
            super::park::MIXED => "mixed".to_owned(),
            k => b.park.face(k).map_or("?", |f| f.id()).to_owned(),
        };
        *faces.entry(name).or_insert(0) += 1;
    }
    let scale = bmeasure::plate_scale(cam, head::plate_point(&b.park));
    let height = BATTER_HEIGHTS_IN[extras.batter % BATTER_HEIGHTS_IN.len()];
    let mut line = json!({
        "frame": n,
        "t_s": t,
        "label": LABEL,
        "ptz": crate::synth::truth::ptz_json(&s.ptz_at(t)),
        "distortion": crate::synth::truth::distortion_json(&cam.pose.distortion),
        "mount": crate::synth::truth::mount_json(&s.mount_at(t)),
        "centre": [cam.centre().x, cam.centre().y, cam.centre().z],
        "rotation_field_to_camera": [r[0], r[1], r[2]],
        "planar16_fnv1a64": format!("{:016x}", hashes[0]),
        "clean_planar16_fnv1a64": format!("{:016x}", hashes[1]),
        "subframes": full.subframes,
        "mixed_px": full.mixed_px,
        "light": light,
        "framing": scale.map(|(w, ppi)| json!({ "frame_width_at_plate_ft": w, "px_per_inch_at_plate": ppi })),
        "surfaces_px": faces,
        "markings": cov.iter().filter_map(|(k, c)| b.park.paints.get(*k).map(|p| json!({ "id": p.id, "coverage_px": c }))).collect::<Vec<_>>(),
        "plane_graphics": zone_truth(&b.park, cam, height),
    });
    if let Some(g) = &b.gate {
        let (state, reason) = g.at(t);
        line["expected_gate"] = json!(state);
        line["expected_gate_reason"] = json!(reason);
    }
    let mut hold = false;
    if let Some(track) = s.opcam.as_deref() {
        let points = grid_points(TRUTH_GRID.0, TRUTH_GRID.1);
        let subs = subframe_cameras(s, n);
        if let Some(cam0) = &extras.cam0 {
            line["opcam"] = frame_truth(track, s, n, cam0, &extras.framing_cams, &points);
            hold = line["opcam"]["label"] == "hold";
        }
        line["references"] = Value::Array(
            b.refs
                .iter()
                .zip(&b.ref_cams)
                .map(|(rf, rc)| {
                    let (src, dst) = motion_pairs(rc, &subs, &points);
                    json!({
                        "id": rf.id,
                        "similarity": camera_motion(rc, &subs, &points).map(|m| sim_json(&m)),
                        "homography_1080": fit_homography(&src, &dst),
                    })
                })
                .collect(),
        );
    }
    let game = !b.light.pregame(t);
    (line, game, hold, share)
}

struct FrameExtras {
    cam0: Option<CameraModel>,
    framing_cams: Vec<CameraModel>,
    batter: usize,
}

/// Renders the clean pass of frame `n` and measures it.
pub fn measure_clean(
    b: &Built,
    scene: &Scene<'_>,
    n: u32,
    threads: usize,
) -> Result<(render::FrameOut, Result2, u64), String> {
    let window = Window::full(b.spec.raster);
    let clean = render::render_frame(scene, n, Shading::Clean, window, threads)?;
    let planar = colour::to_planar(&clean.rgb, window.width, window.height, None);
    let cam = b
        .spec
        .camera_at(frame_time_s(n))
        .ok_or("frame camera unavailable")?;
    let m = bmeasure::measure_frame(&b.park, &cam, &clean, &planar.y);
    Ok((clean, m, planar.fnv1a64()))
}

/// A contact-sheet tile of a planar frame (box-filtered, no overlay).
pub fn tile(planar: &colour::Planar) -> sheet::Tile {
    let w = planar.width as usize;
    let h = planar.height as usize;
    let (sx, sy) = ((w / sheet::TILE_W).max(1), (h / sheet::TILE_H).max(1));
    let inv = 1.0 / (sx * sy) as f64;
    let mut rgb = vec![[0u8; 3]; sheet::TILE_W * sheet::TILE_H];
    for ty in 0..sheet::TILE_H {
        for tx in 0..sheet::TILE_W {
            let mut acc = [0.0; 3];
            for dy in 0..sy {
                for dx in 0..sx {
                    let (x, y) = ((tx * sx + dx).min(w - 1), (ty * sy + dy).min(h - 1));
                    let c = colour::display_rgb(
                        f64::from(planar.y[y * w + x]),
                        f64::from(planar.cb[y * (w / 2) + x / 2]),
                        f64::from(planar.cr[y * (w / 2) + x / 2]),
                    );
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                }
            }
            rgb[ty * sheet::TILE_W + tx] =
                acc.map(|v| ((v * inv).clamp(0.0, 1.0) * 255.0).round() as u8);
        }
    }
    sheet::Tile { rgb }
}

/// Renders a built clip into `out`: `clip.json`, `truth.jsonl`,
/// `summary.json`, `clip.mov`; returns the result and the sheet tiles.
pub fn render_clip(
    b: &Built,
    out: &Path,
    threads: usize,
    fileio_check: bool,
    extra: &Value,
    want_tiles: bool,
    log: &mut dyn Write,
) -> Result<(ClipResult, Vec<Option<sheet::Tile>>), String> {
    let t_start = Instant::now();
    let spec = &b.spec;
    let raster = spec.raster;
    let scene = Scene::new(&b.park, spec, &b.light);
    let window = Window::full(raster);
    let io = |e: std::io::Error, what: &str| format!("{what}: {e}");
    prepare_dir(out)?;
    write_json(&out.join("clip.json"), &clip_json(b, extra))?;
    let mov_path = out.join("clip.mov");
    let mut writer = mov::MovWriter::create(&mov_path, raster.width, raster.height)
        .map_err(|e| io(e, "clip.mov"))?;
    let mut truth_file = std::io::BufWriter::new(
        std::fs::File::create(out.join("truth.jsonl")).map_err(|e| io(e, "truth.jsonl"))?,
    );
    let frames = spec.frames;
    let mut extras = FrameExtras {
        cam0: spec.camera_at(0.0),
        framing_cams: Vec::new(),
        batter: 0,
    };
    if let Some(track) = spec.opcam.as_deref() {
        extras.framing_cams = track
            .nominal
            .iter()
            .filter_map(|f| track.camera_at_framing(f, &spec.mount, &spec.optics))
            .collect();
    }
    let sheet_frames = sheet::select_frames(frames);
    let mut tiles: Vec<Option<sheet::Tile>> = vec![None; sheet::TILES];
    let mut hashes = Vec::with_capacity(frames as usize);
    let mut reprojection = Result2::default();
    let mut drift = Vec::with_capacity(frames as usize);
    let mut v210 = Vec::new();
    let mut render_s = 0.0;
    for n in 0..frames {
        let t0 = Instant::now();
        let full = render::render_frame(&scene, n, Shading::Full, window, threads)?;
        let planar = colour::to_planar(
            &full.rgb,
            raster.width,
            raster.height,
            Some((spec.seed, n, &spec.noise)),
        );
        render_s += t0.elapsed().as_secs_f64();
        let hash = planar.fnv1a64();
        hashes.push(hash);
        colour::pack_v210(&planar, &mut v210);
        writer.write_frame(&v210).map_err(|e| io(e, "clip.mov"))?;
        let (clean, mut m, clean_hash) = measure_clean(b, &scene, n, threads)?;
        m.note_frame(n);
        reprojection.merge(&m);
        let t = frame_time_s(n);
        let cam = spec.camera_at(t).ok_or("frame camera unavailable")?;
        if let Some(track) = spec.opcam.as_deref() {
            extras.batter = track.segs.get(track.seg_at(t)).map_or(0, |s| s.batter);
        }
        let (line, game, hold, share) =
            frame_line(b, n, &cam, [hash, clean_hash], &clean, &full, &extras);
        drift.push((game, hold, share));
        serde_json::to_writer(&mut truth_file, &line).map_err(|e| format!("truth.jsonl: {e}"))?;
        truth_file
            .write_all(b"\n")
            .map_err(|e| io(e, "truth.jsonl"))?;
        if want_tiles
            && let Some(slot) = sheet_frames.iter().position(|&f| f == n)
            && tiles[slot].is_none()
        {
            tiles[slot] = Some(tile(&planar));
        }
        if n % 30 == 29 || n + 1 == frames {
            let _ = writeln!(
                log,
                "synth ballpark: {} frame {}/{} K={} reprojection max ground {:.4} plane {:.4} px (n={}/{}) {:.1} s",
                out.display(),
                n + 1,
                frames,
                full.subframes,
                reprojection.ground.error_px.max,
                reprojection.plane.error_px.max,
                reprojection.ground.error_px.count,
                reprojection.plane.error_px.count,
                t_start.elapsed().as_secs_f64()
            );
        }
    }
    truth_file.flush().map_err(|e| io(e, "truth.jsonl"))?;
    let mov_bytes = writer.finish().map_err(|e| io(e, "clip.mov"))?;
    let (probe, decode) = if fileio_check {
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
            u64::from(frames),
            u64::from(raster.width),
            u64::from(raster.height),
        )
    });
    let decode_problems = decode
        .as_ref()
        .map_or_else(Vec::new, |d| d.problems(u64::from(frames)));
    let result = ClipResult {
        frames,
        reprojection,
        fileio_run: fileio_check,
        probe_problems,
        decode_problems,
        mov_bytes,
        total_s: t_start.elapsed().as_secs_f64(),
        render_s,
        drift,
    };
    let fileio_json = match (&probe, &decode) {
        (Some(p), Some(d)) => json!({
            "status": if result.probe_problems.is_empty() && result.decode_problems.is_empty() { "PASS" } else { "FAIL" },
            "values": fileio::values_line(p, d, u64::from(frames)),
            "ffprobe_problems": result.probe_problems,
            "decode_problems": result.decode_problems,
        }),
        _ => json!({ "status": "NOT RUN", "reason": fileio::NOT_RUN_REASON }),
    };
    let game_drift: Vec<f64> = result.drift.iter().filter(|d| d.0).map(|d| d.2).collect();
    write_json(
        &out.join("summary.json"),
        &json!({
            "format": "notele-synth-ballpark-summary",
            "label": LABEL,
            "seed": b.recipe.seed,
            "frames": frames,
            "raster": { "width": raster.width, "height": raster.height },
            "pass": result.passes(),
            "reprojection": result.reprojection.to_json(),
            "fileio": fileio_json,
            "clip_mov_bytes": mov_bytes,
            "generated_drift": {
                "game_frames": game_drift.len(),
                "mean_shadow_changed_share": if game_drift.is_empty() { Value::Null } else { json!(game_drift.iter().sum::<f64>() / game_drift.len() as f64) },
            },
            "timing": {
                "note": "timings vary between runs; every other file is deterministic",
                "total_s": result.total_s,
                "render_s": result.render_s,
                "fps": f64::from(frames) / result.total_s.max(1e-9),
            },
        }),
    )?;
    let rp = &result.reprojection;
    let _ = writeln!(
        log,
        "synth ballpark: {}: {} frames {}x{}, reprojection ground n={} max={:.5} px, plane n={} max={:.5} px (pad frames {}, without a plane sample {}, pad markings off the raster {}), T-FILEIO {}, {:.1} s ({:.2} fps), clip.mov {} bytes; {}",
        out.display(),
        frames,
        raster.width,
        raster.height,
        rp.ground.error_px.count,
        rp.ground.error_px.max,
        rp.plane.error_px.count,
        rp.plane.error_px.max,
        rp.pad_frames,
        rp.pad_frames_without_plane_sample,
        rp.pad_frames_plane_off_raster,
        if !result.fileio_run {
            "NOT RUN"
        } else if result.probe_problems.is_empty() && result.decode_problems.is_empty() {
            "PASS"
        } else {
            "FAIL"
        },
        result.total_s,
        f64::from(frames) / result.total_s.max(1e-9),
        mov_bytes,
        if result.passes() { "PASS" } else { "FAIL" }
    );
    for p in result.probe_problems.iter().chain(&result.decode_problems) {
        let _ = writeln!(log, "synth ballpark: T-FILEIO: {p}");
    }
    Ok((result, tiles))
}

/// The CF head's distance and height, for logs.
pub fn head_summary(b: &Built) -> String {
    let c = b.spec.mount.rotation_centre;
    format!(
        "head ({:.1}, {:.1}, {:.1}) m = {:.0} ft from the plate",
        c.x,
        c.y,
        c.z,
        (c.x.hypot(c.y)) / FT
    )
}

/// The default motion model (`data/motion/cf-operated.toml`).
pub fn default_model() -> Result<OpcamModel, String> {
    OpcamModel::default_model()
}
