//! The ballpark's light (card MB-03a; docs/ACCEPTANCE.md §11.1, the
//! lighting-drift axis): sun and sky by day, light towers by night, the
//! dusk with the towers switched on in one step, and cloud steps.
//!
//! - **Sun.** A fixed solar model (latitude 34 degrees, declination +8
//!   degrees): the venue's start time and park orientation give the sun's
//!   direction in the field frame at every game time, its azimuth moving
//!   about 15 degrees an hour and its elevation falling through an
//!   afternoon. Direct light is `sun_rgb * n.s` times the share of the
//!   sun's 0.53 degree disc each caster leaves visible (hard shadows with a
//!   penumbra, [`visibility`]).
//! - **Sky.** Ambient by face orientation (`0.55 + 0.45 n_z`); after
//!   sunset it falls linearly over `lighting.dusk_min` to a floor.
//! - **Towers.** Point lights at the tower heads with `1 / d^2` falloff and
//!   `n.l`, normalised so a level surface at the plate reads one; cooler
//!   than the sun; no shadows from towers (a stated choice, D-entry).
//! - **Cloud.** The direct sun scaled by `2^(-stops)` over
//!   `lighting.cloud_step_s` (a raised cosine), covered or uncovered.
//!
//! **Game time is compressed.** A clip's light timeline ([`Timeline`]) maps
//! clip time to game time since the references: piecewise `g0 + (t - t0)`,
//! jumping only at segment boundaries the generator places while the
//! camera moves. Everything is a pure function of the venue, the timeline
//! and the point.

use super::park::{Caster, Park};
use super::venue::{LightKind, Venue};
use notele_core::geometry::{FieldPoint, FieldVector};
use serde_json::{Value, json};

/// The fixed solar model.
pub const LATITUDE_DEG: f64 = 34.0;
pub const DECLINATION_DEG: f64 = 8.0;
/// The sun's angular radius (0.53 degree disc).
pub const SUN_RADIUS_RAD: f64 = 0.53 / 2.0 * std::f64::consts::PI / 180.0;
/// Direct and ambient weights: a level surface in full sun at 45 degrees
/// reads about one.
pub const K_SUN: f64 = 0.92;
pub const K_SKY: f64 = 0.35;
/// Sky floor after the dusk (relative), and the towers' level at the plate.
pub const SKY_NIGHT: f64 = 0.10;
pub const TOWER_LEVEL: f64 = 0.95;
const SUN_NOON: [f64; 3] = [1.0, 0.97, 0.92];
const SUN_LOW: [f64; 3] = [1.0, 0.70, 0.45];
const SKY_DAY: [f64; 3] = [0.82, 0.90, 1.0];
const SKY_DUSK: [f64; 3] = [0.55, 0.62, 0.95];
/// Tower light: cooler than the sun.
pub const TOWER_RGB: [f64; 3] = [0.90, 0.97, 1.08];

fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

/// The sun at a local solar time: `(elevation, compass azimuth)` degrees.
pub fn solar(hour: f64) -> (f64, f64) {
    let (phi, dec) = (LATITUDE_DEG.to_radians(), DECLINATION_DEG.to_radians());
    let h = ((hour - 12.0) * 15.0).to_radians();
    let sin_el = phi.sin() * dec.sin() + phi.cos() * dec.cos() * h.cos();
    let el = sin_el.clamp(-1.0, 1.0).asin();
    // Azimuth from north, clockwise.
    let y = -h.sin() * dec.cos();
    let x = dec.sin() * phi.cos() - dec.cos() * phi.sin() * h.cos();
    let az = y.atan2(x).to_degrees().rem_euclid(360.0);
    (el.to_degrees(), az)
}

/// The solar time the sun sets (elevation 0) after `start`, hours.
pub fn sunset_hour() -> f64 {
    let (phi, dec) = (LATITUDE_DEG.to_radians(), DECLINATION_DEG.to_radians());
    let h0 = (-phi.tan() * dec.tan())
        .clamp(-1.0, 1.0)
        .acos()
        .to_degrees();
    12.0 + h0 / 15.0
}

