//! The court floor of the synthetic generator (card M2-11; docs/PLAN.md
//! M2-11; docs/SPEC.md §9.2, §10.4; docs/DECISIONS.md D-038).
//!
//! A hardwood floor instead of turf: strips with grain, per-strip and
//! per-board tone and joints; painted regions found from the markings by
//! geometry alone (the lane between a short transverse line and the end
//! line, the disc of a full circle at the frame origin, the area between an
//! arc and the end line that two straights close), generated logo shapes;
//! lines in light, dark and coloured paint; indoor lighting from several
//! overhead sources with gentle falloff and no hard shadows; and **gloss**:
//! mirrored, darkened and blurred reflections of the players and of the
//! lights on the floor. Reflections lie under the finish, so the ground-truth
//! matte counts them as floor; a separate reflection mask records them.
//!
//! Nothing here names a sport. The region rules work on any field model
//! (a turf field has no full circle at the origin and no short transverse
//! line with two longitudinal stripes to the end line, so it gets no court
//! fills); the floor kind comes from the command line or the preset table.
//! Every value is a fixed function of the seed, the field dimensions and
//! the options, through the generator's RNG and counter hash (D-022 e).

use super::coverage::{FieldDims, Xy, disc_polygon, signed_area, transverse_lines};
use super::hash::{self, Stream};
use notele_core::conformance::SplitMix64;
use notele_core::field::{FieldModel, Marking, MarkingClass, MarkingGeometry};
use notele_core::geometry::{FieldPoint, FieldVector};

/// `--floor turf|hardwood`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FloorKind {
    /// Grass: the football look (D-022, D4.4).
    Turf,
    /// A maple court under a clear finish (this module).
    Hardwood,
}

impl FloorKind {
    pub fn parse(s: &str) -> Option<FloorKind> {
        match s {
            "turf" => Some(FloorKind::Turf),
            "hardwood" => Some(FloorKind::Hardwood),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FloorKind::Turf => "turf",
            FloorKind::Hardwood => "hardwood",
        }
    }
}

/// The default gloss of a hardwood floor (`--gloss` not given).
pub const DEFAULT_GLOSS: f64 = 0.3;

/// Hardwood shading parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct HardwoodSpec {
    /// Gamma-encoded R'G'B' of the finished maple.
    pub base_rgb: [f64; 3],
    /// Strips run along `x`; this is their width across `y`.
    pub strip_width_m: f64,
    /// Nominal board length along a strip; each strip's boards are shifted
    /// by a hashed phase.
    pub board_pitch_m: f64,
    /// Brightness variation per strip, peak.
    pub strip_tone_amp: f64,
    /// Brightness variation per board, peak.
    pub board_tone_amp: f64,
    /// Grain: value noise stretched along the strip, per octave
    /// `(wavelength along, wavelength across)`, fading below two pixel
    /// footprints like the turf texture.
    pub grain_amp: f64,
    pub grain_wavelengths_m: Vec<(f64, f64)>,
    /// Dark joint between strips and boards: half-width and darkening.
    pub joint_half_width_m: f64,
    pub joint_darkening: f64,
    /// Low-frequency finish wear.
    pub wear_amp: f64,
    pub wear_wavelength_m: f64,
}

/// One overhead light: a disc source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightSpec {
    pub centre: FieldPoint,
    pub radius_m: f64,
    pub rgb: [f64; 3],
}

/// Indoor lighting: several overhead sources, Lambert falloff, no hard
/// shadows.
#[derive(Clone, Debug, PartialEq)]
pub struct LightingSpec {
    pub lights: Vec<LightSpec>,
    /// Floor brightness is `ambient + (1 - ambient) * direct / direct_max`,
    /// where `direct = Σ h³ / (d² + h²)^(3/2)` over the lights (Lambert
    /// cosine over the inverse square, 1 right under a light) and
    /// `direct_max` is its maximum over the court.
    pub ambient: f64,
    pub direct_max: f64,
}

/// Gloss: the finish as a glossy mirror.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlossSpec {
    /// Reflectance at grazing incidence, 0 (matte) to 1 (a mirror).
    pub gloss: f64,
    /// Schlick weight: `w = gloss * (f0 + (1 - f0) * (1 - cos θ)^5)`, θ the
    /// angle between the view ray and the floor normal.
    pub fresnel_f0: f64,
    /// Blur of a reflected player: each sample tests the mirrored ray
    /// against the player shifted by a Gaussian offset of this sigma, metres.
    pub blur_m: f64,
    /// Gain of a light's highlight at its centre (before the Schlick weight).
    pub light_gain: f64,
}

