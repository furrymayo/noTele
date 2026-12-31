//! The operated camera's track (card MB-06a, D-076): a fixed head, a
//! timeline of holds and moves between framings, the operator's corrections,
//! the returns' random walk, long-lens shake and the optional whip and cut.
//!
//! A framing is a position in the plate plane (the plane through the plate
//! point perpendicular to the head's line of sight to it): `h_ft` to the
//! right, `v_ft` up, and `width_ft`, the image width there. The camera at a
//! framing aims at `plate + h right + v up` with focal `1920 * slant /
//! width` (1080p-equivalent px; times `width / 1920` on the raster). Pixel
//! quantities (corrections, shake, return offsets) are aim offsets in image
//! axes, x right and y down, converted at the current width.
//!
//! Every draw comes from one stream seeded from the clip seed
//! ([`draw_stream`]), in a fixed order whatever the values: shake phases,
//! then per delivery (direction, start, creep sign), then per excursion
//! (side, pan, tilt, zoom). The shimmer field has its own stream. Neither
//! touches the legacy generator's streams. Every draw is taken before any
//! is applied, so the adjustments of [`super::realise`] (a return's width
//! clamped, a creep sign flipped, a realised statistic scaled into its
//! range) never change what is drawn; each is recorded in the track's
//! `adjustments`.

use super::model::OpcamModel;
use super::realise::{self, INSIDE_REL_EPS, range, value_inside};
use super::shimmer::Shimmer;
use crate::synth::hash;
use crate::synth::shot::frame_time_s;
use notele_core::CameraId;
use notele_core::camera::{
    CameraModel, CameraMount, LensProfile, LensSample, MountAttitude, Ptz, RadialDistortion,
};
use notele_core::conformance::SplitMix64;
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize};
use serde_json::{Value, json};
use std::f64::consts::PI;

/// Metres per foot.
pub const FT_M: f64 = 0.3048;
/// Stream keys mixed into the clip seed for the track's and the shimmer's
/// draws.
pub const TRACK_STREAM: u64 = 0x6f70_6361_6d5f_7472;
pub const SHIMMER_STREAM: u64 = 0x6f70_6361_6d5f_7368;

/// The draw stream of a clip seed and a stream key.
pub fn draw_stream(seed: u64, stream: u64) -> SplitMix64 {
    SplitMix64::new(hash::mix(seed ^ stream))
}

fn gaussian(rng: &mut SplitMix64) -> f64 {
    let u1 = 1.0 - rng.unit();
    let u2 = rng.unit();
    (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
}

/// A position in the plate plane and the image width there.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framing {
    pub h_ft: f64,
    pub v_ft: f64,
    pub width_ft: f64,
}

impl Framing {
    fn lerp(&self, to: &Framing, s: f64) -> Framing {
        Framing {
            h_ft: self.h_ft + (to.h_ft - self.h_ft) * s,
            v_ft: self.v_ft + (to.v_ft - self.v_ft) * s,
            width_ft: (self.width_ft.ln() + (to.width_ft.ln() - self.width_ft.ln()) * s).exp(),
        }
    }

    /// Moved by an aim offset of `(x, y)` px (x right, y down) at this
    /// width.
    fn offset_px(&self, x: f64, y: f64) -> Framing {
        let k = self.width_ft / 1920.0;
        Framing {
            h_ft: self.h_ft + x * k,
            v_ft: self.v_ft - y * k,
            width_ft: self.width_ft,
        }
    }

    pub fn to_json(self) -> Value {
        json!({ "h_ft": self.h_ft, "v_ft": self.v_ft, "width_ft": self.width_ft })
    }
}

/// The head and the plate plane, metres in the field frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub head: [f64; 3],
    pub plate: [f64; 3],
    pub right: [f64; 3],
    pub up: [f64; 3],
    pub slant_m: f64,
}

fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn unit(v: [f64; 3]) -> [f64; 3] {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / n, v[1] / n, v[2] / n]
}

impl Geometry {
    pub fn from_model(m: &OpcamModel) -> Geometry {
        let plate = [
            m.num("geometry.plate_x_m"),
            m.num("geometry.plate_y_m"),
            0.0,
        ];
        let head = [
            plate[0] + m.num("geometry.offset_ft") * FT_M,
            plate[1] - m.num("geometry.distance_ft") * FT_M,
            m.num("geometry.height_ft") * FT_M,
        ];
        Geometry::from_points(head, plate)
    }