/// The light schedule of a clip: the venue's kind, start and orientation,
/// and the dusk length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Schedule {
    pub kind: LightKind,
    pub start_solar_h: f64,
    pub orientation_deg: f64,
    pub dusk_min: f64,
    /// Whether the towers exist (they do at every venue).
    pub towers: bool,
}

impl Schedule {
    pub fn of(v: &Venue, dusk_min: f64) -> Schedule {
        Schedule {
            kind: v.light,
            start_solar_h: v.start_solar_h,
            orientation_deg: v.orientation_deg,
            dusk_min,
            towers: v.towers > 0,
        }
    }

    /// Game time of sunset, s (`None` when the sun does not set in the
    /// first 12 h, or is down from the start).
    pub fn sunset_s(&self) -> Option<f64> {
        let g = (sunset_hour() - self.start_solar_h) * 3600.0;
        (0.0..12.0 * 3600.0).contains(&g).then_some(g)
    }

    pub fn to_json(self) -> Value {
        json!({
            "kind": self.kind.as_str(),
            "start_solar_h": self.start_solar_h,
            "orientation_deg": self.orientation_deg,
            "dusk_min": self.dusk_min,
            "sunset_game_s": self.sunset_s(),
            "solar_model": format!("latitude {LATITUDE_DEG} deg, declination {DECLINATION_DEG} deg; field azimuth = compass azimuth - orientation (degrees from +x toward +y)"),
        })
    }
}

/// The light at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    pub game_s: f64,
    /// Unit vector toward the sun (field frame).
    pub sun_dir: [f64; 3],
    pub sun_el_deg: f64,
    pub sun_az_deg: f64,
    /// Direct sun above the horizon, 0..1 (cloud not included).
    pub sun_level: f64,
    pub sun_rgb: [f64; 3],
    pub sky_level: f64,
    pub sky_rgb: [f64; 3],
    pub towers_on: bool,
    pub tower_level: f64,
    /// The cloud's factor on the direct sun.
    pub cloud: f64,
    pub label: &'static str,
}

impl State {
    pub fn to_json(self, since_refs_s: f64) -> Value {
        json!({
            "game_time_s": self.game_s,
            "time_since_references_s": since_refs_s,
            "sun_azimuth_deg": self.sun_az_deg,
            "sun_elevation_deg": self.sun_el_deg,
            "sun_level": self.sun_level,
            "sky_level": self.sky_level,
            "towers_on": self.towers_on,
            "tower_level": self.tower_level,
            "cloud_factor": self.cloud,
            "label": self.label,
        })
    }
}

/// The schedule's light at game time `g` s with cloud factor `cloud`.
pub fn state_at(s: &Schedule, g: f64, cloud: f64) -> State {
    let hour = s.start_solar_h + g / 3600.0;
    let (mut el, az) = solar(hour);
    if s.kind == LightKind::Night {
        el = el.min(-12.0);
    }
    let az_f = (az - s.orientation_deg).to_radians();
    let elr = el.to_radians();
    let sun_dir = [elr.cos() * az_f.cos(), elr.cos() * az_f.sin(), elr.sin()];
    let sun_level = if s.kind == LightKind::Night {
        0.0
    } else {
        smoothstep(el / 6.0)
    };
    let sun_rgb = lerp3(SUN_LOW, SUN_NOON, smoothstep(el / 30.0));
    let after = s.sunset_s().map_or(f64::NEG_INFINITY, |ss| g - ss);
    let dusk_s = (s.dusk_min * 60.0).max(1.0);
    let (sky_level, towers_on, label) = match s.kind {
        LightKind::Night => (SKY_NIGHT, s.towers, "night"),
        LightKind::Day if after < 0.0 => (0.75 + 0.25 * smoothstep(el / 25.0), false, "day"),
        LightKind::Day | LightKind::DayToDusk => {
            if after < 0.0 {
                (0.75 + 0.25 * smoothstep(el / 25.0), false, "day")
            } else if after < dusk_s {
                (0.75 + (SKY_NIGHT - 0.75) * (after / dusk_s), false, "dusk")
            } else {
                (SKY_NIGHT, s.towers, "dusk, towers on")
            }
        }
    };
    let sky_rgb = lerp3(
        SKY_DUSK,
        SKY_DAY,
        ((sky_level - SKY_NIGHT) / (0.75 - SKY_NIGHT)).clamp(0.0, 1.0),
    );
    State {
        game_s: g,
        sun_dir,
        sun_el_deg: el,
        sun_az_deg: az_f.to_degrees(),
        sun_level,
        sun_rgb,
        sky_level,
        sky_rgb,
        towers_on,
        tower_level: if towers_on { 1.0 } else { 0.0 },
        cloud,
        label,
    }
}