/// The court's paint colours (gamma-encoded R'G'B').
#[derive(Clone, Debug, PartialEq)]
pub struct CourtPaint {
    pub lane_rgb: [f64; 3],
    pub centre_rgb: [f64; 3],
    /// `None`: the three-point area stays bare wood.
    pub three_point_rgb: Option<[f64; 3]>,
    /// Lines that are neither boundary lines nor arcs.
    pub line_rgb: [f64; 3],
    /// The outermost lines of the layout (end lines, sidelines).
    pub boundary_rgb: [f64; 3],
    pub arc_rgb: [f64; 3],
}

/// Everything the court floor adds to a shot.
#[derive(Clone, Debug, PartialEq)]
pub struct CourtSpec {
    pub hardwood: HardwoodSpec,
    pub lighting: LightingSpec,
    pub gloss: GlossSpec,
    pub paint: CourtPaint,
}

/// Team-like paint colours (no team's actual colours; generic solids).
pub const TEAM_PALETTE: [[f64; 3]; 8] = [
    [0.45, 0.08, 0.10],
    [0.08, 0.14, 0.42],
    [0.05, 0.28, 0.16],
    [0.10, 0.10, 0.12],
    [0.55, 0.32, 0.08],
    [0.00, 0.33, 0.50],
    [0.42, 0.12, 0.45],
    [0.78, 0.52, 0.08],
];

const LINE_LIGHT: [f64; 3] = [0.95, 0.95, 0.93];
const LINE_DARK: [f64; 3] = [0.08, 0.08, 0.10];

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl CourtSpec {
    /// Draws the court from the shot's RNG: the floor, the lights over and
    /// around the court, the gloss and the paint palette. `gloss` is the
    /// command-line level.
    pub fn generate(rng: &mut SplitMix64, dims: FieldDims, gloss: f64) -> CourtSpec {
        let hl = dims.half_length_m;
        let hw = dims.half_width_m;

        let tint = rng.range(-0.03, 0.03);
        let hardwood = HardwoodSpec {
            base_rgb: [0.80 + tint, 0.64, 0.44 - tint],
            strip_width_m: rng.range(0.055, 0.065),
            board_pitch_m: rng.range(1.0, 1.4),
            strip_tone_amp: 0.03,
            board_tone_amp: rng.range(0.05, 0.09),
            grain_amp: 0.035,
            grain_wavelengths_m: vec![(0.6, 0.03), (0.25, 0.012)],
            joint_half_width_m: 0.0012,
            joint_darkening: 0.12,
            wear_amp: 0.025,
            wear_wavelength_m: 4.0,
        };

        // Lights: two rows of four over the court, four more over the
        // surround, each jittered, at 9 to 14 m.
        let height = rng.range(9.0, 12.0);
        let mut lights = Vec::with_capacity(12);
        for row in [-0.55, 0.55] {
            for col in [-0.75, -0.25, 0.25, 0.75] {
                lights.push(LightSpec {
                    centre: FieldPoint::new(
                        col * hl + rng.range(-0.5, 0.5),
                        row * hw + rng.range(-0.5, 0.5),
                        height + rng.range(-0.3, 0.3),
                    ),
                    radius_m: rng.range(0.4, 0.7),
                    rgb: [1.0, 0.97, 0.92],
                });
            }
        }
        for (cx, cy) in [(-0.5, -1.8), (0.5, -1.8), (-0.5, 1.8), (0.5, 1.8)] {
            lights.push(LightSpec {
                centre: FieldPoint::new(
                    cx * hl + rng.range(-1.0, 1.0),
                    cy * hw + rng.range(-1.0, 1.0),
                    height + rng.range(1.5, 3.0),
                ),
                radius_m: rng.range(0.5, 0.8),
                rgb: [1.0, 0.97, 0.92],
            });
        }
        let mut lighting = LightingSpec {
            lights,
            ambient: 0.6,
            direct_max: 1.0,
        };
        // Normalise on a fine grid over the court (the factor is clamped to
        // 1 between grid points).
        let mut max = 0.0_f64;
        for i in 0..=96 {
            for j in 0..=48 {
                let c = Xy::new(
                    -hl + 2.0 * hl * f64::from(i) / 96.0,
                    -hw + 2.0 * hw * f64::from(j) / 48.0,
                );
                max = max.max(lighting.direct(c));
            }
        }
        lighting.direct_max = max.max(1e-9);

        let gloss = GlossSpec {
            gloss,
            fresnel_f0: 0.25,
            blur_m: rng.range(0.05, 0.12),
            light_gain: 1.0,
        };

        // Paint: two team colours, a third for accents.
        let a = (rng.next_u64() % 8) as usize;
        let b = (a + 1 + (rng.next_u64() % 7) as usize) % 8;
        let d = (a + 1 + (rng.next_u64() % 7) as usize) % 8;
        let three_point_rgb = match rng.next_u64() % 3 {
            0 => None,
            1 => Some([
                hardwood.base_rgb[0] * 0.80,
                hardwood.base_rgb[1] * 0.78,
                hardwood.base_rgb[2] * 0.76,
            ]),
            _ => Some(lerp3(TEAM_PALETTE[b], [1.0, 1.0, 1.0], 0.55)),
        };
        let boundary_rgb = match rng.next_u64() % 3 {
            0 => LINE_LIGHT,
            1 => LINE_DARK,
            _ => TEAM_PALETTE[d],
        };
        let arc_rgb = if rng.unit() < 0.5 {
            LINE_LIGHT
        } else {
            TEAM_PALETTE[d]
        };
        let paint = CourtPaint {
            lane_rgb: TEAM_PALETTE[a],
            centre_rgb: TEAM_PALETTE[b],
            three_point_rgb,
            line_rgb: LINE_LIGHT,
            boundary_rgb,
            arc_rgb,
        };

        CourtSpec {
            hardwood,
            lighting,
            gloss,
            paint,
        }
    }

    /// The colours players' jerseys may take when they come from the floor
    /// paint (docs/PLAN.md M2-11: jerseys in floor-paint colours on some
    /// seeds).
    pub fn jersey_palette(&self, logo_rgbs: &[[f64; 3]]) -> Vec<[f64; 3]> {
        let p = &self.paint;
        let mut out = vec![p.lane_rgb, p.centre_rgb, p.boundary_rgb, p.arc_rgb];
        if let Some(c) = p.three_point_rgb {
            out.push(c);
        }
        out.extend_from_slice(logo_rgbs);
        out
    }
}

