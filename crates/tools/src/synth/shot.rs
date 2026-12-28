//! The shot specification (card M1-04, D2, D9): camera mount, synthetic
//! zoom optics, surface, camera path, occluders, shadow, noise, shutter,
//! turf and dressing, all derived deterministically from the seed and the
//! command-line flags. Everything here is data: the renderer reads it, the
//! ground truth records it, and card M1-05 builds its sub-suites by
//! constructing or editing these values.
//!
//! Type names avoid the words `notele-core` owns (camera, pose, lens,
//! point, projection, distortion; `lint-types`): the one camera, lens and
//! pose model is core's, used here as is.

use super::court::{CourtSpec, DEFAULT_GLOSS, FloorKind};
use super::coverage::{FieldDims, Xy};
use notele_core::CameraId;
use notele_core::camera::{
    CameraModel, CameraMount, LensProfile, LensSample, MountAttitude, Projection, Ptz,
    RadialDistortion,
};
use notele_core::conformance::SplitMix64;
use notele_core::field::{CrownProfile, Surface, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize, SurfacePoint};
use notele_core::time::FrameRate;

/// The clip's frame rate (SPEC §6.1).
pub const RATE: FrameRate = FrameRate::P59_94;

/// Time of frame `n`, `t_s = n * 1001 / 60000` (D3).
pub fn frame_time_s(n: u32) -> f64 {
    f64::from(n) * f64::from(RATE.den) / f64::from(RATE.num)
}

/// Displacement of the view against a reference camera (card M2-14, the
/// locked-camera ground truth of ACCEPTANCE T-STILL): on a 4 x 4 grid of
/// picture points, the surface point the reference camera sees there is
/// projected through `cam`; returns the median and the maximum distance
/// from the grid point, pixels, over the points that meet the surface in
/// both, `None` if fewer than half do.
pub fn view_displacement_px(
    reference: &CameraModel,
    cam: &CameraModel,
    surface: &SurfaceModel,
) -> Option<(f64, f64)> {
    const N: u32 = 4;
    let (w, h) = (
        f64::from(reference.raster.width),
        f64::from(reference.raster.height),
    );
    let mut d = Vec::with_capacity((N * N) as usize);
    for j in 0..N {
        for i in 0..N {
            let p = ImagePoint::new(
                (f64::from(i) + 0.5) * w / f64::from(N),
                (f64::from(j) + 0.5) * h / f64::from(N),
            );
            let Some(q) = reference
                .pixel_ray(p)
                .and_then(|r| surface.intersect(&r))
                .and_then(|s| cam.project(s))
            else {
                continue;
            };
            let dist = q.distance(p);
            if dist.is_finite() {
                d.push(dist);
            }
        }
    }
    if d.len() * 2 < (N * N) as usize {
        return None;
    }
    d.sort_by(f64::total_cmp);
    let median = if d.len().is_multiple_of(2) {
        0.5 * (d[d.len() / 2 - 1] + d[d.len() / 2])
    } else {
        d[d.len() / 2]
    };
    Some((median, d[d.len() - 1]))
}

/// The camera path family (`--motion`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Motion {
    Static,
    Pan,
    Zoom,
    Whip,
    Mixed,
    Sweep,
}

impl Motion {
    pub fn parse(s: &str) -> Option<Motion> {
        Some(match s {
            "static" => Motion::Static,
            "pan" => Motion::Pan,
            "zoom" => Motion::Zoom,
            "whip" => Motion::Whip,
            "mixed" => Motion::Mixed,
            "sweep" => Motion::Sweep,
            _ => return None,
        })
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Motion::Static => "static",
            Motion::Pan => "pan",
            Motion::Zoom => "zoom",
            Motion::Whip => "whip",
            Motion::Mixed => "mixed",
            Motion::Sweep => "sweep",
        }
    }
}

/// Calibration holds and ramps are six frames each (M2-03): enough to
/// annotate a middle frame clear of either transition.
pub const HOLD_FRAMES: u32 = 6;
pub const RAMP_FRAMES: u32 = 6;

/// Post-draw overrides. Kept apart from `Options` so existing recipes and
/// their RNG streams are unchanged, including occluder placement.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShotEdits {
    pub empty_floor: bool,
    /// Explicit tools-only tuning override, applied after seeded recipe draws.
    pub light_flicker: Option<LightFlicker>,
    pub steps: u32,
    pub focal_range_px: (f64, f64),
    pub focal_px: Option<f64>,
    pub aim: Option<Xy>,
    pub extender: Option<f64>,
    /// Move the players with the camera path's `--aim` shift (D-062):
    /// a post-draw edit that adds no RNG draw. Needs `--aim` and a court.
    pub occluders_follow_aim: bool,
}

impl Default for ShotEdits {
    fn default() -> Self {
        Self {
            empty_floor: false,
            steps: 5,
            light_flicker: None,
            focal_range_px: (1800.0, 7200.0),
            focal_px: None,
            aim: None,
            extender: None,
            occluders_follow_aim: false,
        }
    }
}

impl ShotEdits {
    pub fn frames_needed(&self) -> Result<u32, String> {
        if self.steps < 2 {
            return Err("synth: --steps must be >= 2".into());
        }
        self.steps
            .checked_mul(2)
            .and_then(|n| n.checked_sub(1))
            .and_then(|holds| holds.checked_mul(HOLD_FRAMES + RAMP_FRAMES))
            .and_then(|n| n.checked_sub(RAMP_FRAMES))
            .ok_or_else(|| "synth: --steps: sweep frame count overflows".into())
    }

    pub fn hold_centres(&self) -> Result<Vec<u32>, String> {
        let needed = self.frames_needed()?;
        Ok((HOLD_FRAMES / 2..needed)
            .step_by((HOLD_FRAMES + RAMP_FRAMES) as usize)
            .collect())
    }

    pub fn validate(&self, motion: Motion, frames: u32) -> Result<(), String> {
        let (lo, hi) = self.focal_range_px;
        if !lo.is_finite() || !hi.is_finite() || lo < 1800.0 || hi > 36000.0 || lo >= hi {
            return Err(
                "synth: --focal-range needs 1800 <= LO < HI <= 36000 pixels (base optics range)"
                    .into(),
            );
        }
        if self
            .focal_px
            .is_some_and(|f| !f.is_finite() || !(1800.0..=36000.0).contains(&f))
        {
            return Err("synth: --focal needs 1800..36000 pixels (base optics range)".into());
        }
        if self
            .aim
            .is_some_and(|a| !a.x.is_finite() || !a.y.is_finite())
        {
            return Err("synth: --aim needs finite X,Y metres".into());
        }
        if self.occluders_follow_aim && self.aim.is_none() {
            return Err("synth: --occluders-follow-aim needs --aim".into());
        }
        if self
            .extender
            .is_some_and(|f| !f.is_finite() || f < 1.0 || !(36000.0 * f).is_finite())
        {
            return Err(
                "synth: --extender needs a finite factor >= 1 with finite extended focal range"
                    .into(),
            );
        }
        if motion == Motion::Sweep {
            if self.focal_px.is_some() {
                return Err(
                    "synth: --focal is for non-sweep paths; use --focal-range for sweep".into(),
                );
            }
            let needed = self.frames_needed()?;
            if frames < needed {
                return Err(format!(
                    "synth: sweep needs {needed} frames; --frames is {frames}"
                ));
            }
        }
        Ok(())
    }
}

/// `--surface flat|crown[:<height_m>]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SurfaceChoice {
    Flat,
    /// A crown; `None` draws the height from the seed (0.1 to 0.45 m).
    Crown(Option<f64>),
}

/// Command-line choices that shape the generated [`ShotSpec`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Options {
    pub motion: Motion,
    pub occluders: u32,
    pub surface: SurfaceChoice,
    /// Gaussian noise on Y', 10-bit codes; `0.0` disables noise.
    pub noise_sigma_y: f64,
    pub blur: bool,
    pub shadows: bool,
    /// The floor (card M2-11): turf, or a hardwood court with gloss.
    pub floor: FloorKind,
    /// `--gloss`; `None` is the floor's default (0.3 for hardwood, none for
    /// turf, which has no gloss model).
    pub gloss: Option<f64>,
}

impl Default for Options {
    fn default() -> Options {
        Options {
            motion: Motion::Mixed,
            occluders: 8,
            surface: SurfaceChoice::Crown(None),
            noise_sigma_y: 3.0,
            blur: true,
            shadows: true,
            floor: FloorKind::Turf,
            gloss: None,
        }
    }
}

impl Options {
    /// The gloss in force: `--gloss`, else the floor's default.
    pub fn gloss_level(&self) -> f64 {
        match (self.gloss, self.floor) {
            (Some(g), _) => g,
            (None, FloorKind::Hardwood) => DEFAULT_GLOSS,
            (None, FloorKind::Turf) => 0.0,
        }
    }
}

/// One key of the camera path: where the camera aims on the surface and
/// its focal length, at a time. Keys are uniformly spaced in time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AimKey {
    pub t_s: f64,
    pub aim: Xy,
    pub ln_focal: f64,
}

/// The camera path: Catmull-Rom interpolation of the aim point and of
/// `ln(focal)` between uniformly spaced keys, clamped at both ends.
#[derive(Clone, Debug, PartialEq)]
pub struct AimPath {
    pub keys: Vec<AimKey>,
}