    /// The geometry of a head at `head` looking at the plate point `plate`
    /// (field metres; card MB-03a places the head in a ballpark this way):
    /// the plate plane is perpendicular to the line of sight, `right`
    /// horizontal and `up` completing it.
    pub fn from_points(head: [f64; 3], plate: [f64; 3]) -> Geometry {
        let f = [plate[0] - head[0], plate[1] - head[1], plate[2] - head[2]];
        let slant_m = (f[0] * f[0] + f[1] * f[1] + f[2] * f[2]).sqrt();
        let fwd = unit(f);
        let right = unit(cross(fwd, [0.0, 0.0, 1.0]));
        let up = cross(right, fwd);
        Geometry {
            head,
            plate,
            right,
            up,
            slant_m,
        }
    }

    /// The 1080p-equivalent focal of a framing width.
    pub fn focal_1080(&self, width_ft: f64) -> f64 {
        1920.0 * self.slant_m / (width_ft * FT_M)
    }

    /// The plate-plane length of one 1080p-equivalent px at a focal.
    pub fn ft_per_px(&self, focal_1080: f64) -> f64 {
        self.slant_m / FT_M / focal_1080
    }

    /// Pan, tilt and focal (raster px, `scale = width / 1920`) at a framing
    /// (SPEC §4.5, level mount).
    pub fn ptz(&self, f: &Framing, scale: f64) -> Ptz {
        let a = [
            self.plate[0] + (self.right[0] * f.h_ft + self.up[0] * f.v_ft) * FT_M,
            self.plate[1] + (self.right[1] * f.h_ft + self.up[1] * f.v_ft) * FT_M,
            self.plate[2] + (self.right[2] * f.h_ft + self.up[2] * f.v_ft) * FT_M,
        ];
        let d = [
            a[0] - self.head[0],
            a[1] - self.head[1],
            a[2] - self.head[2],
        ];
        let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
        Ptz {
            pan_rad: d[0].atan2(d[1]),
            tilt_rad: (-d[2] / len).clamp(-1.0, 1.0).asin(),
            focal_px: self.focal_1080(f.width_ft) * scale,
        }
    }

    pub fn mount(&self, nodal_offset_m: f64) -> CameraMount {
        CameraMount {
            camera: CameraId("synth".into()),
            rotation_centre: FieldPoint::new(self.head[0], self.head[1], self.head[2]),
            attitude: MountAttitude::default(),
            nodal_offset_m,
        }
    }

    pub fn to_json(self) -> Value {
        json!({
            "head_m": self.head,
            "plate_m": self.plate,
            "plate_plane_right": self.right,
            "plate_plane_up": self.up,
            "slant_m": self.slant_m,
            "slant_ft": self.slant_m / FT_M,
        })
    }
}

/// The long-lens optics of the model on a raster.
pub fn optics(m: &OpcamModel, raster: ImageSize) -> LensProfile {
    let s = f64::from(raster.width) / 1920.0;
    LensProfile {
        raster,
        principal_point: ImagePoint::new(
            f64::from(raster.width) / 2.0,
            f64::from(raster.height) / 2.0,
        ),
        samples: m
            .nums("optics.sample_focal_px")
            .iter()
            .zip(m.nums("optics.sample_k1"))
            .map(|(f, k1)| LensSample {
                focal_px: f * s,
                distortion: RadialDistortion { k1, k2: 0.0 },
            })
            .collect(),
        focal_range_px: (
            m.num("optics.focal_min_px") * s,
            m.num("optics.focal_max_px") * s,
        ),
        max_valid_radius: m.num("optics.max_valid_radius"),
    }
}

/// What the camera is doing in a segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    LeadIn,
    Delivery,
    Out,
    OutHold,
    Back,
    Reframe,
    WhipOut,
    WhipHold,
    WhipBack,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::LeadIn => "lead-in",
            Phase::Delivery => "delivery",
            Phase::Out => "excursion-out",
            Phase::OutHold => "excursion-hold",
            Phase::Back => "return",
            Phase::Reframe => "reframe",
            Phase::WhipOut => "whip-out",
            Phase::WhipHold => "whip-hold",
            Phase::WhipBack => "whip-back",
        }
    }

    /// The model's segment label in the report's vocabulary (hold, return,
    /// reframe, whip; cut frames are marked separately).
    pub fn label(self) -> &'static str {
        match self {
            Phase::LeadIn | Phase::Delivery | Phase::WhipHold => "hold",
            Phase::Out | Phase::OutHold | Phase::Back => "return",
            Phase::Reframe => "reframe",
            Phase::WhipOut | Phase::WhipBack => "whip",
        }
    }
}