impl LightingSpec {
    /// `Σ h³ / (d² + h²)^(3/2)` over the lights at floor point `c`.
    pub fn direct(&self, c: Xy) -> f64 {
        self.lights
            .iter()
            .map(|l| {
                let h = l.centre.z.max(1e-3);
                let d2 = (c.x - l.centre.x).powi(2) + (c.y - l.centre.y).powi(2);
                h * h * h / (d2 + h * h).powf(1.5)
            })
            .sum()
    }

    /// Floor brightness factor at `c` (1 under the brightest light, never
    /// above).
    pub fn factor(&self, c: Xy) -> f64 {
        (self.ambient + (1.0 - self.ambient) * self.direct(c) / self.direct_max).min(1.0)
    }
}

impl GlossSpec {
    /// The reflection weight for a view ray meeting the floor with
    /// `cos_theta` between the ray and the normal.
    pub fn weight(&self, cos_theta: f64) -> f64 {
        let c = cos_theta.clamp(0.0, 1.0);
        self.gloss * (self.fresnel_f0 + (1.0 - self.fresnel_f0) * (1.0 - c).powi(5))
    }
}

/// The direction of `d` mirrored in the floor plane (`z` negated).
pub fn mirror(d: FieldVector) -> FieldVector {
    FieldVector::new(d.x, d.y, -d.z)
}

/// The lights' highlight along the mirrored ray from floor point `p` in
/// direction `m` (`m.z > 0`): the sum over the lights of a Gaussian in the
/// distance between the ray's crossing of the light's plane and the light,
/// sigma the light's radius widened by the blur over the mirror distance.
/// Returns `(intensity, rgb)` with `rgb` the intensity-weighted light colour.
pub fn light_highlight(court: &CourtSpec, p: FieldPoint, m: FieldVector) -> (f64, [f64; 3]) {
    if m.z <= 1e-9 {
        return (0.0, [0.0; 3]);
    }
    let mut total = 0.0;
    let mut rgb = [0.0; 3];
    for l in &court.lighting.lights {
        let h = l.centre.z - p.z;
        if h <= 0.0 {
            continue;
        }
        let t = h / m.z;
        let qx = p.x + t * m.x;
        let qy = p.y + t * m.y;
        let rho2 = (qx - l.centre.x).powi(2) + (qy - l.centre.y).powi(2);
        // Mirror distance from the floor point to the virtual light.
        let dist = t;
        let sigma = l.radius_m + court.gloss.blur_m * dist / 4.0;
        let g = (-rho2 / (2.0 * sigma * sigma)).exp();
        if g > 1e-6 {
            total += g;
            rgb[0] += g * l.rgb[0];
            rgb[1] += g * l.rgb[1];
            rgb[2] += g * l.rgb[2];
        }
    }
    if total > 0.0 {
        rgb = [rgb[0] / total, rgb[1] / total, rgb[2] / total];
    }
    (total * court.gloss.light_gain, rgb)
}