fn catmull_rom(p0: f64, p1: f64, p2: f64, p3: f64, s: f64) -> f64 {
    let m1 = 0.5 * (p2 - p0);
    let m2 = 0.5 * (p3 - p1);
    let s2 = s * s;
    let s3 = s2 * s;
    (2.0 * s3 - 3.0 * s2 + 1.0) * p1
        + (s3 - 2.0 * s2 + s) * m1
        + (-2.0 * s3 + 3.0 * s2) * p2
        + (s3 - s2) * m2
}

impl AimPath {
    /// Aim point and focal length at `t_s`.
    pub fn at(&self, t_s: f64) -> (Xy, f64) {
        let n = self.keys.len();
        let Some(first) = self.keys.first() else {
            return (Xy::default(), 3000.0);
        };
        if n == 1 || t_s <= first.t_s {
            return (first.aim, first.ln_focal.exp());
        }
        let last = self.keys[n - 1];
        if t_s >= last.t_s {
            return (last.aim, last.ln_focal.exp());
        }
        // Uniform spacing: locate the segment directly.
        let dt = (last.t_s - first.t_s) / (n - 1) as f64;
        let f = ((t_s - first.t_s) / dt).floor();
        let k = (f as usize).min(n - 2);
        let s = ((t_s - first.t_s) / dt - k as f64).clamp(0.0, 1.0);
        // Per-frame sweep keys reproduce frame truth exactly. Legacy paths
        // retain their original arithmetic (and output bytes).
        if self.keys[1].t_s == frame_time_s(1) {
            if t_s == self.keys[k].t_s {
                return (self.keys[k].aim, self.keys[k].ln_focal.exp());
            }
            if t_s == self.keys[k + 1].t_s {
                return (self.keys[k + 1].aim, self.keys[k + 1].ln_focal.exp());
            }
        }
        let at = |i: isize| self.keys[i.clamp(0, (n - 1) as isize) as usize];
        let (k0, k1, k2, k3) = (
            at(k as isize - 1),
            at(k as isize),
            at(k as isize + 1),
            at(k as isize + 2),
        );
        let x = catmull_rom(k0.aim.x, k1.aim.x, k2.aim.x, k3.aim.x, s);
        let y = catmull_rom(k0.aim.y, k1.aim.y, k2.aim.y, k3.aim.y, s);
        let lf = catmull_rom(k0.ln_focal, k1.ln_focal, k2.ln_focal, k3.ln_focal, s);
        (Xy::new(x, y), lf.exp())
    }
}

/// A generic upright occluder ("player", D4.6): a vertical capsule body
/// standing on the surface plus a sphere head, in solid colours, moving on
/// a piecewise-linear path.
#[derive(Clone, Debug, PartialEq)]
pub struct OccluderSpec {
    pub id: u32,
    pub body_radius_m: f64,
    /// Height of the top of the body capsule above the base.
    pub shoulder_height_m: f64,
    pub head_radius_m: f64,
    pub body_rgb: [f64; 3],
    pub head_rgb: [f64; 3],
    /// `(t_s, position)` keys, ascending in time; linear in between,
    /// clamped outside.
    pub keys: Vec<(f64, Xy)>,
}

/// Where an occluder is at one instant.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OccluderState {
    pub id: u32,
    /// Base (foot) position on the surface.
    pub base: FieldPoint,
    pub vx_mps: f64,
    pub vy_mps: f64,
}

impl OccluderSpec {
    /// Base position and velocity at `t_s` on `surface`.
    pub fn state_at(&self, t_s: f64, surface: &SurfaceModel) -> OccluderState {
        let (xy, vx, vy) = self.position_at(t_s);
        OccluderState {
            id: self.id,
            base: surface.point(SurfacePoint::new(xy.x, xy.y)),
            vx_mps: vx,
            vy_mps: vy,
        }
    }

    fn position_at(&self, t_s: f64) -> (Xy, f64, f64) {
        let n = self.keys.len();
        let Some(&(t0, p0)) = self.keys.first() else {
            return (Xy::default(), 0.0, 0.0);
        };
        if n == 1 || t_s <= t0 {
            return (p0, 0.0, 0.0);
        }
        let (tl, pl) = self.keys[n - 1];
        if t_s >= tl {
            return (pl, 0.0, 0.0);
        }
        for w in self.keys.windows(2) {
            let (ta, pa) = w[0];
            let (tb, pb) = w[1];
            if t_s <= tb {
                let d = tb - ta;
                if d <= 0.0 {
                    return (pb, 0.0, 0.0);
                }
                let s = (t_s - ta) / d;
                return (
                    Xy::new(pa.x + s * (pb.x - pa.x), pa.y + s * (pb.y - pa.y)),
                    (pb.x - pa.x) / d,
                    (pb.y - pa.y) / d,
                );
            }
        }
        (pl, 0.0, 0.0)
    }

    /// Total height of the shape above its base.
    pub fn height_m(&self) -> f64 {
        self.shoulder_height_m + 2.0 * self.head_radius_m
    }

    /// Horizontal radius of the shape.
    pub fn radius_m(&self) -> f64 {
        self.body_radius_m.max(self.head_radius_m)
    }
}

/// One soft-edged half-plane shadow across the field (D4.5).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StadiumShadow {
    /// Unit normal in the surface plane pointing into the shadow.
    pub normal: Xy,
    /// The edge is `dot(p, normal) = offset_m`.
    pub offset_m: f64,
    pub penumbra_m: f64,
    /// Fraction of light removed inside the shadow.
    pub darkening: f64,
}

/// Shadow settings (D4.5). Shadows never enter the matte.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShadowSpec {
    pub enabled: bool,
    pub stadium: Option<StadiumShadow>,
    /// Soft contact shadow under each occluder: Gaussian radius and
    /// darkening at the centre.
    pub contact_radius_m: f64,
    pub contact_darkening: f64,
}

/// Gaussian code noise added after compositing (D4.8).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseSpec {
    pub sigma_y_codes: f64,
    pub sigma_c_codes: f64,
}

/// Shutter and motion blur (D4.7).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ShutterSpec {
    /// Open time, seconds (1/120 s is 180 degrees at 59.94).
    pub open_s: f64,
    /// `false` forces one subframe at `t_s` (`--no-blur`).
    pub blur: bool,
    /// About one subframe per this much predicted image motion.
    pub px_per_subframe: f64,
    pub max_subframes: u32,
}

/// Turf, surround and sky shading parameters (D4.4).
#[derive(Clone, Debug, PartialEq)]
pub struct TurfSpec {
    pub base_rgb: [f64; 3],
    pub variation_amp: f64,
    pub variation_wavelength_m: f64,
    /// Mowing stripes: bands along `x` of this width, alternating.
    pub stripe_pitch_m: f64,
    pub stripe_contrast: f64,
    pub stripe_phase_m: f64,
    pub texture_amp: f64,
    pub texture_wavelengths_m: Vec<f64>,
    pub surround_rgb: [f64; 3],
    pub surround_amp: f64,
    pub sky_low_rgb: [f64; 3],
    pub sky_high_rgb: [f64; 3],
    /// White paint in the full render.
    pub paint_rgb: [f64; 3],
}

/// A generic logo shape (D6: no letters, no marks).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LogoShape {
    Ring {
        outer_m: f64,
        inner_m: f64,
    },
    Diamond {
        half_x_m: f64,
        half_y_m: f64,
    },
    /// A generated test image (`notele-tools testimage`, card M2-12) over
    /// the axis-aligned rectangle `centre +- half` (card M2-14): image
    /// column `u` runs along `+x`, row `v` toward `-y` (SPEC §9.1), the
    /// texels regenerated in the renderer from `seed` and the size, so no
    /// file is needed and `clip.json` carries the recipe (D-036 c).
    Image {
        seed: u64,
        width: u32,
        height: u32,
        half_x_m: f64,
        half_y_m: f64,
    },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogoSpec {
    pub centre: Xy,
    pub shape: LogoShape,
    pub rgb: [f64; 3],
}

/// Generator-owned dressing (D6).
#[derive(Clone, Debug, PartialEq)]
pub struct DressingSpec {
    pub end_zones: bool,
    pub end_zone_rgb: [f64; 3],
    pub logos: Vec<LogoSpec>,
    /// Stroke of a glyph box's outline frame as a fraction of its short side.
    pub numeral_stroke_fraction: f64,
}

/// A step change of the mount's attitude at `t_s` (card M1-05,
/// `SYN-GATEOFF` "mount shift"): from `t_s` on, the true attitude is the
/// nominal one plus these angles, while pan and tilt keep following the
/// path as aimed from the nominal mount, so the picture jumps the way a
/// knocked head does. The ground truth records the true mount per frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MountShift {
    pub t_s: f64,
    pub d_roll_rad: f64,
    pub d_pitch_rad: f64,
}

/// A range extender switched in at `t_s` (card M1-05, `SYN-GATEOFF`
/// "extender"): from `t_s` on, the focal length is `factor` times the
/// path's, through a profile whose samples are the base optics' scaled by
/// `factor` (same distortion coefficients in normalised coordinates).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Extender {
    pub t_s: f64,
    pub factor: f64,
}