/// One delivery hold's correction (realised draws and values).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Correction {
    pub dir_rad: f64,
    pub drift_px: f64,
    pub move_t0: f64,
    pub move_s: f64,
    /// The realised peak speed `pi * drift / (2 * move_s)`, px/s.
    pub peak_px_s: f64,
    /// Signed width change over the delivery, a fraction.
    pub creep: f64,
    pub creep_t0: f64,
    pub creep_t1: f64,
}

impl Correction {
    /// Aim offset (px, x right, y down) and width factor at `t`.
    fn at(&self, t: f64) -> ([f64; 2], f64) {
        let s = if self.move_s > 0.0 {
            ((t - self.move_t0) / self.move_s).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let m = 0.5 * (1.0 - (PI * s).cos());
        let r = ((t - self.creep_t0) / (self.creep_t1 - self.creep_t0)).clamp(0.0, 1.0);
        (
            [
                self.drift_px * m * self.dir_rad.cos(),
                self.drift_px * m * self.dir_rad.sin(),
            ],
            1.0 + self.creep * r,
        )
    }

    fn to_json(self) -> Value {
        json!({
            "dir_rad": self.dir_rad,
            "drift_px": self.drift_px,
            "drift_vector_px": [self.drift_px * self.dir_rad.cos(), self.drift_px * self.dir_rad.sin()],
            "move_t0_s": self.move_t0,
            "move_s": self.move_s,
            "peak_px_s": self.peak_px_s,
            "creep": self.creep,
            "creep_t0_s": self.creep_t0,
            "creep_t1_s": self.creep_t1,
        })
    }
}

/// One segment of the timeline.
#[derive(Clone, Debug, PartialEq)]
pub struct Seg {
    pub phase: Phase,
    pub t0: f64,
    pub t1: f64,
    pub from: Framing,
    pub to: Framing,
    /// Index into the batters list.
    pub batter: usize,
    /// The delivery index over the clip (deliveries and their excursions).
    pub pitch: Option<usize>,
    pub correction: Option<Correction>,
}

/// One return's realised offsets about the last framing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReturnDraw {
    pub pitch: usize,
    /// Excursion side, +1 right or -1 left.
    pub side: f64,
    /// Aim offsets, fractions of the frame width (x right, y down).
    pub dx_fw: f64,
    pub dy_fw: f64,
    /// Width factor minus 1.
    pub zoom: f64,
    /// When the return lands (the next delivery starts), s.
    pub t_land: f64,
}

/// Long-lens shake: per axis three sinusoids.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shake {
    pub amplitude_px: f64,
    pub frequency_hz: f64,
    /// `[axis][k]`, k for 0.9 f, f and 1.1 f.
    pub phases: [[f64; 3]; 2],
}

impl Shake {
    pub const FACTORS: [f64; 3] = [0.9, 1.0, 1.1];

    /// Aim offset px (x right, y down) at `t`.
    pub fn at(&self, t: f64) -> [f64; 2] {
        let a = self.amplitude_px / 3f64.sqrt();
        let mut out = [0.0; 2];
        for (axis, o) in out.iter_mut().enumerate() {
            for (k, f) in Shake::FACTORS.iter().enumerate() {
                *o += a
                    * (std::f64::consts::TAU * self.frequency_hz * f * t + self.phases[axis][k])
                        .cos();
            }
        }
        out
    }
}

/// The cut overlay: whole frames aimed elsewhere.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cut {
    pub t0: f64,
    pub t1: f64,
    pub first_frame: u32,
    pub frames: u32,
    pub pan_ft: f64,
}

/// The camera's state at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct State {
    /// Where the camera aims (corrections, shake and a cut included).
    pub framing: Framing,
    /// The timeline's framing without the shake and the cut.
    pub base: Framing,
    pub shake_px: [f64; 2],
    pub correction_px: [f64; 2],
    pub seg: usize,
    pub in_cut: bool,
}