/// A cloud step: from clip time `t0_s`, over `dur_s`, the direct sun goes
/// from `from` to `to` (factors).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CloudStep {
    pub t0_s: f64,
    pub dur_s: f64,
    pub from: f64,
    pub to: f64,
}

/// A clip's light timeline: segments of game time, cloud steps, chalk wear.
#[derive(Clone, Debug, PartialEq)]
pub struct Timeline {
    pub schedule: Schedule,
    /// `(t0 clip s, game s at t0, pre-game)`, ascending: from `t0` on, game
    /// time is `g0 + (t - t0)`.
    pub segments: Vec<(f64, f64, bool)>,
    pub clouds: Vec<CloudStep>,
    /// Box-chalk wear per segment index (0 fresh), or a ramp `(t0, t1, w0,
    /// w1)` over clip time when set.
    pub wear: Vec<f64>,
    pub wear_ramp: Option<(f64, f64, f64, f64)>,
    /// The negative control: the light frozen at the references' state.
    pub frozen: bool,
    /// A towers-on step forced at a game time (GATEOFF), s.
    pub towers_on_at_s: Option<f64>,
}

impl Timeline {
    /// One segment: the whole clip at game time `g0` (+ clip time).
    pub fn steady(schedule: Schedule, g0: f64, pregame: bool, wear: f64) -> Timeline {
        Timeline {
            schedule,
            segments: vec![(0.0, g0, pregame)],
            clouds: Vec::new(),
            wear: vec![wear],
            wear_ramp: None,
            frozen: false,
            towers_on_at_s: None,
        }
    }

    pub fn segment_at(&self, t: f64) -> usize {
        self.segments.iter().rposition(|s| t >= s.0).unwrap_or(0)
    }

    /// Game time at clip time `t`, s.
    pub fn game_s(&self, t: f64) -> f64 {
        if self.frozen {
            return self.segments.first().map_or(0.0, |s| s.1);
        }
        let s = self.segments[self
            .segment_at(t)
            .min(self.segments.len().saturating_sub(1))];
        s.1 + (t - s.0)
    }

    pub fn pregame(&self, t: f64) -> bool {
        self.segments.get(self.segment_at(t)).is_some_and(|s| s.2)
    }

    pub fn cloud(&self, t: f64) -> f64 {
        if self.frozen {
            return 1.0;
        }
        let mut c = 1.0;
        for s in &self.clouds {
            if t >= s.t0_s {
                let x = ((t - s.t0_s) / s.dur_s.max(1e-9)).clamp(0.0, 1.0);
                c = s.from + (s.to - s.from) * 0.5 * (1.0 - (std::f64::consts::PI * x).cos());
            }
        }
        c
    }

    pub fn wear(&self, t: f64) -> f64 {
        if let Some((t0, t1, w0, w1)) = self.wear_ramp {
            let x = ((t - t0) / (t1 - t0).max(1e-9)).clamp(0.0, 1.0);
            return w0 + (w1 - w0) * x;
        }
        self.wear.get(self.segment_at(t)).copied().unwrap_or(0.0)
    }

    /// The light at clip time `t`.
    pub fn state(&self, t: f64) -> State {
        let mut s = state_at(&self.schedule, self.game_s(t), self.cloud(t));
        if let Some(on) = self.towers_on_at_s
            && !self.frozen
            && s.game_s >= on
            && !s.towers_on
        {
            s.towers_on = true;
            s.tower_level = 1.0;
            s.label = "dusk, towers on";
        }
        s
    }