/// Hardwood colour at surface point `c` for a pixel footprint of
/// `footprint_m` (D-038 a): strips along `x` of `strip_width_m`, boards of
/// `board_pitch_m` with a hashed phase per strip, per-strip and per-board
/// tone, stretched grain that fades below two footprints, dark joints that
/// fade the same way, and low-frequency wear.
pub fn hardwood_colour(seed: u64, h: &HardwoodSpec, c: Xy, footprint_m: f64) -> [f64; 3] {
    let sw = h.strip_width_m.max(1e-3);
    let strip = (c.y / sw).floor();
    let strip_i = strip as i64;
    let phase = hash::unit(hash::hash(
        seed,
        Stream::HardwoodStrip as u64,
        &[strip_i, 0],
    ));
    let strip_tone = h.strip_tone_amp
        * (2.0
            * hash::unit(hash::hash(
                seed,
                Stream::HardwoodStrip as u64,
                &[strip_i, 1],
            ))
            - 1.0);
    let bp = h.board_pitch_m.max(1e-3);
    let along = c.x / bp + phase;
    let board = along.floor();
    let board_i = board as i64;
    let board_tone = h.board_tone_amp
        * (2.0
            * hash::unit(hash::hash(
                seed,
                Stream::HardwoodBoard as u64,
                &[strip_i, board_i],
            ))
            - 1.0);
    // Grain, per octave, stretched along the strip; the across coordinate
    // is taken within the strip so the pattern breaks at every strip.
    let mut grain = 0.0;
    for (i, (lx, ly)) in h.grain_wavelengths_m.iter().enumerate() {
        let atten = smoothstep((ly / footprint_m - 2.0) / 2.0);
        if atten <= 0.0 {
            continue;
        }
        let x = (c.x + phase * bp) / lx;
        let y = (c.y - strip * sw) / ly + strip * 7.0;
        grain += atten
            * h.grain_amp
            * 2.0
            * hash::value_noise(seed, Stream::HardwoodGrain as u64 + i as u64, x, y);
    }
    // Joints: distance to the nearest strip edge and board end.
    let dy = {
        let u = c.y - strip * sw;
        u.min(sw - u)
    };
    let dx = {
        let u = (along - board) * bp;
        u.min(bp - u)
    };
    let jw = h.joint_half_width_m;
    let joint_atten = smoothstep((2.0 * jw / footprint_m - 0.25) / 0.75);
    let joint = if joint_atten > 0.0 {
        let d = dy.min(dx);
        h.joint_darkening * joint_atten * (1.0 - smoothstep(d / (2.0 * jw)))
    } else {
        0.0
    };
    let wear = 2.0
        * h.wear_amp
        * hash::value_noise(
            seed,
            Stream::HardwoodWear as u64,
            c.x / h.wear_wavelength_m,
            c.y / h.wear_wavelength_m,
        );
    let f = (1.0 + strip_tone + board_tone + grain + wear) * (1.0 - joint);
    [h.base_rgb[0] * f, h.base_rgb[1] * f, h.base_rgb[2] * f]
}

/// The painted regions a field model implies (D-038 b), each a
/// counter-clockwise polygon in surface metres.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CourtRegions {
    /// Between an end line and the nearest shorter transverse line, closed
    /// by two longitudinal stripes (the lane), per end.
    pub lanes: Vec<Vec<Xy>>,
    /// Between a partial arc and the end line, closed by the two straights
    /// that run from the arc's ends to the end line (the three-point area),
    /// per end.
    pub three_point: Vec<Vec<Xy>>,
    /// The disc of the largest full circle centred on the frame origin.
    pub centre_disc: Option<(Xy, f64)>,
}

/// A `Line` stripe of the field model as a segment.
#[derive(Clone, Copy, Debug)]
struct Seg {
    a: Xy,
    b: Xy,
    width_m: f64,
}

fn line_segments(field: &FieldModel) -> Vec<Seg> {
    field
        .markings
        .iter()
        .filter(|m| m.class == MarkingClass::Line)
        .filter_map(|m| match &m.geometry {
            MarkingGeometry::Stripe { a, b, width_m } => Some(Seg {
                a: Xy::from_surface(*a),
                b: Xy::from_surface(*b),
                width_m: *width_m,
            }),
            _ => None,
        })
        .collect()
}

fn ccw(mut v: Vec<Xy>) -> Vec<Xy> {
    if signed_area(&v) < 0.0 {
        v.reverse();
    }
    v
}