/// The whole track of a clip.
#[derive(Clone, Debug, PartialEq)]
pub struct Track {
    pub geometry: Geometry,
    pub raster: ImageSize,
    pub batters: Vec<String>,
    /// The nominal framings `[R, L]`.
    pub nominal: [Framing; 2],
    pub segs: Vec<Seg>,
    pub returns: Vec<ReturnDraw>,
    pub shake: Shake,
    pub shimmer: Option<Shimmer>,
    pub cut: Option<Cut>,
    pub duration_s: f64,
    /// The draw adjustments made (empty for most clips), as recorded.
    pub adjustments: Vec<Value>,
}

/// One delivery's draws, in the stream's order.
struct PitchDraw {
    dir: f64,
    u: f64,
    sign: f64,
    side: f64,
    g: [f64; 3],
}

/// The factor that brings a realised `value` down to `hi` (1 when it is
/// not above).
fn cap(value: f64, hi: f64) -> f64 {
    if value > hi && value > 0.0 {
        hi / value
    } else {
        1.0
    }
}

/// `[R, L]` index of a handedness.
pub fn hand_index(h: &str) -> usize {
    usize::from(h == "L")
}

impl Track {
    /// Builds the track of `m` (values in force) for a clip seed.
    pub fn build(m: &OpcamModel, seed: u64, raster: ImageSize) -> Result<Track, String> {
        Track::build_at(m, seed, raster, Geometry::from_model(m))
    }