    /// The references' light (game time 0, no cloud).
    pub fn reference_state(&self) -> State {
        state_at(&self.schedule, 0.0, 1.0)
    }

    pub fn to_json(&self) -> Value {
        json!({
            "schedule": self.schedule.to_json(),
            "segments": self.segments.iter().map(|s| json!({ "t0_s": s.0, "game_s_at_t0": s.1, "pregame": s.2 })).collect::<Vec<_>>(),
            "clouds": self.clouds.iter().map(|c| json!({ "t0_s": c.t0_s, "duration_s": c.dur_s, "from": c.from, "to": c.to })).collect::<Vec<_>>(),
            "box_chalk_wear": self.wear,
            "box_chalk_wear_ramp": self.wear_ramp.map(|(a, b, c, d)| json!({ "t0_s": a, "t1_s": b, "from": c, "to": d })),
            "frozen_at_references": self.frozen,
            "towers_on_at_game_s": self.towers_on_at_s,
            "rule": "game time jumps only at segment boundaries, which the generator places inside camera moves (reframes, excursions), never inside a hold or a delivery; game time advances at the clip's rate inside a segment",
        })
    }
}

/// The share of the sun's disc a box caster leaves visible from `p` toward
/// `s`: 1 clear, 0 fully shadowed. The ray `p + t s` is tested against the
/// box grown by `delta` (its slab intervals are linear in `delta`); the
/// critical growth `delta*` where it starts to hit, against the penumbra's
/// half width `rho * t` at the caster, gives a smoothstep.
pub fn caster_visibility(c: &Caster, p: [f64; 3], s: [f64; 3]) -> f64 {
    // Into the box frame.
    let (sn, cs) = c.yaw_rad.sin_cos();
    let rel = [p[0] - c.centre[0], p[1] - c.centre[1], p[2] - c.centre[2]];
    let o = [
        cs * rel[0] + sn * rel[1],
        -sn * rel[0] + cs * rel[1],
        rel[2],
    ];
    let d = [cs * s[0] + sn * s[1], -sn * s[0] + cs * s[1], s[2]];
    // Cheap reject: the ray's distance from the centre against the box's
    // bounding sphere plus a penumbra allowance.
    let r = (c.half[0] * c.half[0] + c.half[1] * c.half[1] + c.half[2] * c.half[2]).sqrt();
    let along = -(o[0] * d[0] + o[1] * d[1] + o[2] * d[2]);
    let closest = [
        o[0] + along * d[0],
        o[1] + along * d[1],
        o[2] + along * d[2],
    ];
    let dist2 = closest[0] * closest[0] + closest[1] * closest[1] + closest[2] * closest[2];
    let tmax = along + r;
    if tmax <= 0.0 {
        return 1.0;
    }
    let allow = r + SUN_RADIUS_RAD * tmax.max(0.0) + 1e-6;
    if dist2 > allow * allow {
        return 1.0;
    }
    // t_near_i(delta) = a_i - delta / |d_i|, t_far_i(delta) = b_i + delta / |d_i|.
    let mut delta: f64 = f64::NEG_INFINITY;
    let mut a = [0.0; 3];
    let mut b = [0.0; 3];
    let mut inv = [0.0; 3];
    let mut moving = [false; 3];
    for i in 0..3 {
        if d[i].abs() < 1e-12 {
            // Parallel: inside the grown slab iff |o| <= half + delta.
            delta = delta.max(o[i].abs() - c.half[i]);
        } else {
            let (lo, hi) = ((-c.half[i] - o[i]) / d[i], (c.half[i] - o[i]) / d[i]);
            a[i] = lo.min(hi);
            b[i] = lo.max(hi);
            inv[i] = 1.0 / d[i].abs();
            moving[i] = true;
        }
    }
    for i in 0..3 {
        if !moving[i] {
            continue;
        }
        // In front of p: t_far_i(delta) >= 0.
        delta = delta.max(-b[i] / inv[i]);
        for j in 0..3 {
            if moving[j] && i != j {
                delta = delta.max((a[i] - b[j]) / (inv[i] + inv[j]));
            }
        }
    }
    if !delta.is_finite() {
        return 1.0;
    }
    // Distance to the caster at the critical growth.
    let mut t = 0.0_f64;
    for i in 0..3 {
        if moving[i] {
            t = t.max(a[i] - delta * inv[i]);
        }
    }
    let w = SUN_RADIUS_RAD * t.max(0.0) + 1e-4;
    smoothstep(0.5 + 0.5 * delta / w)
}