/// A slow drift of the mount's attitude (card M2-14, `SYN-BB-GATEOFF`
/// "drift"): from `t_s` on, the true attitude is the nominal one plus
/// `rate * (t - t_s)` per axis, while pan and tilt keep following the path
/// as aimed from the nominal mount. The ground truth records the true
/// mount per frame and the view displacement against frame 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MountDrift {
    pub t_s: f64,
    pub roll_rate_rad_s: f64,
    pub pitch_rate_rad_s: f64,
}

/// A sinusoidal shake of the mount's attitude (card M2-14,
/// `SYN-BB-GATEOFF` "shake"): from `t_s` on, pitch adds
/// `amp * sin(2 pi hz (t - t_s))` and roll `amp * roll_share * cos(...)`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MountShake {
    pub t_s: f64,
    pub amp_rad: f64,
    pub hz: f64,
    pub roll_share: f64,
}

/// Lighting flicker on a court (card M2-14, ACCEPTANCE §10.1
/// `SYN-BB-STATIC` "lighting flicker"): the court lights' output in frame
/// `n` is `1 + amp * sin(2 pi hz t_n + phase_rad)` times the steady level,
/// `t_n` the frame time. One gain per frame: it stands for the light the
/// shutter integrated in that frame, so the residual beat of the lamps'
/// ripple against the frame rate is what shows. The gain scales the
/// floor's illumination and the lights' highlights in the gloss; the
/// players, the surround and the mirrored arena are not lit by the model
/// and stay as they are. The ground truth records the gain per frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightFlicker {
    pub amp: f64,
    pub hz: f64,
    pub phase_rad: f64,
}

impl LightFlicker {
    /// The light gain at time `t_s`.
    pub fn gain_at(&self, t_s: f64) -> f64 {
        1.0 + self.amp * (std::f64::consts::TAU * self.hz * t_s + self.phase_rad).sin()
    }
}

/// A generic crowd texture on the surround (card M1-05, `SYN-GATEOFF`
/// "crowd"): beyond `margin_m` outside the field extent the surround is
/// cells of `cell_m` with colours drawn from a fixed palette by the counter
/// hash. Generic shapes only: no letters, no marks.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CrowdSpec {
    pub margin_m: f64,
    pub cell_m: f64,
}

/// Everything that defines a clip apart from the sport preset.
#[derive(Clone, Debug, PartialEq)]
pub struct ShotSpec {
    pub seed: u64,
    /// Suppress actors after recipe generation, retaining them solely for
    /// identical shutter sample scheduling in the played/plate twins.
    pub empty_floor: bool,
    pub frames: u32,
    pub motion: Motion,
    pub raster: ImageSize,
    pub mount: CameraMount,
    pub optics: LensProfile,
    pub surface: SurfaceModel,
    pub path: AimPath,
    pub occluders: Vec<OccluderSpec>,
    pub shadow: ShadowSpec,
    pub noise: NoiseSpec,
    pub shutter: ShutterSpec,
    pub turf: TurfSpec,
    pub dressing: DressingSpec,
    pub mount_shift: Option<MountShift>,
    pub extender: Option<Extender>,
    pub crowd: Option<CrowdSpec>,
    /// The court floor (card M2-11): `Some` for a hardwood floor, `None`
    /// for turf.
    pub court: Option<CourtSpec>,
    /// Locked-camera disturbances (card M2-14); `None` on every generated
    /// shot, set by the suite builder.
    pub mount_drift: Option<MountDrift>,
    pub mount_shake: Option<MountShake>,
    /// Lighting flicker (card M2-14); `None` on every generated shot, set
    /// by the suite builder on court rows only.
    pub light_flicker: Option<LightFlicker>,
    /// Exact requested sweep recipe; ln/exp is not bit-invertible, so the
    /// metadata must not be reconstructed from rounded path focals.
    sweep: Option<ShotEdits>,
    /// The box the player draw clamps to (`|x| <= .0`, `|y| <= .1`);
    /// `Some` on a court only (D-062).
    occluder_clamp_m: Option<(f64, f64)>,
    /// The shift `--occluders-follow-aim` applied to every player key.
    occluder_shift_m: Option<Xy>,
}

/// Independent sensor draw for an operator's later empty-floor exposure.
/// Only noise uses this XOR; material and all recipe RNG streams keep seed.
pub const EMPTY_FLOOR_NOISE_XOR: u64 = 0x504c_4154_455f_4e4f;

const DEG: f64 = std::f64::consts::PI / 180.0;

/// The share of court seeds whose camera is on the high side; the rest are
/// at the low end (D-038 g). The court draw's first value decides it.
const COURT_HIGH_SIDE_FRACTION: f64 = 0.6;

/// The synthetic zoom optics of D9: barrel at the wide end falling toward
/// zero at the tele end.
pub fn synthetic_optics(rng: &mut SplitMix64) -> LensProfile {
    LensProfile {
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(
            960.0 + rng.range(-4.0, 4.0),
            540.0 + rng.range(-4.0, 4.0),
        ),
        samples: vec![
            LensSample {
                focal_px: 1800.0,
                distortion: RadialDistortion {
                    k1: -0.06,
                    k2: 0.004,
                },
            },
            LensSample {
                focal_px: 3600.0,
                distortion: RadialDistortion {
                    k1: -0.03,
                    k2: 0.002,
                },
            },
            LensSample {
                focal_px: 7200.0,
                distortion: RadialDistortion {
                    k1: -0.012,
                    k2: 0.0005,
                },
            },
            LensSample {
                focal_px: 14400.0,
                distortion: RadialDistortion {
                    k1: -0.005,
                    k2: 0.0,
                },
            },
            LensSample {
                focal_px: 36000.0,
                distortion: RadialDistortion {
                    k1: -0.002,
                    k2: 0.0,
                },
            },
        ],
        focal_range_px: (1800.0, 36000.0),
        max_valid_radius: 0.9,
    }
}

const BODY_PALETTE: [[f64; 3]; 8] = [
    [0.85, 0.10, 0.10],
    [0.10, 0.20, 0.80],
    [0.95, 0.95, 0.95],
    [0.95, 0.80, 0.10],
    [0.08, 0.08, 0.08],
    [0.50, 0.05, 0.50],
    [0.05, 0.60, 0.30],
    [1.00, 0.50, 0.00],
];

const HEAD_PALETTE: [[f64; 3]; 3] = [[0.85, 0.65, 0.50], [0.55, 0.35, 0.22], [0.95, 0.80, 0.70]];

const FILL_PALETTE: [[f64; 3]; 4] = [
    [0.55, 0.08, 0.10],
    [0.10, 0.15, 0.50],
    [0.05, 0.30, 0.15],
    [0.45, 0.25, 0.05],
];

impl ShotSpec {
    /// Apply only after generation has consumed all legacy random draws.
    pub fn apply_calibration(&mut self, edits: &ShotEdits) -> Result<(), String> {
        edits.validate(self.motion, self.frames)?;
        let first = self
            .path
            .keys
            .first()
            .copied()
            .ok_or("synth: empty aim path")?;
        if self.motion == Motion::Sweep {
            let holds = edits.steps * 2 - 1;
            let (lo, hi) = (edits.focal_range_px.0.ln(), edits.focal_range_px.1.ln());
            let level = |h: u32| {
                lo + f64::from(h.min(holds - 1 - h)) / f64::from(edits.steps - 1) * (hi - lo)
            };
            let mut keys = Vec::with_capacity(self.frames as usize);
            for n in 0..self.frames {
                let h = (n / (HOLD_FRAMES + RAMP_FRAMES)).min(holds - 1);
                let phase = n % (HOLD_FRAMES + RAMP_FRAMES);
                let lf = if phase < HOLD_FRAMES || h + 1 == holds {
                    level(h)
                } else {
                    let t = f64::from(phase - HOLD_FRAMES + 1) / f64::from(RAMP_FRAMES + 1);
                    level(h) + t * t * (3.0 - 2.0 * t) * (level(h + 1) - level(h))
                };
                keys.push(AimKey {
                    t_s: frame_time_s(n),
                    aim: edits.aim.unwrap_or(first.aim),
                    ln_focal: lf,
                });
            }
            self.path = AimPath { keys };
            self.sweep = Some(*edits);
        } else {
            for key in &mut self.path.keys {
                if let Some(aim) = edits.aim {
                    // Preserve the drawn motion relative to its starting aim.
                    key.aim = Xy::new(
                        aim.x + (key.aim.x - first.aim.x),
                        aim.y + (key.aim.y - first.aim.y),
                    );
                }
                if let Some(focal) = edits.focal_px {
                    key.ln_focal = focal.ln() + (key.ln_focal - first.ln_focal);
                }
            }
        }
        if edits.occluders_follow_aim {
            self.follow_aim(first.aim, edits)?;
        }
        if let Some(factor) = edits.extender {
            self.extender = Some(Extender { t_s: 0.0, factor });
        }
        self.empty_floor = edits.empty_floor;
        if let Some(flicker) = edits.light_flicker {
            if self.court.is_none() || edits.empty_floor {
                return Err("synth: flicker needs a played court clip".into());
            }
            self.light_flicker = Some(flicker);
        }
        Ok(())
    }