    /// [`Track::build`] with the head and plate given (card MB-03a: the
    /// ballpark's CF head). No draw depends on the geometry, so the
    /// timeline, every draw and every adjustment are those of `build`.
    pub fn build_at(
        m: &OpcamModel,
        seed: u64,
        raster: ImageSize,
        geometry: Geometry,
    ) -> Result<Track, String> {
        let mut rng = draw_stream(seed, TRACK_STREAM);
        let v = |k: &str| m.value(k);
        let (pan, tilt) = (v("reframe.pan_offset_ft"), v("reframe.tilt_offset_ft"));
        let (w, step) = (v("zoom.frame_width_ft"), v("zoom.step"));
        if !(w > 0.0 && step > 0.0) {
            return Err("synth motion: zoom.frame_width_ft and zoom.step must be > 0".into());
        }
        let nominal = [
            Framing {
                h_ft: -pan / 2.0,
                v_ft: -tilt / 2.0,
                width_ft: w * step.sqrt(),
            },
            Framing {
                h_ft: pan / 2.0,
                v_ft: tilt / 2.0,
                width_ft: w / step.sqrt(),
            },
        ];
        let mut phases = [[0.0; 3]; 2];
        for axis in &mut phases {
            for p in axis.iter_mut() {
                *p = std::f64::consts::TAU * rng.unit();
            }
        }
        let delivery = v("corrections.delivery_s");
        if delivery.is_nan() || delivery <= 0.0 {
            return Err("synth motion: corrections.delivery_s must be > 0".into());
        }
        let mut adjustments = Vec::new();
        let (drift, rate, creep) = (
            v("corrections.drift_px").max(0.0),
            v("corrections.rate_px_s").max(0.0),
            v("corrections.zoom_creep") / 100.0,
        );
        let (s_pt, s_z) = (
            v("return.spread_pan_tilt_fw").max(0.0) / 100.0,
            v("return.spread_zoom").max(0.0) / 100.0,
        );
        let batters = m.batters();
        let ppb = m.num("timeline.pitches_per_batter").round().max(1.0) as usize;
        let (lead, reframe_s) = (m.num("timeline.lead_in_s"), m.num("timeline.reframe_s"));
        let (aside, wider) = (m.num("excursion.aside_fw"), m.num("excursion.wider"));
        let (out_s, hold_s, back_s) = (
            m.num("excursion.out_s"),
            m.num("excursion.hold_s"),
            m.num("excursion.back_s"),
        );
        let whip = m.flag("events.whip.enabled").then(|| {
            (
                m.num("events.whip.at_pitch").round() as usize,
                m.num("events.whip.distance_fw"),
                m.num("events.whip.duration_s"),
                m.num("events.whip.hold_s"),
            )
        });

        // The rate is a cap (realise.rs): the move must fit the delivery.
        let move_s = if rate > 0.0 && drift > 0.0 {
            let need = PI * drift / (2.0 * rate);
            if need > delivery * (1.0 + INSIDE_REL_EPS) {
                return Err(format!(
                    "synth motion: a drift of {drift} px at the rate cap {rate} px/s needs {need} s, longer than the {delivery} s delivery (the plan adjusts this; see realise.rs)"
                ));
            }
            need.min(delivery)
        } else if drift > 0.0 {
            return Err(format!(
                "synth motion: a drift of {drift} px with a rate cap of 0 px/s (the plan adjusts this; see realise.rs)"
            ));
        } else {
            delivery
        };
        let draws: Vec<PitchDraw> = (0..batters.len() * ppb)
            .map(|_| {
                let dir = std::f64::consts::TAU * rng.unit();
                let u = rng.unit();
                let sign = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
                let side = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
                let g = [gaussian(&mut rng), gaussian(&mut rng), gaussian(&mut rng)];
                PitchDraw {
                    dir,
                    u,
                    sign,
                    side,
                    g,
                }
            })
            .collect();
        // The return spreads' sample sigmas over this clip's returns, scaled
        // to the range's top when the draws exceed it.
        let raw: Vec<(f64, f64, f64)> = draws
            .iter()
            .enumerate()
            .filter(|(i, _)| i % ppb + 1 < ppb)
            .map(|(_, d)| (s_pt * d.g[0], s_pt * d.g[1], (s_z * d.g[2]).max(-0.5)))
            .collect();
        let (mut k_pt, mut k_z) = (1.0, 1.0);
        if let Some((pt, z)) = realise::return_sigmas(&raw) {
            for (key, val, k) in [
                ("return.spread_pan_tilt_fw", pt, &mut k_pt),
                ("return.spread_zoom", z, &mut k_z),
            ] {
                if value_inside(m, key) {
                    *k = cap(val, range(m, key).1);
                    if *k != 1.0 {
                        adjustments.push(json!({
                            "key": key,
                            "requested": val,
                            "realised": val * *k,
                            "reason": "the returns' sample sigma exceeded the range's top; every return's draw scaled by the same factor",
                            "factor": *k,
                        }));
                    }
                }
            }
        }
        let clamp_widths = value_inside(m, "zoom.frame_width_ft");
        let (w_lo, w_hi) = range(m, "zoom.frame_width_ft");

        let mut segs = Vec::new();
        let mut returns = Vec::new();
        let mut t = 0.0;
        let first = batters.first().map_or(0, |b| hand_index(b));
        let mut cur = nominal[first];
        let push = |segs: &mut Vec<Seg>, phase, t: &mut f64, dur: f64, from, to, b, pitch| {
            segs.push(Seg {
                phase,
                t0: *t,
                t1: *t + dur,
                from,
                to,
                batter: b,
                pitch,
                correction: None,
            });
            *t += dur;
        };
        if lead > 0.0 {
            push(&mut segs, Phase::LeadIn, &mut t, lead, cur, cur, 0, None);
        }
        let mut pitch = 0usize;
        for (bi, hand) in batters.iter().enumerate() {
            let target = nominal[hand_index(hand)];
            if bi > 0 {
                push(
                    &mut segs,
                    Phase::Reframe,
                    &mut t,
                    reframe_s,
                    cur,
                    target,
                    bi,
                    None,
                );
                cur = target;
            }
            for p in 0..ppb {
                let d = &draws[pitch];
                let mut sign = d.sign;
                // A creep that would take the hold outside the width range
                // runs the other way.
                if clamp_widths {
                    let end = cur.width_ft * (1.0 + sign * creep);
                    if end > w_hi || end < w_lo {
                        sign = -sign;
                        adjustments.push(json!({
                            "key": "corrections.zoom_creep",
                            "pitch": pitch,
                            "requested": d.sign * creep,
                            "realised": sign * creep,
                            "reason": format!("the delivery's creep would take its width from {} to {end} ft, outside {w_lo} to {w_hi} ft; its sign flipped", cur.width_ft),
                        }));
                    }
                }
                let c = Correction {
                    dir_rad: d.dir,
                    drift_px: drift,
                    move_t0: t + d.u * (delivery - move_s),
                    move_s,
                    peak_px_s: PI * drift / (2.0 * move_s),
                    creep: sign * creep,
                    creep_t0: t,
                    creep_t1: t + delivery,
                };
                let (o, wf) = c.at(t + delivery);
                let mut end = cur.offset_px(o[0], o[1]);
                end.width_ft = cur.width_ft * wf;
                segs.push(Seg {
                    phase: Phase::Delivery,
                    t0: t,
                    t1: t + delivery,
                    from: cur,
                    to: end,
                    batter: bi,
                    pitch: Some(pitch),
                    correction: Some(c),
                });
                t += delivery;
                cur = end;
                if let Some((at, dist, dur, hold)) = whip
                    && at == pitch
                {
                    let off = Framing {
                        h_ft: cur.h_ft + dist * cur.width_ft,
                        ..cur
                    };
                    push(
                        &mut segs,
                        Phase::WhipOut,
                        &mut t,
                        dur,
                        cur,
                        off,
                        bi,
                        Some(pitch),
                    );
                    if hold > 0.0 {
                        push(
                            &mut segs,
                            Phase::WhipHold,
                            &mut t,
                            hold,
                            off,
                            off,
                            bi,
                            Some(pitch),
                        );
                    }
                    push(
                        &mut segs,
                        Phase::WhipBack,
                        &mut t,
                        dur,
                        off,
                        cur,
                        bi,
                        Some(pitch),
                    );
                }
                // Side, then pan, tilt and zoom offsets: drawn for every
                // delivery so the stream does not depend on the timeline.
                let side = d.side;
                let [gx, gy, gz] = d.g;
                if p + 1 < ppb {
                    let out = Framing {
                        h_ft: cur.h_ft + side * aside * cur.width_ft,
                        v_ft: cur.v_ft,
                        width_ft: cur.width_ft * wider,
                    };
                    let mut draw = ReturnDraw {
                        pitch,
                        side,
                        dx_fw: s_pt * gx * k_pt,
                        dy_fw: s_pt * gy * k_pt,
                        zoom: (s_z * gz).max(-0.5) * k_z,
                        t_land: t + out_s + hold_s + back_s,
                    };
                    let mut width_ft = cur.width_ft * (1.0 + draw.zoom);
                    if clamp_widths && (width_ft > w_hi || width_ft < w_lo) {
                        let c = width_ft.clamp(w_lo, w_hi);
                        adjustments.push(json!({
                            "key": "return.spread_zoom",
                            "pitch": pitch,
                            "requested": draw.zoom,
                            "realised": c / cur.width_ft - 1.0,
                            "reason": format!("the return's width {width_ft} ft clamped into {w_lo} to {w_hi} ft"),
                        }));
                        draw.zoom = c / cur.width_ft - 1.0;
                        width_ft = c;
                    }
                    let landed = Framing {
                        h_ft: cur.h_ft + draw.dx_fw * cur.width_ft,
                        v_ft: cur.v_ft - draw.dy_fw * cur.width_ft,
                        width_ft,
                    };
                    push(
                        &mut segs,
                        Phase::Out,
                        &mut t,
                        out_s,
                        cur,
                        out,
                        bi,
                        Some(pitch),
                    );
                    if hold_s > 0.0 {
                        push(
                            &mut segs,
                            Phase::OutHold,
                            &mut t,
                            hold_s,
                            out,
                            out,
                            bi,
                            Some(pitch),
                        );
                    }
                    push(
                        &mut segs,
                        Phase::Back,
                        &mut t,
                        back_s,
                        out,
                        landed,
                        bi,
                        Some(pitch),
                    );
                    returns.push(draw);
                    cur = landed;
                }
                pitch += 1;
            }
        }
        let dt = frame_time_s(1);
        let cut = if m.flag("events.cut.enabled") {
            let at = m.num("events.cut.at_pitch").round() as usize;
            let seg = segs
                .iter()
                .find(|s| s.phase == Phase::Delivery && s.pitch == Some(at))
                .ok_or_else(|| {
                    format!("synth motion: events.cut.at_pitch {at}: no such delivery")
                })?;
            let n0 = (0.5 * (seg.t0 + seg.t1) / dt).round();
            let frames = m.num("events.cut.frames").round().max(1.0);
            Some(Cut {
                t0: (n0 - 0.5) * dt,
                t1: (n0 - 0.5 + frames) * dt,
                first_frame: n0 as u32,
                frames: frames as u32,
                pan_ft: m.num("events.cut.pan_ft"),
            })
        } else {
            None
        };
        let frames = (t / dt + 1e-9).floor() as u32 + 1;
        let mut shake = Shake {
            amplitude_px: v("shake.amplitude_px").max(0.0),
            frequency_hz: v("shake.frequency_hz"),
            phases,
        };
        if value_inside(m, "shake.amplitude_px") {
            let rms = realise::shake_rms(&shake, frames);
            let k = cap(rms, range(m, "shake.amplitude_px").1);
            if k != 1.0 {
                adjustments.push(json!({
                    "key": "shake.amplitude_px",
                    "requested": shake.amplitude_px,
                    "realised": shake.amplitude_px * k,
                    "reason": format!("the shake's RMS over the clip's frames, {rms} px, exceeded the range's top; amplitude scaled by {k}"),
                }));
                shake.amplitude_px *= k;
            }
        }
        let shimmer = {
            let d = v("shimmer.displacement_px");
            (d > 0.0).then(|| {
                let mut s = Shimmer::draw(
                    &mut draw_stream(seed, SHIMMER_STREAM),
                    d,
                    v("shimmer.correlation_px"),
                    v("shimmer.frequency_hz"),
                );
                adjust_shimmer(m, &mut s, frames, &mut adjustments);
                s
            })
        };
        Ok(Track {
            geometry,
            raster,
            batters,
            nominal,
            segs,
            returns,
            shake,
            shimmer,
            cut,
            duration_s: t,
            adjustments,
        })
    }