/// Tolerance for two centre lines meeting, metres.
const MEET_TOL_M: f64 = 0.05;

/// The court's boundary (D-038 b): the end line's `|x|` and the sideline's
/// `|y|`, from the field model alone. The end line is the outermost
/// full-width transverse `Line` stripe that a longitudinal stripe runs to
/// (a restraining line further out meets nothing); the sideline is the
/// longitudinal stripe of largest `|y|` that runs to it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CourtFrame {
    pub end_x_m: f64,
    pub side_y_m: f64,
}

pub fn court_frame(field: &FieldModel) -> Option<CourtFrame> {
    let segs = line_segments(field);
    let trans = transverse_lines(field);
    let longitudinal: Vec<&Seg> = segs
        .iter()
        .filter(|s| (s.a.y - s.b.y).abs() < 1e-9)
        .collect();
    let reaches = |s: &Seg, x: f64, w: f64| {
        let (xa, xb) = (s.a.x.min(s.b.x), s.a.x.max(s.b.x));
        xa <= x + 0.5 * (w + s.width_m) + 0.02 && xb >= x - 0.5 * (w + s.width_m) - 0.02
    };
    let end = trans
        .iter()
        .filter(|t| longitudinal.iter().any(|s| reaches(s, t.x, t.width_m)))
        .max_by(|a, b| a.x.abs().total_cmp(&b.x.abs()))?;
    let side = longitudinal
        .iter()
        .filter(|s| reaches(s, end.x, end.width_m))
        .map(|s| s.a.y.abs())
        .fold(f64::NEG_INFINITY, f64::max);
    side.is_finite().then_some(CourtFrame {
        end_x_m: end.x.abs(),
        side_y_m: side,
    })
}

/// Finds the painted regions of a field model by geometry.
pub fn court_regions(field: &FieldModel) -> CourtRegions {
    let mut out = CourtRegions::default();
    let Some(frame) = court_frame(field) else {
        return out;
    };
    let segs = line_segments(field);
    let trans = transverse_lines(field);
    let full_span = trans.iter().map(|t| t.y1 - t.y0).fold(0.0, f64::max);

    // Centre disc: full arcs at the origin.
    for m in &field.markings {
        if let MarkingGeometry::Arc {
            centre,
            radius_m,
            sweep_rad,
            ..
        } = &m.geometry
            && *sweep_rad >= std::f64::consts::TAU - 1e-9
            && centre.x.abs() < 1e-6
            && centre.y.abs() < 1e-6
            && out.centre_disc.is_none_or(|(_, r)| *radius_m > r)
        {
            out.centre_disc = Some((Xy::new(0.0, 0.0), *radius_m));
        }
    }

    for side in [-1.0, 1.0] {
        let Some(end) = trans
            .iter()
            .find(|t| t.x * side > 0.0 && (t.x.abs() - frame.end_x_m).abs() < 1e-9)
        else {
            continue;
        };
        let near_end = |p: Xy, w: f64| (p.x - end.x).abs() <= 0.5 * (end.width_m + w) + 0.02;

        // The lane: the shorter transverse Line stripe nearest the end line,
        // with two longitudinal stripes from its ends to the end line.
        let short: Option<&Seg> = segs
            .iter()
            .filter(|s| (s.a.x - s.b.x).abs() < 1e-9 && s.a.x * side > 0.0)
            .filter(|s| s.a.x.abs() < end.x.abs() - MEET_TOL_M)
            .filter(|s| (s.b.y - s.a.y).abs() < 0.8 * full_span)
            .max_by(|a, b| a.a.x.abs().total_cmp(&b.a.x.abs()));
        if let Some(t) = short {
            let (y0, y1) = (t.a.y.min(t.b.y), t.a.y.max(t.b.y));
            // The longitudinal stripe that leaves this end of the short
            // line for the end line, and its centre `y`.
            let runs_to_end = |y: f64| -> Option<f64> {
                segs.iter().find_map(|s| {
                    let ok = (s.a.y - s.b.y).abs() < 1e-9
                        && (s.a.y - y).abs() <= 0.5 * (s.width_m + t.width_m) + 0.02
                        && {
                            let (xa, xb) =
                                (s.a.x.abs().min(s.b.x.abs()), s.a.x.abs().max(s.b.x.abs()));
                            s.a.x * side > 0.0
                                && xa <= t.a.x.abs() + MEET_TOL_M
                                && xb >= end.x.abs() - 0.5 * (end.width_m + s.width_m) - 0.02
                        };
                    ok.then_some(s.a.y)
                })
            };
            if let (Some(ly0), Some(ly1)) = (runs_to_end(y0), runs_to_end(y1)) {
                let (xa, xb) = (t.a.x, end.x);
                out.lanes.push(ccw(vec![
                    Xy::new(xa, ly0),
                    Xy::new(xb, ly0),
                    Xy::new(xb, ly1),
                    Xy::new(xa, ly1),
                ]));
            }
        }

        // The three-point area: a partial arc whose two ends each meet a
        // stripe that reaches the end line.
        for m in &field.markings {
            let MarkingGeometry::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                ..
            } = &m.geometry
            else {
                continue;
            };
            if m.class != MarkingClass::Line
                || *sweep_rad >= std::f64::consts::TAU - 1e-9
                || centre.x * side <= 0.0
            {
                continue;
            }
            let at = |ang: f64| {
                Xy::new(
                    centre.x + radius_m * ang.cos(),
                    centre.y + radius_m * ang.sin(),
                )
            };
            let e0 = at(*start_rad);
            let e1 = at(*start_rad + *sweep_rad);
            let far_end = |e: Xy| -> Option<Xy> {
                segs.iter().find_map(|s| {
                    let far = if dist(s.a, e) <= MEET_TOL_M {
                        s.b
                    } else if dist(s.b, e) <= MEET_TOL_M {
                        s.a
                    } else {
                        return None;
                    };
                    near_end(far, s.width_m).then_some(Xy::new(end.x, far.y))
                })
            };
            let (Some(p0), Some(p1)) = (far_end(e0), far_end(e1)) else {
                continue;
            };
            const STEPS: usize = 64;
            let mut poly = Vec::with_capacity(STEPS + 3);
            poly.push(p0);
            for k in 0..=STEPS {
                poly.push(at(*start_rad + *sweep_rad * k as f64 / STEPS as f64));
            }
            poly.push(p1);
            out.three_point.push(ccw(poly));
        }
    }
    out
}