    /// D-062: shift every player key by the camera path's aim shift
    /// (`aim - drawn first aim`), then clamp it to the draw's court box.
    /// Uses no RNG, so every other draw is unchanged.
    fn follow_aim(&mut self, drawn_aim: Xy, edits: &ShotEdits) -> Result<(), String> {
        let aim = edits
            .aim
            .ok_or("synth: --occluders-follow-aim needs --aim")?;
        let (cx, cy) = match (self.court.as_ref(), self.occluder_clamp_m) {
            (Some(_), Some(c)) => c,
            _ => return Err("synth: --occluders-follow-aim needs a hardwood court".into()),
        };
        let shift = Xy::new(aim.x - drawn_aim.x, aim.y - drawn_aim.y);
        for o in &mut self.occluders {
            for (_, p) in &mut o.keys {
                *p = Xy::new(
                    (p.x + shift.x).clamp(-cx, cx),
                    (p.y + shift.y).clamp(-cy, cy),
                );
            }
        }
        self.occluder_shift_m = Some(shift);
        Ok(())
    }

    /// The shift `--occluders-follow-aim` applied to the players, if any.
    pub fn occluder_shift(&self) -> Option<Xy> {
        self.occluder_shift_m
    }

    /// The validated sweep recipe, preserving requested numbers exactly.
    pub fn sweep_json(&self) -> Option<serde_json::Value> {
        if self.motion != Motion::Sweep {
            return None;
        }
        let edits = self.sweep?;
        Some(serde_json::json!({
            "steps": edits.steps,
            "focal_range_px": [edits.focal_range_px.0, edits.focal_range_px.1],
            "hold_frames": HOLD_FRAMES,
            "ramp_frames": RAMP_FRAMES,
            "hold_centres": edits.hold_centres().ok()?,
        }))
    }

    /// Derives the whole shot from the seed, the field's dimensions and the
    /// command-line options. Every value is a fixed function of
    /// `(seed, frames, dims, opts)`. A hardwood floor takes
    /// [`generate_court`](Self::generate_court); the turf draw order is the
    /// M1-04 one, unchanged.
    pub fn generate(seed: u64, frames: u32, dims: FieldDims, opts: &Options) -> ShotSpec {
        if opts.floor == FloorKind::Hardwood {
            return Self::generate_court(seed, frames, dims, opts);
        }
        let mut rng = SplitMix64::new(seed);
        let hl = dims.half_length_m;
        let hw = dims.half_width_m;

        let mount = CameraMount {
            camera: CameraId("synth".into()),
            rotation_centre: FieldPoint::new(
                rng.range(-8.0, 8.0),
                -(hw + rng.range(25.0, 45.0)),
                rng.range(12.0, 30.0),
            ),
            attitude: MountAttitude {
                roll_rad: rng.range(-0.3, 0.3) * DEG,
                pitch_rad: rng.range(-0.3, 0.3) * DEG,
            },
            nodal_offset_m: 0.15,
        };
        let optics = synthetic_optics(&mut rng);

        let crown_draw = rng.range(0.1, 0.45);
        let surface = match opts.surface {
            SurfaceChoice::Flat => SurfaceModel::Flat,
            SurfaceChoice::Crown(h) => SurfaceModel::Crown(CrownProfile {
                crown_height_m: h.unwrap_or(crown_draw),
                half_width_m: hw,
            }),
        };

        let duration_s = frame_time_s(frames.max(1));
        let path = generate_path(&mut rng, opts.motion, duration_s, hl, hw, (2500.0, 6000.0));

        let occluders = generate_occluders(
            &mut rng,
            opts.occluders,
            &path,
            duration_s,
            &OccluderDraw::football(hl, hw),
        );

        let angle = rng.range(0.0, std::f64::consts::TAU);
        let shadow = ShadowSpec {
            enabled: opts.shadows,
            stadium: Some(StadiumShadow {
                normal: Xy::new(angle.cos(), angle.sin()),
                offset_m: rng.range(-0.4, 0.4) * hw,
                penumbra_m: 3.0,
                darkening: 0.45,
            }),
            contact_radius_m: 0.45,
            contact_darkening: 0.5,
        };

        let noise = NoiseSpec {
            sigma_y_codes: opts.noise_sigma_y,
            sigma_c_codes: opts.noise_sigma_y * 2.0 / 3.0,
        };
        let shutter = ShutterSpec {
            open_s: 1.0 / 120.0,
            blur: opts.blur,
            px_per_subframe: 0.5,
            max_subframes: 32,
        };

        let tint = rng.range(-0.02, 0.02);
        let stripe_pitch_m = rng.range(4.0, 5.5);
        let turf = TurfSpec {
            base_rgb: [0.16 + tint, 0.42 - tint, 0.14],
            variation_amp: 0.06,
            variation_wavelength_m: 7.0,
            stripe_pitch_m,
            stripe_contrast: 0.08,
            stripe_phase_m: rng.range(0.0, stripe_pitch_m),
            texture_amp: 0.05,
            texture_wavelengths_m: vec![0.6, 0.3, 0.15],
            surround_rgb: [0.35, 0.33, 0.30],
            surround_amp: 0.04,
            sky_low_rgb: [0.30, 0.30, 0.33],
            sky_high_rgb: [0.62, 0.68, 0.80],
            paint_rgb: [0.96, 0.96, 0.95],
        };

        let fill = FILL_PALETTE[(rng.next_u64() % 4) as usize];
        let dressing = DressingSpec {
            end_zones: true,
            end_zone_rgb: fill,
            logos: vec![
                LogoSpec {
                    centre: Xy::new(0.0, 0.0),
                    shape: LogoShape::Ring {
                        outer_m: 3.2,
                        inner_m: 2.5,
                    },
                    rgb: [0.95, 0.85, 0.20],
                },
                LogoSpec {
                    centre: Xy::new(0.0, 0.0),
                    shape: LogoShape::Diamond {
                        half_x_m: 1.6,
                        half_y_m: 1.0,
                    },
                    rgb: [0.10, 0.20, 0.60],
                },
            ],
            numeral_stroke_fraction: 1.0 / 6.0,
        };

        ShotSpec {
            seed,
            empty_floor: false,
            frames,
            motion: opts.motion,
            raster: optics.raster,
            mount,
            optics,
            surface,
            path,
            occluders,
            shadow,
            noise,
            shutter,
            turf,
            dressing,
            mount_shift: None,
            extender: None,
            crowd: None,
            court: None,
            mount_drift: None,
            mount_shake: None,
            light_flicker: None,
            sweep: None,
            occluder_clamp_m: None,
            occluder_shift_m: None,
        }
    }

    /// Whether [`generate_court`](Self::generate_court) puts this seed's
    /// camera on the high side (`true`) or at the low end (`false`). It is
    /// the draw's first value, read without building the shot (D-066: the
    /// repair's regression-shaped rows take seeds whose camera is of the
    /// same kind as their regression row's).
    pub fn court_camera_high_side(seed: u64) -> bool {
        SplitMix64::new(seed).unit() < COURT_HIGH_SIDE_FRACTION
    }