/// The sun's visibility at `p`: the product over the park's casters.
pub fn visibility(park: &Park, p: [f64; 3], s: [f64; 3]) -> f64 {
    let mut v = 1.0;
    for c in &park.casters {
        v *= caster_visibility(c, p, s);
        if v <= 0.0 {
            return 0.0;
        }
    }
    v
}

/// The direct-sun visibility of a surface point with visible normal `n`
/// under `st` (the disc share, times `n.s > 0`, times the sun's level; no
/// cloud): what [`changed`] compares.
pub fn direct(park: &Park, st: &State, p: FieldPoint, n: FieldVector) -> f64 {
    if st.sun_level <= 0.0 {
        return 0.0;
    }
    let s = st.sun_dir;
    let ndots = n.x * s[0] + n.y * s[1] + n.z * s[2];
    if ndots <= 0.0 {
        return 0.0;
    }
    let lift = 1e-4;
    let q = [p.x + n.x * lift, p.y + n.y * lift, p.z + n.z * lift];
    st.sun_level * visibility(park, q, s)
}

/// Whether a surface point's light changed between two states by the
/// generated drift measure: its direct-sun visibility differs by more than
/// 0.5, or the towers' state differs.
pub fn changed(park: &Park, a: &State, b: &State, p: FieldPoint, n: FieldVector) -> bool {
    a.towers_on != b.towers_on || (direct(park, a, p, n) - direct(park, b, p, n)).abs() > 0.5
}

/// The towers' normaliser of a park: `TOWER_LEVEL` over the summed `n.l /
/// d^2` of a level point at the plate.
pub fn tower_norm(park: &Park) -> f64 {
    let p = [0.2, 0.0, 0.0];
    let mut sum = 0.0;
    for t in &park.towers {
        let l = [t[0] - p[0], t[1] - p[1], t[2] - p[2]];
        let d2 = l[0] * l[0] + l[1] * l[1] + l[2] * l[2];
        sum += (l[2] / d2.sqrt()) / d2;
    }
    if sum > 0.0 { TOWER_LEVEL / sum } else { 0.0 }
}

/// The light's R'G'B' factor at a surface point with normal `n` and sun
/// visibility `vis` (the shading of the full pass).
pub fn factor(
    park: &Park,
    st: &State,
    norm: f64,
    p: FieldPoint,
    n: FieldVector,
    vis: f64,
) -> [f64; 3] {
    let s = st.sun_dir;
    let ndots = (n.x * s[0] + n.y * s[1] + n.z * s[2]).max(0.0);
    let direct = K_SUN * st.sun_level * st.cloud * vis * ndots;
    let sky = K_SKY * st.sky_level * (0.55 + 0.45 * n.z);
    let mut towers = 0.0;
    if st.towers_on {
        for t in &park.towers {
            let l = [t[0] - p.x, t[1] - p.y, t[2] - p.z];
            let d2 = l[0] * l[0] + l[1] * l[1] + l[2] * l[2];
            let ndl = (n.x * l[0] + n.y * l[1] + n.z * l[2]) / d2.sqrt();
            if ndl > 0.0 {
                towers += ndl / d2;
            }
        }
        towers *= norm * st.tower_level;
    }
    let mut out = [0.0; 3];
    for (k, o) in out.iter_mut().enumerate() {
        *o = direct * st.sun_rgb[k] + sky * st.sky_rgb[k] + towers * TOWER_RGB[k];
    }
    out
}