fn dist(a: Xy, b: Xy) -> f64 {
    (a.x - b.x).hypot(a.y - b.y)
}

/// The colour a court paints a marking in (D-038 c): the boundary colour for
/// the end lines and sidelines of the court frame, the arc colour for arcs,
/// the line colour otherwise. `frame` is [`court_frame`]'s (`None`: no
/// boundary colour applies).
pub fn line_rgb(paint: &CourtPaint, m: &Marking, frame: Option<CourtFrame>) -> [f64; 3] {
    match &m.geometry {
        MarkingGeometry::Arc { .. } => paint.arc_rgb,
        MarkingGeometry::Stripe { a, b, .. } => {
            let boundary = frame.is_some_and(|f| {
                let tol = 1e-6;
                let transverse = (a.x - b.x).abs() < 1e-9 && (a.x.abs() - f.end_x_m).abs() < tol;
                let longitudinal = (a.y - b.y).abs() < 1e-9 && (a.y.abs() - f.side_y_m).abs() < tol;
                transverse || longitudinal
            });
            if boundary {
                paint.boundary_rgb
            } else {
                paint.line_rgb
            }
        }
        MarkingGeometry::Polygon { .. } => paint.line_rgb,
    }
}

/// The disc polygon of the centre circle fill.
pub fn centre_disc_polygon(centre: Xy, radius_m: f64) -> Vec<Xy> {
    disc_polygon(centre, radius_m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::coverage::point_in_polygon;
    use notele_core::field::SurfaceModel;
    use notele_core::sport::{LoadOptions, SportDefinition};

    fn court(preset: &str) -> (SportDefinition, FieldModel) {
        let root = crate::workspace::root().unwrap();
        let path = root.join("data/sports/basketball.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        let sport = SportDefinition::from_toml_str_with(
            &path.to_string_lossy(),
            &text,
            &LoadOptions::preset(preset),
        )
        .unwrap();
        let field = sport.field_model(SurfaceModel::Flat, 0);
        (sport, field)
    }

    fn football() -> FieldModel {
        let root = crate::workspace::root().unwrap();
        let path = root.join("data/sports/ncaa.toml");
        let text = std::fs::read_to_string(&path).unwrap();
        SportDefinition::from_toml_str(&path.to_string_lossy(), &text)
            .unwrap()
            .field_model(SurfaceModel::Flat, 0)
    }

    #[test]
    fn regions_of_every_court_preset() {
        for preset in ["ncaa", "nfhs", "nba"] {
            let (_, field) = court(preset);
            let frame = court_frame(&field).expect("court frame");
            // 94 ft (84 ft NFHS) by 50 ft to the inside of the 2 in lines:
            // centre lines 1 in outside the half dimensions.
            let half_len_ft = if preset == "nfhs" { 42.0 } else { 47.0 };
            assert!(
                (frame.end_x_m - (half_len_ft * 0.3048 + 0.0254)).abs() < 1e-9,
                "{preset}: {frame:?}"
            );
            assert!(
                (frame.side_y_m - (25.0 * 0.3048 + 0.0254)).abs() < 1e-9,
                "{preset}: {frame:?}"
            );
            let r = court_regions(&field);
            assert_eq!(r.lanes.len(), 2, "{preset}: lanes");
            assert_eq!(r.three_point.len(), 2, "{preset}: three-point areas");
            let (c, radius) = r.centre_disc.expect("centre disc");
            assert_eq!(c, Xy::new(0.0, 0.0));
            // The centre circle is 6 ft to the outside edge, 2 in wide.
            assert!(
                (radius - (1.8288 - 0.0254)).abs() < 1e-9,
                "{preset}: {radius}"
            );
            for lane in &r.lanes {
                assert!(signed_area(lane) > 0.0);
                // 12 ft (16 ft NBA) to the outside of the lane lines, so
                // 2 in less between their centre lines.
                let w = lane.iter().map(|p| p.y).fold(f64::NEG_INFINITY, f64::max)
                    - lane.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
                let want = if preset == "nba" {
                    16.0 * 0.3048 - 0.0508
                } else {
                    12.0 * 0.3048 - 0.0508
                };
                assert!((w - want).abs() < 1e-9, "{preset}: lane width {w}");
                // 19 ft from the end line's centre to the free-throw line's.
                let len = lane
                    .iter()
                    .map(|p| p.x.abs())
                    .fold(f64::NEG_INFINITY, f64::max)
                    - lane.iter().map(|p| p.x.abs()).fold(f64::INFINITY, f64::min);
                assert!(
                    (len - 19.0 * 0.3048).abs() < 1e-9,
                    "{preset}: lane length {len}"
                );
                // Inside the lane, between the end line and the free-throw line.
                let mid = Xy::new(lane.iter().map(|p| p.x).sum::<f64>() / 4.0, 0.0);
                assert!(point_in_polygon(lane, mid));
                assert!(mid.x.abs() > 0.5 * frame.end_x_m);
            }
            for tp in &r.three_point {
                assert!(signed_area(tp) > 0.0);
                // The basket's centre (63 in from the end line's inside
                // edge) is inside; the court centre is not.
                let side = tp[0].x.signum();
                let basket = Xy::new(side * (frame.end_x_m - 0.0254 - 63.0 * 0.0254), 0.0);
                assert!(
                    point_in_polygon(tp, basket),
                    "{preset}: basket in the three-point area"
                );
                assert!(!point_in_polygon(tp, Xy::new(0.0, 0.0)));
                // Its area lies between the lane's and the half court's.
                let lane_area = signed_area(&r.lanes[0]);
                let half = 2.0 * frame.side_y_m * frame.end_x_m;
                let a = signed_area(tp);
                assert!(a > lane_area && a < half, "{preset}: area {a}");
            }
        }
    }

    #[test]
    fn a_turf_field_has_no_court_regions() {
        let r = court_regions(&football());
        assert_eq!(r, CourtRegions::default());
    }

    #[test]
    fn line_colours_follow_the_layout() {
        let (_, field) = court("ncaa");
        let frame = court_frame(&field);
        let paint = CourtPaint {
            lane_rgb: [0.1; 3],
            centre_rgb: [0.2; 3],
            three_point_rgb: None,
            line_rgb: [0.3; 3],
            boundary_rgb: [0.4; 3],
            arc_rgb: [0.5; 3],
        };
        let mut seen = [false; 3];
        for m in &field.markings {
            let c = line_rgb(&paint, m, frame);
            let boundary = m.id.starts_with("sideline#") || m.id.starts_with("end_line#");
            let arc = matches!(m.geometry, MarkingGeometry::Arc { .. });
            let want = if arc {
                [0.5; 3]
            } else if boundary {
                [0.4; 3]
            } else {
                [0.3; 3]
            };
            assert_eq!(c, want, "{}", m.id);
            seen[if arc {
                2
            } else if boundary {
                1
            } else {
                0
            }] = true;
        }
        assert_eq!(seen, [true; 3]);
        // The restraining line lies outside the frame: a plain line.
        assert!(
            field
                .markings
                .iter()
                .any(|m| m.id.starts_with("restraining_line"))
        );
    }

    #[test]
    fn generation_is_deterministic_and_lighting_is_gentle() {
        let dims = FieldDims {
            half_length_m: 14.35,
            half_width_m: 7.62,
        };
        let a = CourtSpec::generate(&mut SplitMix64::new(5), dims, 0.3);
        let b = CourtSpec::generate(&mut SplitMix64::new(5), dims, 0.3);
        assert_eq!(a, b);
        let c = CourtSpec::generate(&mut SplitMix64::new(6), dims, 0.3);
        assert_ne!(a.lighting, c.lighting);
        assert_eq!(a.lighting.lights.len(), 12);
        // Over the court the brightness stays within the ambient floor and 1.
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        for i in 0..=28 {
            for j in 0..=15 {
                let c = Xy::new(-14.0 + f64::from(i), -7.5 + f64::from(j));
                let f = a.lighting.factor(c);
                lo = lo.min(f);
                hi = hi.max(f);
            }
        }
        assert!(hi <= 1.0 + 1e-9, "{hi}");
        assert!((0.6..0.95).contains(&lo), "{lo}");
        // Gloss: Schlick between f0 * gloss at normal incidence and gloss at
        // grazing.
        assert!((a.gloss.weight(1.0) - 0.25 * 0.3).abs() < 1e-12);
        assert!((a.gloss.weight(0.0) - 0.3).abs() < 1e-12);
        assert!(a.gloss.weight(0.3) > a.gloss.weight(0.6));
    }

    #[test]
    fn hardwood_is_a_pure_function_and_varies_per_strip_and_board() {
        let dims = FieldDims {
            half_length_m: 14.35,
            half_width_m: 7.62,
        };
        let s = CourtSpec::generate(&mut SplitMix64::new(3), dims, 0.3);
        let h = &s.hardwood;
        let c = Xy::new(1.234, 0.567);
        assert_eq!(
            hardwood_colour(3, h, c, 0.01),
            hardwood_colour(3, h, c, 0.01)
        );
        assert_ne!(
            hardwood_colour(3, h, c, 0.01),
            hardwood_colour(4, h, c, 0.01)
        );
        // Mid-strip points of neighbouring strips differ in tone.
        let y0 = 0.5 * h.strip_width_m;
        let y1 = 1.5 * h.strip_width_m;
        let a = hardwood_colour(3, h, Xy::new(0.5, y0), 1.0);
        let b = hardwood_colour(3, h, Xy::new(0.5, y1), 1.0);
        assert_ne!(a, b);
        // At a large footprint only the tones and wear remain; the colour
        // stays within the amplitudes of the base.
        for i in 0..200 {
            let p = Xy::new(-14.0 + 0.14 * f64::from(i), -7.0 + 0.07 * f64::from(i));
            let rgb = hardwood_colour(3, h, p, 0.5);
            for k in 0..3 {
                let f = rgb[k] / h.base_rgb[k];
                assert!(f > 0.8 && f < 1.2, "{p:?} {f}");
            }
        }
        // A joint darkens when the footprint resolves it.
        let edge = Xy::new(0.5, h.strip_width_m);
        let mid = Xy::new(0.5, 0.5 * h.strip_width_m);
        let fine = hardwood_colour(3, h, edge, 0.001)[1] / h.base_rgb[1];
        let fine_mid = hardwood_colour(3, h, mid, 0.001)[1] / h.base_rgb[1];
        assert!(fine < fine_mid - 0.05, "{fine} {fine_mid}");
    }

    #[test]
    fn light_highlight_peaks_under_the_mirrored_light() {
        let dims = FieldDims {
            half_length_m: 14.35,
            half_width_m: 7.62,
        };
        let s = CourtSpec::generate(&mut SplitMix64::new(3), dims, 0.3);
        let l = s.lighting.lights[0];
        // A camera at (cx, cy, cz) sees the light's reflection at the floor
        // point on the line to the virtual light (z = -h).
        let cam = FieldPoint::new(l.centre.x + 6.0, l.centre.y - 15.0, 8.0);
        let k = cam.z / (cam.z + l.centre.z);
        let p = FieldPoint::new(
            cam.x + (l.centre.x - cam.x) * k,
            cam.y + (l.centre.y - cam.y) * k,
            0.0,
        );
        let d = p.minus(cam).normalised().unwrap();
        let (peak, rgb) = light_highlight(&s, p, mirror(d));
        assert!(peak > 0.99 && peak <= 1.0 + 1e-9, "{peak}");
        assert_eq!(rgb, l.rgb);
        // Two metres off the spot on the floor it has faded.
        let q = FieldPoint::new(p.x + 2.0, p.y, 0.0);
        let dq = q.minus(cam).normalised().unwrap();
        let (off, _) = light_highlight(&s, q, mirror(dq));
        assert!(off < 0.5 * peak, "{off}");
        // A ray going down reflects nothing.
        assert_eq!(light_highlight(&s, p, d).0, 0.0);
    }
}