    /// Frames in the clip: every frame time within the timeline.
    pub fn frames(&self) -> u32 {
        let dt = frame_time_s(1);
        (self.duration_s / dt + 1e-9).floor() as u32 + 1
    }

    /// The raster's px per 1080p-equivalent px.
    pub fn scale(&self) -> f64 {
        f64::from(self.raster.width) / 1920.0
    }

    /// The segment index at `t` (clamped to the ends).
    pub fn seg_at(&self, t: f64) -> usize {
        match self.segs.iter().position(|s| t < s.t1) {
            Some(i) => i,
            None => self.segs.len().saturating_sub(1),
        }
    }

    /// The camera's state at `t`.
    pub fn state(&self, t: f64) -> State {
        let i = self.seg_at(t);
        let (base, correction_px) = match self.segs.get(i) {
            None => (self.nominal[0], [0.0; 2]),
            Some(s) => match (s.phase, s.correction) {
                (Phase::Delivery, Some(c)) => {
                    let (o, wf) = c.at(t);
                    let mut f = s.from.offset_px(o[0], o[1]);
                    f.width_ft = s.from.width_ft * wf;
                    (f, o)
                }
                (Phase::LeadIn | Phase::OutHold | Phase::WhipHold | Phase::Delivery, _) => {
                    (s.from, [0.0; 2])
                }
                _ => {
                    let x = ((t - s.t0) / (s.t1 - s.t0)).clamp(0.0, 1.0);
                    (s.from.lerp(&s.to, 0.5 * (1.0 - (PI * x).cos())), [0.0; 2])
                }
            },
        };
        let shake_px = self.shake.at(t);
        let mut framing = base.offset_px(shake_px[0], shake_px[1]);
        let in_cut = self.cut.is_some_and(|c| t >= c.t0 && t < c.t1);
        if let Some(c) = self.cut
            && in_cut
        {
            framing.h_ft += c.pan_ft;
        }
        State {
            framing,
            base,
            shake_px,
            correction_px,
            seg: i,
            in_cut,
        }
    }