    /// The court shot (card M2-11, D-038): a camera from a high side or a
    /// low end position, a flat floor, the court's lights, paint and gloss,
    /// players in jerseys that on some seeds come from the floor paint, the
    /// same optics, path and shutter as the turf shot, no stadium shadow.
    /// `opts.surface` must be flat (a court is flat, SPEC §4.2); `main`
    /// refuses a crown before this is reached, and a `Crown(None)` default
    /// is read as flat here.
    pub fn generate_court(seed: u64, frames: u32, dims: FieldDims, opts: &Options) -> ShotSpec {
        let mut rng = SplitMix64::new(seed);
        let hl = dims.half_length_m;
        let hw = dims.half_width_m;

        let high_side = rng.unit() < COURT_HIGH_SIDE_FRACTION;
        let rotation_centre = if high_side {
            FieldPoint::new(
                rng.range(-0.25, 0.25) * hl,
                -(hw + rng.range(5.0, 12.0)),
                rng.range(4.5, 10.0),
            )
        } else {
            let side = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
            FieldPoint::new(
                side * (hl + rng.range(3.0, 8.0)),
                rng.range(-3.0, 3.0),
                rng.range(1.8, 3.5),
            )
        };
        let mount = CameraMount {
            camera: CameraId("synth".into()),
            rotation_centre,
            attitude: MountAttitude {
                roll_rad: rng.range(-0.3, 0.3) * DEG,
                pitch_rad: rng.range(-0.3, 0.3) * DEG,
            },
            nodal_offset_m: 0.15,
        };
        let optics = synthetic_optics(&mut rng);
        let surface = SurfaceModel::Flat;

        let duration_s = frame_time_s(frames.max(1));
        let path = generate_path(&mut rng, opts.motion, duration_s, hl, hw, (1800.0, 4500.0));

        let court = CourtSpec::generate(&mut rng, dims, opts.gloss_level());

        let fill = logo_colours(&mut rng, &court);
        let logos = vec![
            LogoSpec {
                centre: Xy::new(0.0, 0.0),
                shape: LogoShape::Diamond {
                    half_x_m: 1.2,
                    half_y_m: 0.8,
                },
                rgb: fill.0,
            },
            LogoSpec {
                centre: Xy::new(-0.4 * hl, 0.6 * hw),
                shape: LogoShape::Ring {
                    outer_m: 0.9,
                    inner_m: 0.55,
                },
                rgb: fill.1,
            },
            LogoSpec {
                centre: Xy::new(0.4 * hl, 0.6 * hw),
                shape: LogoShape::Ring {
                    outer_m: 0.9,
                    inner_m: 0.55,
                },
                rgb: fill.1,
            },
        ];
        let dressing = DressingSpec {
            end_zones: false,
            end_zone_rgb: fill.0,
            logos,
            numeral_stroke_fraction: 1.0 / 6.0,
        };

        // Jerseys: from the floor paint on about half the seeds.
        let jerseys = if rng.unit() < 0.5 {
            court.jersey_palette(&[fill.0, fill.1])
        } else {
            BODY_PALETTE.to_vec()
        };
        let draw = OccluderDraw::court(hl, hw, jerseys);
        let occluders = generate_occluders(&mut rng, opts.occluders, &path, duration_s, &draw);

        let shadow = ShadowSpec {
            enabled: opts.shadows,
            stadium: None,
            contact_radius_m: 0.40,
            contact_darkening: 0.35,
        };
        let noise = NoiseSpec {
            sigma_y_codes: opts.noise_sigma_y,
            sigma_c_codes: opts.noise_sigma_y * 2.0 / 3.0,
        };
        let shutter = ShutterSpec {
            open_s: 1.0 / 120.0,
            blur: opts.blur,
            px_per_subframe: 0.5,
            max_subframes: 32,
        };
        // The turf block carries the surround, the arena interior above the
        // horizon and the (unused) white paint colour; the floor itself is
        // the court's.
        let turf = TurfSpec {
            base_rgb: court.hardwood.base_rgb,
            variation_amp: 0.0,
            variation_wavelength_m: 7.0,
            stripe_pitch_m: 4.0,
            stripe_contrast: 0.0,
            stripe_phase_m: 0.0,
            texture_amp: 0.0,
            texture_wavelengths_m: Vec::new(),
            surround_rgb: [0.20, 0.19, 0.19],
            surround_amp: 0.06,
            sky_low_rgb: [0.14, 0.14, 0.15],
            sky_high_rgb: [0.07, 0.07, 0.08],
            paint_rgb: court.paint.line_rgb,
        };

        ShotSpec {
            seed,
            empty_floor: false,
            frames,
            motion: opts.motion,
            raster: optics.raster,
            mount,
            optics,
            surface,
            path,
            occluders,
            shadow,
            noise,
            shutter,
            turf,
            dressing,
            mount_shift: None,
            extender: None,
            crowd: None,
            court: Some(court),
            mount_drift: None,
            mount_shake: None,
            light_flicker: None,
            sweep: None,
            occluder_clamp_m: Some(draw.clamp_m),
            occluder_shift_m: None,
        }
    }

    /// The true mount at `t_s`: the nominal mount, plus the mount shift
    /// once it has happened, the drift since it began and the shake.
    pub fn mount_at(&self, t_s: f64) -> CameraMount {
        let mut m = self.mount.clone();
        if let Some(s) = self.mount_shift
            && t_s >= s.t_s
        {
            m.attitude.roll_rad += s.d_roll_rad;
            m.attitude.pitch_rad += s.d_pitch_rad;
        }
        if let Some(d) = self.mount_drift
            && t_s >= d.t_s
        {
            m.attitude.roll_rad += d.roll_rate_rad_s * (t_s - d.t_s);
            m.attitude.pitch_rad += d.pitch_rate_rad_s * (t_s - d.t_s);
        }
        if let Some(s) = self.mount_shake
            && t_s >= s.t_s
        {
            let phase = std::f64::consts::TAU * s.hz * (t_s - s.t_s);
            m.attitude.pitch_rad += s.amp_rad * phase.sin();
            m.attitude.roll_rad += s.amp_rad * s.roll_share * phase.cos();
        }
        m
    }

    /// The court lights' gain in frame `n` ([`LightFlicker`]); 1 without
    /// flicker.
    pub fn light_gain(&self, n: u32) -> f64 {
        self.light_flicker
            .map_or(1.0, |f| f.gain_at(frame_time_s(n)))
    }

    /// The optics in use at `t_s`: the base optics, or the extended ones
    /// once the extender is in.
    pub fn optics_at(&self, t_s: f64) -> LensProfile {
        match self.extender {
            Some(e) if t_s >= e.t_s => {
                let mut o = self.optics.clone();
                for s in &mut o.samples {
                    s.focal_px *= e.factor;
                }
                o.focal_range_px = (o.focal_range_px.0 * e.factor, o.focal_range_px.1 * e.factor);
                o
            }
            _ => self.optics.clone(),
        }
    }

    /// Pan, tilt and focal at `t_s` (SPEC §4.5): the aim direction in the
    /// head frame from the rotation centre to the aim point on the surface,
    /// aimed from the nominal mount, times the extender's factor once it is
    /// in.
    pub fn ptz_at(&self, t_s: f64) -> Ptz {
        let mut p = self.aimed_ptz_at(t_s);
        if let Some(e) = self.extender
            && t_s >= e.t_s
        {
            p.focal_px *= e.factor;
        }
        p
    }

    fn aimed_ptz_at(&self, t_s: f64) -> Ptz {
        let (aim, focal) = self.path.at(t_s);
        let target = self.surface.point(SurfacePoint::new(aim.x, aim.y));
        let v = self
            .mount
            .attitude
            .matrix()
            .apply_transpose(target.minus(self.mount.rotation_centre).to_array());
        let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let (fmin, fmax) = self.optics.focal_range_px;
        Ptz {
            pan_rad: v[0].atan2(v[1]),
            tilt_rad: (-v[2] / len).clamp(-1.0, 1.0).asin(),
            focal_px: focal.clamp(fmin, fmax),
        }
    }

    /// The camera at `t_s` with the optics' distortion at that focal length
    /// (the true mount and the optics in use at `t_s`).
    pub fn camera_at(&self, t_s: f64) -> Option<CameraModel> {
        CameraModel::from_profile(self.mount_at(t_s), &self.optics_at(t_s), self.ptz_at(t_s))
    }

    /// Replaces the generated side logos with test images in `boxes`
    /// (card M2-14: the sport data's default logo regions, `(x0, y0, x1,
    /// y1)` in surface metres), image `k` from `seeds[k]` at `sizes[k]`.
    /// The centre logo stays. Boxes that are empty or not finite are
    /// skipped.
    pub fn place_image_logos(&mut self, boxes: &[(f64, f64, f64, f64)], seeds: &[(u64, u32, u32)]) {
        self.dressing
            .logos
            .retain(|l| !matches!(l.shape, LogoShape::Ring { .. }));
        for (k, &(x0, y0, x1, y1)) in boxes.iter().enumerate() {
            let ok = [x0, y0, x1, y1].iter().all(|v| v.is_finite()) && x1 > x0 && y1 > y0;
            let Some(&(seed, width, height)) = seeds.get(k) else {
                break;
            };
            if !ok {
                continue;
            }
            self.dressing.logos.push(LogoSpec {
                centre: Xy::new(0.5 * (x0 + x1), 0.5 * (y0 + y1)),
                shape: LogoShape::Image {
                    seed,
                    width,
                    height,
                    half_x_m: 0.5 * (x1 - x0),
                    half_y_m: 0.5 * (y1 - y0),
                },
                rgb: [0.0; 3],
            });
        }
    }

    /// The image logos of the shot, in dressing order: `(seed, width,
    /// height)` each.
    pub fn image_logos(&self) -> Vec<(u64, u32, u32)> {
        self.dressing
            .logos
            .iter()
            .filter_map(|l| match l.shape {
                LogoShape::Image {
                    seed,
                    width,
                    height,
                    ..
                } => Some((seed, width, height)),
                _ => None,
            })
            .collect()
    }

    pub fn sensor_noise_seed(&self) -> u64 {
        if self.empty_floor {
            self.seed ^ EMPTY_FLOOR_NOISE_XOR
        } else {
            self.seed
        }
    }

    pub fn occluder_states_at(&self, t_s: f64) -> Vec<OccluderState> {
        if self.empty_floor {
            return Vec::new();
        }
        self.occluders
            .iter()
            .map(|o| o.state_at(t_s, &self.surface))
            .collect()
    }

    /// The shutter interval of frame `n`, centred on `t_s`.
    pub fn shutter_interval(&self, n: u32) -> (f64, f64) {
        let t = frame_time_s(n);
        let h = 0.5 * self.shutter.open_s;
        (t - h, t + h)
    }