    /// Pan, tilt and focal (raster px) at `t`.
    pub fn ptz(&self, t: f64) -> Ptz {
        self.geometry.ptz(&self.state(t).framing, self.scale())
    }

    /// A camera at a framing.
    pub fn camera_at_framing(
        &self,
        f: &Framing,
        mount: &CameraMount,
        lens: &LensProfile,
    ) -> Option<CameraModel> {
        CameraModel::from_profile(mount.clone(), lens, self.geometry.ptz(f, self.scale()))
    }

    /// The clip-level record (`clip.json`): every realised draw (and the
    /// draw adjustments, only when there are any, so a clip without keeps
    /// its bytes).
    pub fn to_json(&self) -> Value {
        let mut v = self.record();
        if !self.adjustments.is_empty() {
            v["adjustments"] = Value::Array(self.adjustments.clone());
        }
        v
    }

    fn record(&self) -> Value {
        json!({
            "geometry": self.geometry.to_json(),
            "raster": { "width": self.raster.width, "height": self.raster.height },
            "batters": self.batters,
            "nominal_framings": {
                "R": self.nominal[0].to_json(),
                "L": self.nominal[1].to_json(),
            },
            "plate_ft_per_px": {
                "R": self.nominal[0].width_ft / 1920.0,
                "L": self.nominal[1].width_ft / 1920.0,
                "definition": "plate-plane ft per 1080p-equivalent px at each nominal framing (width / 1920)",
            },
            "duration_s": self.duration_s,
            "frames": self.frames(),
            "segments": self.segs.iter().map(|s| json!({
                "phase": s.phase.as_str(),
                "label": s.phase.label(),
                "t0_s": s.t0,
                "t1_s": s.t1,
                "from": s.from.to_json(),
                "to": s.to.to_json(),
                "batter": s.batter,
                "hand": self.batters.get(s.batter),
                "pitch": s.pitch,
                "correction": s.correction.map(Correction::to_json),
            })).collect::<Vec<_>>(),
            "returns": self.returns.iter().map(|r| json!({
                "pitch": r.pitch,
                "side": r.side,
                "dx_fw": r.dx_fw,
                "dy_fw": r.dy_fw,
                "zoom": r.zoom,
                "t_land_s": r.t_land,
            })).collect::<Vec<_>>(),
            "shake": {
                "amplitude_px": self.shake.amplitude_px,
                "frequency_hz": self.shake.frequency_hz,
                "factors": Shake::FACTORS,
                "phases_rad": self.shake.phases,
                "definition": "aim offset per image axis sum_k (A / sqrt 3) cos(2 pi f factor_k t + phase), x right, y down",
            },
            "shimmer": self.shimmer.as_ref().map(Shimmer::to_json),
            "cut": self.cut.map(|c| json!({
                "t0_s": c.t0,
                "t1_s": c.t1,
                "first_frame": c.first_frame,
                "frames": c.frames,
                "pan_ft": c.pan_ft,
            })),
        })
    }
}