    /// Subframes for frame `n`: about one per `px_per_subframe` of
    /// predicted image motion (camera and occluders) during the shutter,
    /// clamped to `[1, max_subframes]`; 1 without blur.
    pub fn subframe_count(&self, n: u32) -> u32 {
        if !self.shutter.blur {
            return 1;
        }
        let (t0, t1) = self.shutter_interval(n);
        let (Some(c0), Some(c1)) = (self.camera_at(t0), self.camera_at(t1)) else {
            return 1;
        };
        let (aim, _) = self.path.at(frame_time_s(n));
        let mut probes: Vec<FieldPoint> = [
            (0.0, 0.0),
            (10.0, 0.0),
            (-10.0, 0.0),
            (0.0, 6.0),
            (0.0, -6.0),
        ]
        .iter()
        .map(|(dx, dy)| {
            self.surface
                .point(SurfacePoint::new(aim.x + dx, aim.y + dy))
        })
        .collect();
        for o in &self.occluders {
            let s0 = o.state_at(t0, &self.surface);
            let s1 = o.state_at(t1, &self.surface);
            // The occluder's displacement seen by the mid-shutter camera.
            let p0 = FieldPoint::new(s0.base.x, s0.base.y, s0.base.z + 1.0);
            let p1 = FieldPoint::new(s1.base.x, s1.base.y, s1.base.z + 1.0);
            if let (Some(a), Some(b)) = (c0.project(p0), c0.project(p1)) {
                let d = a.distance(b);
                probes.push(FieldPoint::new(p0.x, p0.y, p0.z));
                let extra = (d / self.shutter.px_per_subframe).ceil();
                if extra.is_finite() && extra > f64::from(self.shutter.max_subframes) {
                    return self.shutter.max_subframes;
                }
            }
        }
        let mut motion: f64 = 0.0;
        for p in &probes {
            if let (Some(a), Some(b)) = (c0.project(*p), c1.project(*p)) {
                motion = motion.max(a.distance(b));
            }
        }
        let mut occl: f64 = 0.0;
        for o in &self.occluders {
            let s0 = o.state_at(t0, &self.surface);
            let s1 = o.state_at(t1, &self.surface);
            let p0 = FieldPoint::new(s0.base.x, s0.base.y, s0.base.z + 1.0);
            let p1 = FieldPoint::new(s1.base.x, s1.base.y, s1.base.z + 1.0);
            if let (Some(a), Some(b)) = (c0.project(p0), c0.project(p1)) {
                occl = occl.max(a.distance(b));
            }
        }
        let k = (motion.max(occl) / self.shutter.px_per_subframe).ceil();
        if !k.is_finite() {
            return 1;
        }
        (k as u32).clamp(1, self.shutter.max_subframes)
    }

    /// The `k` subframe times of frame `n`: the centres of `k` equal parts
    /// of the shutter interval.
    pub fn subframe_times(&self, n: u32, k: u32) -> Vec<f64> {
        let (t0, t1) = self.shutter_interval(n);
        let k = k.max(1);
        if k == 1 {
            return vec![frame_time_s(n)];
        }
        (0..k)
            .map(|i| t0 + (t1 - t0) * (f64::from(i) + 0.5) / f64::from(k))
            .collect()
    }
}

fn clamp_aim(p: Xy, hl: f64, hw: f64) -> Xy {
    Xy::new(
        p.x.clamp(-(hl - 5.0), hl - 5.0),
        p.y.clamp(-(hw - 4.0), hw - 4.0),
    )
}

fn generate_path(
    rng: &mut SplitMix64,
    motion: Motion,
    duration_s: f64,
    hl: f64,
    hw: f64,
    focal_px: (f64, f64),
) -> AimPath {
    // Keys every 0.25 s from t = 0 past the end of the clip, so the motion
    // per second does not depend on the clip length.
    const KEY_DT: f64 = 0.25;
    let n_keys = ((duration_s / KEY_DT).ceil() as usize).max(1) + 1;
    let dt = KEY_DT;
    let aim0 = Xy::new(
        rng.range(-0.45 * hl, 0.45 * hl),
        rng.range(-0.3 * hw, 0.3 * hw),
    );
    let f0 = rng.log_range(focal_px.0, focal_px.1);
    let sign = if rng.unit() < 0.5 { -1.0 } else { 1.0 };
    let mut keys = Vec::with_capacity(n_keys);
    match motion {
        Motion::Static | Motion::Sweep => {
            for i in 0..n_keys {
                keys.push(AimKey {
                    t_s: i as f64 * dt,
                    aim: aim0,
                    ln_focal: f0.ln(),
                });
            }
        }
        Motion::Pan => {
            // A steady pan of 4 to 7 m/s of aim travel along the field.
            let speed = sign * rng.range(4.0, 7.0);
            for i in 0..n_keys {
                let t = i as f64 * dt;
                keys.push(AimKey {
                    t_s: t,
                    aim: clamp_aim(Xy::new(aim0.x + speed * t, aim0.y), hl, hw),
                    ln_focal: f0.ln(),
                });
            }
        }
        Motion::Zoom => {
            // A steady zoom in: ln(focal) grows 0.35 to 0.55 per second.
            let rate = rng.range(0.35, 0.55);
            let top = 30_000.0_f64.ln();
            for i in 0..n_keys {
                let t = i as f64 * dt;
                keys.push(AimKey {
                    t_s: t,
                    aim: aim0,
                    ln_focal: (f0.ln() + rate * t).min(top),
                });
            }
        }
        Motion::Whip => {
            // Hold, then cross about 25 m of field in two key intervals,
            // then hold.
            let b = clamp_aim(
                Xy::new(aim0.x + sign * 25.0, aim0.y + rng.range(-3.0, 3.0)),
                hl,
                hw,
            );
            let start = (n_keys as f64 * 0.4).floor() as usize;
            for i in 0..n_keys {
                let aim = if i <= start {
                    aim0
                } else if i >= start + 2 {
                    b
                } else {
                    Xy::new(0.5 * (aim0.x + b.x), 0.5 * (aim0.y + b.y))
                };
                keys.push(AimKey {
                    t_s: i as f64 * dt,
                    aim,
                    ln_focal: f0.ln(),
                });
            }
        }
        Motion::Mixed => {
            let (lo, hi) = (focal_px.0.ln(), focal_px.1.ln());
            let mut aim = aim0;
            let mut lf = f0.ln();
            let mut vx = rng.range(-1.2, 1.2);
            let mut vy = rng.range(-0.6, 0.6);
            for i in 0..n_keys {
                keys.push(AimKey {
                    t_s: i as f64 * dt,
                    aim,
                    ln_focal: lf,
                });
                vx = (vx + rng.range(-0.4, 0.4)).clamp(-1.5, 1.5);
                vy = (vy + rng.range(-0.25, 0.25)).clamp(-0.8, 0.8);
                aim = clamp_aim(Xy::new(aim.x + vx, aim.y + vy), hl, hw);
                lf = (lf + rng.range(-0.08, 0.08)).clamp(lo, hi);
            }
        }
    }
    AimPath { keys }
}

/// How occluders are drawn: the jersey palette, body sizes, spread about
/// the aim path's centre and the clamp box.
struct OccluderDraw {
    body_palette: Vec<[f64; 3]>,
    body_radius_m: (f64, f64),
    shoulder_height_m: (f64, f64),
    head_radius_m: (f64, f64),
    spread_m: (f64, f64),
    speed_mps: (f64, f64),
    /// Positions are clamped to `|x| <= clamp.0`, `|y| <= clamp.1`.
    clamp_m: (f64, f64),
}

impl OccluderDraw {
    /// The M1-04 football occluders, unchanged.
    fn football(hl: f64, hw: f64) -> OccluderDraw {
        OccluderDraw {
            body_palette: BODY_PALETTE.to_vec(),
            body_radius_m: (0.22, 0.30),
            shoulder_height_m: (1.35, 1.60),
            head_radius_m: (0.11, 0.14),
            spread_m: (14.0, 10.0),
            speed_mps: (0.0, 9.0),
            // `clamp_aim(p, hl + 3, hw + 2)`.
            clamp_m: (hl + 3.0 - 5.0, hw + 2.0 - 4.0),
        }
    }

    /// Court players (card M2-11): taller and leaner, spread over the court,
    /// kept within a metre of the boundary lines.
    fn court(hl: f64, hw: f64, jerseys: Vec<[f64; 3]>) -> OccluderDraw {
        OccluderDraw {
            body_palette: jerseys,
            body_radius_m: (0.20, 0.26),
            shoulder_height_m: (1.50, 1.75),
            head_radius_m: (0.11, 0.13),
            spread_m: (0.5 * hl, 0.6 * hw),
            speed_mps: (0.0, 7.0),
            clamp_m: (hl + 1.0, hw + 1.0),
        }
    }
}

/// Two logo colours for a court: the diamond's and the rings', each a team
/// colour other than the lane's, or a light cream for the diamond.
fn logo_colours(rng: &mut SplitMix64, court: &CourtSpec) -> ([f64; 3], [f64; 3]) {
    let lane = court.paint.lane_rgb;
    let others: Vec<[f64; 3]> = super::court::TEAM_PALETTE
        .iter()
        .copied()
        .filter(|c| *c != lane)
        .collect();
    let ring = others[(rng.next_u64() % others.len() as u64) as usize];
    let diamond = if rng.unit() < 0.5 {
        [0.92, 0.90, 0.85]
    } else {
        others[(rng.next_u64() % others.len() as u64) as usize]
    };
    (diamond, ring)
}

fn generate_occluders(
    rng: &mut SplitMix64,
    count: u32,
    path: &AimPath,
    duration_s: f64,
    draw: &OccluderDraw,
) -> Vec<OccluderSpec> {
    const KEY_DT: f64 = 0.5;
    let n_keys = ((duration_s / KEY_DT).ceil() as usize).max(1) + 1;
    let dt = KEY_DT;
    // Centre of the aim path: occluders live around it.
    let centre = {
        let n = path.keys.len().max(1) as f64;
        let (sx, sy) = path
            .keys
            .iter()
            .fold((0.0, 0.0), |(sx, sy), k| (sx + k.aim.x, sy + k.aim.y));
        Xy::new(sx / n, sy / n)
    };
    let n_pal = draw.body_palette.len().max(1) as u64;
    (0..count)
        .map(|id| {
            let body_rgb = draw.body_palette[(rng.next_u64() % n_pal) as usize];
            let head_rgb = HEAD_PALETTE[(rng.next_u64() % 3) as usize];
            let body_radius_m = rng.range(draw.body_radius_m.0, draw.body_radius_m.1);
            let shoulder_height_m = rng.range(draw.shoulder_height_m.0, draw.shoulder_height_m.1);
            let head_radius_m = rng.range(draw.head_radius_m.0, draw.head_radius_m.1);
            let mut p = Xy::new(
                centre.x + rng.range(-draw.spread_m.0, draw.spread_m.0),
                centre.y + rng.range(-draw.spread_m.1, draw.spread_m.1),
            );
            let speed = rng.range(draw.speed_mps.0, draw.speed_mps.1);
            let mut dir = rng.range(0.0, std::f64::consts::TAU);
            let mut keys = Vec::with_capacity(n_keys);
            for i in 0..n_keys {
                p = Xy::new(
                    p.x.clamp(-draw.clamp_m.0, draw.clamp_m.0),
                    p.y.clamp(-draw.clamp_m.1, draw.clamp_m.1),
                );
                keys.push((i as f64 * dt, p));
                dir += rng.range(-0.8, 0.8);
                p = Xy::new(p.x + speed * dt * dir.cos(), p.y + speed * dt * dir.sin());
            }
            OccluderSpec {
                id,
                body_radius_m,
                shoulder_height_m,
                head_radius_m,
                body_rgb,
                head_rgb,
                keys,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::geometry::ImagePoint;

    #[test]
    fn calibration_overrides_preserve_every_other_draw_on_turf_and_court() {
        for floor in [FloorKind::Turf, FloorKind::Hardwood] {
            for motion in [Motion::Static, Motion::Pan, Motion::Mixed] {
                let plain = ShotSpec::generate(
                    7,
                    12,
                    dims(),
                    &Options {
                        floor,
                        motion,
                        ..Options::default()
                    },
                );
                for edits in [
                    ShotEdits {
                        focal_px: Some(3200.0),
                        ..ShotEdits::default()
                    },
                    ShotEdits {
                        aim: Some(Xy::new(1.0, 2.0)),
                        ..ShotEdits::default()
                    },
                    ShotEdits {
                        extender: Some(2.0),
                        ..ShotEdits::default()
                    },
                ] {
                    let mut changed = plain.clone();
                    changed.apply_calibration(&edits).unwrap();
                    assert_eq!(
                        super::super::truth::mount_json(&plain.mount),
                        super::super::truth::mount_json(&changed.mount)
                    );
                    assert_eq!(
                        super::super::truth::optics_json(&plain.optics),
                        super::super::truth::optics_json(&changed.optics)
                    );
                    if edits.focal_px.is_some() {
                        assert!((changed.path.at(0.0).1 - 3200.0).abs() < 1e-9);
                        assert!(
                            plain
                                .path
                                .keys
                                .iter()
                                .zip(&changed.path.keys)
                                .all(|(a, b)| a.aim == b.aim)
                        );
                        changed.path = plain.path.clone();
                    }
                    if edits.aim.is_some() {
                        assert_eq!(changed.path.at(0.0).0, Xy::new(1.0, 2.0));
                        assert!(
                            plain
                                .path
                                .keys
                                .iter()
                                .zip(&changed.path.keys)
                                .all(|(a, b)| a.ln_focal == b.ln_focal)
                        );
                        changed.path = plain.path.clone();
                    }
                    if edits.extender.is_some() {
                        assert_eq!(
                            changed.extender,
                            Some(Extender {
                                t_s: 0.0,
                                factor: 2.0
                            })
                        );
                        assert_eq!(
                            changed.ptz_at(0.0).focal_px,
                            2.0 * plain.ptz_at(0.0).focal_px
                        );
                        changed.extender = None;
                    }
                    assert_eq!(changed, plain);
                }
            }
        }
    }

    /// D-062: `--occluders-follow-aim` moves every player key by exactly
    /// the camera path's aim shift (clamped to the draw's court box) and
    /// changes nothing else; a plain `--aim` leaves the players alone.
    #[test]
    fn occluders_follow_aim_moves_players_by_the_camera_shift_only() {
        for motion in [Motion::Static, Motion::Mixed] {
            let plain = ShotSpec::generate(
                61006,
                48,
                dims(),
                &Options {
                    floor: FloorKind::Hardwood,
                    motion,
                    occluders: 32,
                    ..Options::default()
                },
            );
            let aim = Xy::new(-11.43, 0.0);
            let mut camera_only = plain.clone();
            camera_only
                .apply_calibration(&ShotEdits {
                    aim: Some(aim),
                    ..ShotEdits::default()
                })
                .unwrap();
            let mut follow = plain.clone();
            follow
                .apply_calibration(&ShotEdits {
                    aim: Some(aim),
                    occluders_follow_aim: true,
                    ..ShotEdits::default()
                })
                .unwrap();
            let drawn = plain.path.keys[0].aim;
            let shift = Xy::new(aim.x - drawn.x, aim.y - drawn.y);
            assert!(shift.x.abs() > 1.0, "the test needs a real shift");
            assert_eq!(camera_only.occluders, plain.occluders);
            assert_eq!(camera_only.occluder_shift(), None);
            assert_eq!(follow.occluder_shift(), Some(shift));
            assert_eq!(follow.path, camera_only.path);
            let (cx, cy) = follow.occluder_clamp_m.unwrap();
            assert_eq!(follow.occluders.len(), 32);
            let mut clamped = 0;
            for (a, b) in plain.occluders.iter().zip(&follow.occluders) {
                let mut moved = b.clone();
                moved.keys = a.keys.clone();
                assert_eq!(&moved, a, "only the keys change");
                assert_eq!(a.keys.len(), b.keys.len());
                for ((ta, pa), (tb, pb)) in a.keys.iter().zip(&b.keys) {
                    assert_eq!(ta, tb);
                    assert_eq!(pb.x, (pa.x + shift.x).clamp(-cx, cx));
                    assert_eq!(pb.y, (pa.y + shift.y).clamp(-cy, cy));
                    clamped += usize::from(pb.x.abs() == cx || pb.y.abs() == cy);
                }
            }
            assert!(clamped < follow.occluders.len() * follow.occluders[0].keys.len());
            let mut rest = follow.clone();
            rest.occluders = camera_only.occluders.clone();
            rest.occluder_shift_m = None;
            assert_eq!(rest, camera_only, "nothing but the players moves");
        }
    }

    #[test]
    fn occluders_follow_aim_needs_aim_and_a_court() {
        let edits = ShotEdits {
            occluders_follow_aim: true,
            ..ShotEdits::default()
        };
        assert!(
            edits
                .validate(Motion::Static, 12)
                .unwrap_err()
                .contains("needs --aim")
        );
        let mut turf = ShotSpec::generate(
            7,
            12,
            dims(),
            &Options {
                floor: FloorKind::Turf,
                ..Options::default()
            },
        );
        let err = turf
            .apply_calibration(&ShotEdits {
                aim: Some(Xy::new(1.0, 0.0)),
                ..edits
            })
            .unwrap_err();
        assert!(err.contains("hardwood court"), "{err}");
        let args: Vec<String> = [
            "--out",
            "x",
            "--preset",
            "bb-ncaa",
            "--aim",
            "-11.43,0",
            "--occluders-follow-aim",
            "--occluders",
            "8",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (a, e) = super::super::parse_calibration(&args).unwrap();
        assert!(e.occluders_follow_aim);
        assert_eq!(a.options.occluders, 8);
        assert_eq!(e.aim, Some(Xy::new(-11.43, 0.0)));
    }

    #[test]
    fn sweep_holds_are_locked_and_log_even_with_extender() {
        let edits = ShotEdits {
            extender: Some(2.0),
            ..ShotEdits::default()
        };
        assert_eq!(edits.frames_needed().unwrap(), 102);
        assert_eq!(
            edits.hold_centres().unwrap(),
            vec![3, 15, 27, 39, 51, 63, 75, 87, 99]
        );
        for floor in [FloorKind::Turf, FloorKind::Hardwood] {
            let mut spec = ShotSpec::generate(
                7,
                104,
                dims(),
                &Options {
                    floor,
                    motion: Motion::Sweep,
                    ..Options::default()
                },
            );
            spec.apply_calibration(&edits).unwrap();
            assert_eq!(spec.path.keys.len(), 104);
            let metadata = spec.sweep_json().unwrap();
            assert_eq!(
                metadata["focal_range_px"],
                serde_json::json!([1800.0, 7200.0])
            );
            assert_eq!(
                metadata["hold_centres"],
                serde_json::json!([3, 15, 27, 39, 51, 63, 75, 87, 99])
            );
            let mut locked = None;
            for (h, centre) in edits.hold_centres().unwrap().into_iter().enumerate() {
                let step = h.min(8 - h) as f64;
                let expected =
                    (1800.0_f64.ln() + step / 4.0 * (7200.0_f64 / 1800.0).ln()).exp() * 2.0;
                let p = spec.ptz_at(frame_time_s(centre));
                assert!((p.focal_px - expected).abs() < 1e-8);
                for n in centre - 3..centre + 3 {
                    let q = spec.ptz_at(frame_time_s(n));
                    assert!((q.focal_px - p.focal_px).abs() < 1e-8);
                    assert!((q.pan_rad - p.pan_rad).abs() < 1e-14);
                    assert!((q.tilt_rad - p.tilt_rad).abs() < 1e-14);
                }
                if let Some((pan, tilt)) = locked {
                    assert_eq!((p.pan_rad, p.tilt_rad), (pan, tilt));
                }
                locked = Some((p.pan_rad, p.tilt_rad));
            }
            let mut short = spec.clone();
            short.frames = 101;
            assert!(short.apply_calibration(&edits).unwrap_err().contains("102"));
        }
    }

    fn dims() -> FieldDims {
        FieldDims {
            half_length_m: 54.864,
            half_width_m: 24.384,
        }
    }

    #[test]
    fn frame_time_is_exact_rational() {
        assert_eq!(frame_time_s(0), 0.0);
        assert_eq!(frame_time_s(60000), 1001.0);
        assert!((frame_time_s(1) - 1001.0 / 60000.0).abs() < 1e-18);
    }

    #[test]
    fn generation_is_deterministic_and_the_optics_check() {
        let a = ShotSpec::generate(1, 120, dims(), &Options::default());
        let b = ShotSpec::generate(1, 120, dims(), &Options::default());
        assert_eq!(a, b);
        let c = ShotSpec::generate(2, 120, dims(), &Options::default());
        assert_ne!(a.mount, c.mount);
        a.optics.check().unwrap();
        assert_eq!(a.occluders.len(), 8);
        assert!(a.mount.rotation_centre.y < -dims().half_width_m - 20.0);
        assert!(matches!(a.surface, SurfaceModel::Crown(_)));
        let flat = ShotSpec::generate(
            1,
            120,
            dims(),
            &Options {
                surface: SurfaceChoice::Flat,
                ..Options::default()
            },
        );
        assert_eq!(flat.surface, SurfaceModel::Flat);
        let fixed = ShotSpec::generate(
            1,
            120,
            dims(),
            &Options {
                surface: SurfaceChoice::Crown(Some(0.25)),
                ..Options::default()
            },
        );
        assert_eq!(
            fixed.surface,
            SurfaceModel::Crown(CrownProfile {
                crown_height_m: 0.25,
                half_width_m: dims().half_width_m
            })
        );
    }

    #[test]
    fn every_motion_keeps_the_aim_on_the_field_and_the_lens_valid() {
        for motion in [
            Motion::Static,
            Motion::Pan,
            Motion::Zoom,
            Motion::Whip,
            Motion::Mixed,
        ] {
            for seed in 1..6 {
                let spec = ShotSpec::generate(
                    seed,
                    120,
                    dims(),
                    &Options {
                        motion,
                        ..Options::default()
                    },
                );
                for n in 0..120 {
                    let t = frame_time_s(n);
                    let (aim, focal) = spec.path.at(t);
                    assert!(aim.x.abs() <= dims().half_length_m, "{motion:?} {seed} {n}");
                    assert!(aim.y.abs() <= dims().half_width_m);
                    assert!((1800.0..=36000.0).contains(&focal));
                    let cam = spec.camera_at(t).unwrap();
                    // The aim point lands near the principal point.
                    let p = cam
                        .project(spec.surface.point(SurfacePoint::new(aim.x, aim.y)))
                        .unwrap();
                    assert!(p.distance(cam.principal_point) < 1e-6, "{p:?}");
                    // Every raster corner is inside the valid radius.
                    for c in ImageSize::HD_1080.corners() {
                        assert!(cam.undistort(c).is_some(), "{motion:?} {seed} {n} {c:?}");
                    }
                    let k = spec.subframe_count(n);
                    assert!((1..=32).contains(&k));
                    assert_eq!(spec.subframe_times(n, k).len(), k as usize);
                }
            }
        }
    }

    #[test]
    fn static_shot_has_one_subframe_and_whip_many() {
        let s = ShotSpec::generate(
            3,
            60,
            dims(),
            &Options {
                motion: Motion::Static,
                occluders: 0,
                ..Options::default()
            },
        );
        assert_eq!(s.subframe_count(10), 1);
        let w = ShotSpec::generate(
            3,
            60,
            dims(),
            &Options {
                motion: Motion::Whip,
                occluders: 0,
                ..Options::default()
            },
        );
        let max = (0..60).map(|n| w.subframe_count(n)).max().unwrap();
        assert_eq!(max, 32);
        let nb = ShotSpec::generate(
            3,
            60,
            dims(),
            &Options {
                motion: Motion::Whip,
                blur: false,
                ..Options::default()
            },
        );
        assert!((0..60).all(|n| nb.subframe_count(n) == 1));
        assert_eq!(nb.subframe_times(5, 1), vec![frame_time_s(5)]);
        let times = w.subframe_times(5, 4);
        let (t0, t1) = w.shutter_interval(5);
        assert!((times[0] - (t0 + (t1 - t0) / 8.0)).abs() < 1e-15);
        assert!((times[3] - (t1 - (t1 - t0) / 8.0)).abs() < 1e-15);
    }

    #[test]
    fn occluder_paths_are_piecewise_linear() {
        let o = OccluderSpec {
            id: 0,
            body_radius_m: 0.25,
            shoulder_height_m: 1.5,
            head_radius_m: 0.12,
            body_rgb: [1.0; 3],
            head_rgb: [1.0; 3],
            keys: vec![
                (0.0, Xy::new(0.0, 0.0)),
                (1.0, Xy::new(2.0, 0.0)),
                (2.0, Xy::new(2.0, 4.0)),
            ],
        };
        let s = o.state_at(0.5, &SurfaceModel::Flat);
        assert!((s.base.x - 1.0).abs() < 1e-12 && s.base.y == 0.0 && s.base.z == 0.0);
        assert!((s.vx_mps - 2.0).abs() < 1e-12 && s.vy_mps == 0.0);
        let s = o.state_at(1.5, &SurfaceModel::Flat);
        assert!((s.base.y - 2.0).abs() < 1e-12 && (s.vy_mps - 4.0).abs() < 1e-12);
        let s = o.state_at(9.0, &SurfaceModel::Flat);
        assert_eq!((s.base.x, s.base.y, s.vx_mps), (2.0, 4.0, 0.0));
        assert!((o.height_m() - 1.74).abs() < 1e-12);
    }

    #[test]
    fn catmull_rom_interpolates_keys_exactly() {
        let path = AimPath {
            keys: (0..5)
                .map(|i| AimKey {
                    t_s: f64::from(i) * 0.25,
                    aim: Xy::new(f64::from(i), f64::from(i * i)),
                    ln_focal: 8.0 + 0.1 * f64::from(i),
                })
                .collect(),
        };
        for (i, k) in path.keys.iter().enumerate() {
            let (a, f) = path.at(k.t_s);
            assert!(
                (a.x - k.aim.x).abs() < 1e-12 && (a.y - k.aim.y).abs() < 1e-12,
                "{i}"
            );
            assert!((f - k.ln_focal.exp()).abs() < 1e-9);
        }
        // Clamped outside, continuous inside.
        assert_eq!(path.at(-1.0).0, path.keys[0].aim);
        assert_eq!(path.at(9.0).0, path.keys[4].aim);
        let mut prev = path.at(0.0).0;
        for k in 1..1000 {
            let t = f64::from(k) * 0.001;
            let a = path.at(t).0;
            assert!(a.x - prev.x < 0.02 && a.x >= prev.x - 1e-9, "{t}");
            prev = a;
        }
    }

    #[test]
    fn ptz_follows_spec_4_5_conventions() {
        // A level mount behind the reference sideline looking at +x aims
        // with positive pan; a lower target gives positive tilt.
        let mut spec = ShotSpec::generate(1, 10, dims(), &Options::default());
        spec.mount.attitude = MountAttitude::default();
        spec.mount.rotation_centre = FieldPoint::new(0.0, -60.0, 20.0);
        spec.surface = SurfaceModel::Flat;
        spec.path = AimPath {
            keys: vec![AimKey {
                t_s: 0.0,
                aim: Xy::new(30.0, 0.0),
                ln_focal: 3000.0_f64.ln(),
            }],
        };
        let p = spec.ptz_at(0.0);
        assert!(p.pan_rad > 0.0 && p.tilt_rad > 0.0);
        assert!((p.pan_rad - (30.0_f64).atan2(60.0)).abs() < 1e-12);
        let cam = spec.camera_at(0.0).unwrap();
        let px = cam.project(FieldPoint::new(30.0, 0.0, 0.0)).unwrap();
        assert!(
            px.distance(ImagePoint::new(
                cam.principal_point.u,
                cam.principal_point.v
            )) < 1e-9
        );
    }
}