/// The shimmer's realised length and frequency into their ranges, then its
/// RMS down to the range's top (each only for a parameter inside its
/// range, and only when the draws leave it).
fn adjust_shimmer(m: &OpcamModel, s: &mut Shimmer, frames: u32, adj: &mut Vec<Value>) {
    if value_inside(m, "shimmer.correlation_px") {
        let (lo, hi) = range(m, "shimmer.correlation_px");
        let l = realise::shimmer_length(s);
        let target = l.clamp(lo, hi);
        if target != l {
            // k ~ 1 / L.
            let k = l / target;
            for md in s.modes.iter_mut().flatten() {
                md.kx *= k;
                md.ky *= k;
            }
            adj.push(json!({
                "key": "shimmer.correlation_px",
                "requested": l,
                "realised": realise::shimmer_length(s),
                "reason": format!("the modes' realised length sqrt(2 / mean |k|^2) left {lo} to {hi} px; wave vectors scaled by {k}"),
            }));
        }
    }
    if value_inside(m, "shimmer.frequency_hz") {
        let (lo, hi) = range(m, "shimmer.frequency_hz");
        let f = realise::shimmer_frequency(s);
        let target = f.clamp(lo, hi);
        if target != f && f > 0.0 {
            let k = target / f;
            for md in s.modes.iter_mut().flatten() {
                md.omega *= k;
            }
            adj.push(json!({
                "key": "shimmer.frequency_hz",
                "requested": f,
                "realised": realise::shimmer_frequency(s),
                "reason": format!("the modes' mean frequency left {lo} to {hi} Hz; frequencies scaled by {k}"),
            }));
        }
    }
    if value_inside(m, "shimmer.displacement_px") {
        let rms = realise::shimmer_rms(s, frames);
        let k = cap(rms, range(m, "shimmer.displacement_px").1);
        if k != 1.0 {
            adj.push(json!({
                "key": "shimmer.displacement_px",
                "requested": s.displacement_px,
                "realised": s.displacement_px * k,
                "reason": format!("the field's RMS over the frame and the clip's frames, {rms} px, exceeded the range's top; displacement scaled by {k}"),
            }));
            s.displacement_px *= k;
        }
    }
}
