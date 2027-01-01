//! Joint calibration of the reference framings of one operated camera
//! (card MB-04; SPEC §21.4 "Calibration per venue without a survey", §9.2).
//!
//! All references of a camera are solved together: one camera position (the
//! mount, with D-049's nodal-offset parameter under a prior) and one principal
//! point under a prior, and per reference its pan, tilt, focal length and
//! distortion (`k1`, `k2` under the sweep steps' N(0, 0.5) prior, D-052's
//! fixed-focal optics, one per reference). D-049's error model is unchanged:
//! observation clusters are `(label, component)` across every reference of the
//! camera, so a marking seen on many registered frames and by several
//! references is one cluster (its bias is the marking's, D-082 (c)), and the
//! bias floor applies.
//!
//! Beyond the court solver this adds, generically:
//! - **targets off the ground**: points and straight lines on known surface
//!   planes (in the plane's `(u, v)`), fixed field points and lines, the foot
//!   line of a solved plane, a vertical line of a solved vertical plane, and
//!   the top of a standing segment of known length (priors below);
//! - **nuisance offsets**: a 2D translation of a ground marking's geometry in
//!   the field frame with a Gaussian prior per axis, solved jointly and carried
//!   in the covariance;
//! - **solved planes**: a vertical face with its distance and yaw, or a face
//!   hinged on a known horizontal edge with its tilt, solved in the same fit so
//!   their covariance is joint with the cameras';
//! - **priors** as residual rows with their own sigma; none is required.
//!
//! The covariance is the sandwich `Q (w UᵀU + b Σ s sᵀ + Σ σ² pᵀp) Q` over the
//! observation rows `U`, the cluster sums `s` and the prior rows `p`, with
//! `Q` the inverse information of every row. It is split by source (marking
//! bias, per-sample noise, plane-feature observations, each prior group) so
//! that reports can give each source's share of a variance. Nothing here
//! knows a sport: markings, planes and priors are named by the caller.

use super::lm::{self, Problem};
use super::solve::{moments_components, observation_residual};
use super::{CentreCurve, ErrorModel, Target};
use crate::CameraId;
use crate::camera::RadialDistortion;
use crate::camera::{CameraModel, CameraMount, CameraPose, MountAttitude, Projection, Ptz};
use crate::field::{PlaneId, SurfacePlane};
use crate::geometry::{FieldPoint, FieldVector, ImagePoint, ImageSize, SurfacePoint};
use std::collections::BTreeMap;
use std::f64::consts::FRAC_PI_2;
use std::fmt;

#[cfg(test)]
pub(crate) mod tests;

/// What an observation is in the field (field frame, metres).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum SpaceTarget {
    /// A ground target on the flat ground `z = 0`, with the court solver's
    /// own residual arithmetic.
    Ground(Target),
    /// A point of known plane `plane` (an index into [`RefInput::planes`]).
    PlanePoint { plane: usize, uv: [f64; 2] },
    /// A straight line of known plane `plane`, from `a` to `b` in `(u, v)`.
    PlaneLine {
        plane: usize,
        a: [f64; 2],
        b: [f64; 2],
    },
    /// A fixed field point.
    Fixed([f64; 3]),
    /// A fixed straight field line through `a` and `b`.
    FixedLine { a: [f64; 3], b: [f64; 3] },
    /// The ground line where solved plane `plane` meets `z = 0` (an index
    /// into [`RefInput::solved_planes`]).
    Foot { plane: usize },
    /// A vertical line of solved vertical plane `plane` at its own solved
    /// position along the plane (`line` indexes that plane's uprights).
    Upright { plane: usize, line: usize },
    /// The top of standing segment `segment` ([`RefInput::segments`]).
    SegmentTop { segment: usize },
}

impl SpaceTarget {
    /// Scalar residual rows: two for a point, one for a line.
    pub fn rows(&self) -> usize {
        match self {
            SpaceTarget::Ground(Target::Point(_))
            | SpaceTarget::PlanePoint { .. }
            | SpaceTarget::Fixed(_)
            | SpaceTarget::SegmentTop { .. } => 2,
            _ => 1,
        }
    }

    /// Whether this is evidence about a plane or height rather than a ground
    /// marking (the error budget's "plane features").
    pub fn off_ground(&self) -> bool {
        !matches!(self, SpaceTarget::Ground(_))
    }
}

/// One image position of a reference (SPEC §4.4 image frame).
#[derive(Clone, Debug, PartialEq)]
pub struct SpaceObservation {
    pub px: ImagePoint,
    pub target: SpaceTarget,
    /// The marking or feature it came from; one cluster per label and
    /// component within a reference (D-049 c).
    pub label: String,
    /// A nuisance offset group ([`RefInput::nuisances`]) shifting a ground
    /// target's geometry; `None` for none.
    pub nuisance: Option<usize>,
}

/// One reference framing and the observations mapped into its image.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceInput {
    pub id: String,
    pub obs: Vec<SpaceObservation>,
}

/// A 2D translation of some markings' geometry with a Gaussian prior per
/// field axis (metres).
#[derive(Clone, Debug, PartialEq)]
pub struct NuisanceGroup {
    pub name: String,
    pub sigma_x_m: f64,
    pub sigma_y_m: f64,
    /// A turn about a pivot (field `(x, y)`) as a third parameter with its
    /// sigma in radians: the geometry is turned about the pivot, then
    /// translated. `None`: a translation only.
    pub turn: Option<([f64; 2], f64)>,
}

impl NuisanceGroup {
    /// Parameters of the group: 2, or 3 with a turn.
    pub fn parameters(&self) -> usize {
        if self.turn.is_some() { 3 } else { 2 }
    }
}

/// A point moved by a nuisance group's parameters `q` (dx, dy[, turn]).
fn rigid(g: &NuisanceGroup, q: &[f64], p: [f64; 2]) -> [f64; 2] {
    let p = match (g.turn, q.get(2)) {
        (Some((c, _)), Some(a)) => {
            let (s, co) = a.sin_cos();
            let (dx, dy) = (p[0] - c[0], p[1] - c[1]);
            [c[0] + co * dx - s * dy, c[1] + s * dx + co * dy]
        }
        _ => p,
    };
    [p[0] + q[0], p[1] + q[1]]
}

/// A Gaussian prior on one solved quantity: its mean and sigma in the
/// quantity's unit (metres or radians), and where the value came from.
#[derive(Clone, Debug, PartialEq)]
pub struct Prior {
    pub mean: f64,
    pub sigma: f64,
    /// `entered` or `measured` (the venue file's provenance words).
    pub provenance: String,
}

/// How a solved plane is parameterised.
#[derive(Clone, Debug, PartialEq)]
pub enum SolvedPlaneKind {
    /// A vertical face seen from the side of `facing` (a horizontal unit
    /// vector, the nominal visible normal). Parameters: its distance `d`
    /// from `origin` against `facing` (its foot passes through the pivot
    /// `origin - d * facing`) and its yaw about `z` at that pivot, so a yaw
    /// error turns the face about its middle instead of sliding it along
    /// itself. Its base runs `half_width_m` to each side of the pivot.
    Vertical {
        origin: [f64; 2],
        facing: [f64; 2],
        half_width_m: f64,
        height_m: f64,
        /// A prior on `d` (metres).
        distance_prior: Option<Prior>,
        /// Start of `d` when no foot is observed (it is then not solved).
        distance_start_m: f64,
    },
    /// A face hinged on the known horizontal edge `hinge_a -> hinge_b` (both
    /// at the same height), falling away from it along the horizontal unit
    /// vector `falls_toward` to the ground. Parameter: its tilt.
    Hinged {
        hinge_a: [f64; 3],
        hinge_b: [f64; 3],
        falls_toward: [f64; 2],
        tilt_start_rad: f64,
        /// A prior on the tilt (radians).
        tilt_prior: Option<Prior>,
    },
}

/// A plane whose parameters are solved with the cameras.
#[derive(Clone, Debug, PartialEq)]
pub struct SolvedPlaneSpec {
    pub id: PlaneId,
    pub kind: SolvedPlaneKind,
    /// Vertical planes: the number of upright lines observed (each gets its
    /// own position parameter).
    pub uprights: usize,
    /// A dependent plane is solved on the cameras after they are solved
    /// without its observations, its covariance joint with theirs through
    /// the propagation (`B = -Q_p J_pᵀ J_c`), so its observations never move
    /// a camera or the error model (ACCEPTANCE §11.2a's independence).
    pub dependent: bool,
}

/// A segment of known length standing vertically on a known ground point;
/// its top is observed (the length is a prior, so it is a parameter).
#[derive(Clone, Debug, PartialEq)]
pub struct StandingSegment {
    pub name: String,
    pub foot: [f64; 2],
    pub length: Prior,
}

/// Fixed settings of a reference calibration (stated, not tuned).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RefSettings {
    /// D-049 (e)'s snap-bias floor, pixels.
    pub bias_floor_px: f64,
    /// Residuals beyond this many robust sigmas are dropped, then refit.
    pub outlier_sigmas: f64,
    /// The principal point's prior: N(raster centre, this) per axis, pixels
    /// (SPEC §21.4's table assumes 100 px).
    pub principal_point_sigma_px: f64,
    /// The nodal offset's prior N(0, this), metres.
    pub nodal_sigma_m: f64,
    /// The head's roll and pitch prior N(0, this), radians.
    pub attitude_sigma_rad: f64,
    /// The radial coefficients' prior N(0, this) (D-052's sweep-step prior).
    pub distortion_sigma: f64,
    /// A reference needs this many scalar rows from three labels.
    pub min_rows_per_reference: usize,
    /// Planning only: use these `(within, between)` sigmas (pixels) instead
    /// of estimating them from the residuals (generated, noise-free
    /// observations have none). `None` for every calibration.
    pub fixed_error_model: Option<[f64; 2]>,
}

impl RefSettings {
    pub const DEFAULT: RefSettings = RefSettings {
        bias_floor_px: 0.05,
        outlier_sigmas: 5.0,
        principal_point_sigma_px: 100.0,
        nodal_sigma_m: 0.3,
        attitude_sigma_rad: 0.05,
        distortion_sigma: 0.5,
        min_rows_per_reference: 8,
        fixed_error_model: None,
    };
}

/// Everything the reference solve needs.
#[derive(Clone, Debug, PartialEq)]
pub struct RefInput {
    pub camera: CameraId,
    pub raster: ImageSize,
    pub references: Vec<ReferenceInput>,
    /// Known planes targets may lie on (the sport's, by index).
    pub planes: Vec<SurfacePlane>,
    pub solved_planes: Vec<SolvedPlaneSpec>,
    pub nuisances: Vec<NuisanceGroup>,
    pub segments: Vec<StandingSegment>,
    /// Known planes that move with a nuisance offset (the plate's front
    /// plane with the plate's set-up offset): `(plane, nuisance group)`.
    pub attached: Vec<(usize, usize)>,
    pub settings: RefSettings,
}

/// Why a reference calibration was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum RefError {
    BadInput(String),
    TooFewObservations(String),
    NoStart(String),
    NoConvergence(String),
}

impl fmt::Display for RefError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RefError::BadInput(d) => write!(f, "bad input: {d}"),
            RefError::TooFewObservations(d) => write!(f, "too few observations: {d}"),
            RefError::NoStart(d) => write!(f, "no starting camera: {d}"),
            RefError::NoConvergence(d) => write!(f, "the solve did not converge: {d}"),
        }
    }
}

impl std::error::Error for RefError {}

/// Indices of the parameter vector.
#[derive(Clone, Debug, PartialEq)]
pub struct RefLayout {
    /// `[cx, cy, cz, roll, pitch, nodal]` start at 0; the principal point at 6.
    pub references: Vec<usize>,
    pub nuisances: Vec<usize>,
    /// Per solved plane: its first parameter (vertical: d, yaw; hinged: tilt)
    /// and, for a vertical plane, the first upright position; `None` when the
    /// plane has no observation and is not solved.
    pub planes: Vec<Option<(usize, usize)>>,
    pub segments: Vec<usize>,
    /// Parameters `0..stage1_len` are solved with the cameras; the rest
    /// belong to dependent planes.
    pub stage1_len: usize,
    pub len: usize,
}

/// One prior row group, named for the error budget.
#[derive(Clone, Debug, PartialEq)]
struct PriorRow {
    parameter: usize,
    mean: f64,
    sigma: f64,
    group: String,
}

/// A source of variance in the joint covariance and its matrix (free
/// columns, the order of [`RefSolution::covariance`]).
#[derive(Clone, Debug, PartialEq)]
pub struct BudgetPart {
    pub source: String,
    pub matrix: Vec<Vec<f64>>,
}

/// Per reference: its solved pose and fit.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceFit {
    pub id: String,
    pub ptz: Ptz,
    pub distortion: RadialDistortion,
    pub residual_px_rms: f64,
    pub rows: usize,
    pub dropped: usize,
    /// Field `(x, y)` of every kept observation (the ground hull's input).
    pub footprints: Vec<[f64; 2]>,
    /// Standard errors of pan, tilt (rad), ln focal, k1, k2.
    pub se: [f64; 5],
}

/// A solved plane: its surface plane, the 6 x 6 covariance over
/// `[a_x, a_y, b_x, b_y, z0, tilt]` (D-074), and its parameters' values and
/// standard errors.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaneFit {
    pub plane: SurfacePlane,
    pub covariance6: [[f64; 6]; 6],
    pub parameters: Vec<(String, f64, f64)>,
    pub observations: usize,
}

/// The result of [`calibrate`].
#[derive(Clone, Debug, PartialEq)]
pub struct RefSolution {
    pub input: RefInput,
    pub layout: RefLayout,
    pub x: Vec<f64>,
    pub steps: Vec<f64>,
    /// Free parameters (every parameter here is free), full joint covariance.
    pub covariance: Vec<Vec<f64>>,
    pub budget: Vec<BudgetPart>,
    pub error_model: ErrorModel,
    pub references: Vec<ReferenceFit>,
    pub planes: Vec<Option<PlaneFit>>,
    /// Per nuisance group: estimate `(dx, dy)` and standard errors.
    pub nuisances: Vec<([f64; 2], [f64; 2])>,
    pub mount_se: [f64; 6],
    pub principal_point_se_px: [f64; 2],
    pub residual_px_rms: f64,
    pub iterations: u32,
    /// `(reference id, label, reason)` of every dropped observation.
    pub dropped: Vec<(String, String, String)>,
    pub notes: Vec<String>,
}

// ---------------------------------------------------------------------------
// Geometry from parameters
// ---------------------------------------------------------------------------

fn rot2(v: [f64; 2], a: f64) -> [f64; 2] {
    let (s, c) = a.sin_cos();
    [c * v[0] - s * v[1], s * v[0] + c * v[1]]
}

fn unit2(v: [f64; 2]) -> Option<[f64; 2]> {
    let n = v[0].hypot(v[1]);
    (n.is_finite() && n > 1e-12).then(|| [v[0] / n, v[1] / n])
}

/// The surface plane of a solved plane at parameters `p` (its slice).
pub fn solved_plane(spec: &SolvedPlaneSpec, p: &[f64]) -> Option<SurfacePlane> {
    let plane = match &spec.kind {
        SolvedPlaneKind::Vertical {
            origin,
            facing,
            half_width_m,
            height_m,
            ..
        } => {
            let f = unit2(*facing)?;
            let n = rot2(f, *p.get(1)?);
            let d = *p.first()?;
            let foot = [origin[0] - d * f[0], origin[1] - d * f[1]];
            let eu = [-n[1], n[0]];
            SurfacePlane {
                id: spec.id,
                base_a: SurfacePoint::new(
                    foot[0] - half_width_m * eu[0],
                    foot[1] - half_width_m * eu[1],
                ),
                base_b: SurfacePoint::new(
                    foot[0] + half_width_m * eu[0],
                    foot[1] + half_width_m * eu[1],
                ),
                base_z_m: 0.0,
                tilt_rad: FRAC_PI_2,
                v_min_m: 0.0,
                v_max_m: *height_m,
            }
        }
        SolvedPlaneKind::Hinged {
            hinge_a,
            hinge_b,
            falls_toward,
            ..
        } => {
            let tilt = *p.first()?;
            if tilt.is_nan() || tilt <= 1e-4 || tilt >= FRAC_PI_2 - 1e-4 {
                return None;
            }
            let g = unit2(*falls_toward)?;
            let z = hinge_a[2];
            let run = z / tilt.tan();
            let eu = [-g[1], g[0]];
            let mut a = [hinge_a[0] + run * g[0], hinge_a[1] + run * g[1]];
            let mut b = [hinge_b[0] + run * g[0], hinge_b[1] + run * g[1]];
            if (b[0] - a[0]) * eu[0] + (b[1] - a[1]) * eu[1] < 0.0 {
                std::mem::swap(&mut a, &mut b);
            }
            SurfacePlane {
                id: spec.id,
                base_a: SurfacePoint::new(a[0], a[1]),
                base_b: SurfacePoint::new(b[0], b[1]),
                base_z_m: 0.0,
                tilt_rad: tilt,
                v_min_m: 0.0,
                v_max_m: z / tilt.sin(),
            }
        }
    };
    plane.check().ok().map(|_| plane)
}

fn plane_vector(p: &SurfacePlane) -> [f64; 6] {
    [
        p.base_a.x, p.base_a.y, p.base_b.x, p.base_b.y, p.base_z_m, p.tilt_rad,
    ]
}

impl RefLayout {
    fn build(input: &RefInput, solved: &[bool]) -> RefLayout {
        let mut len = 8;
        let references = input
            .references
            .iter()
            .map(|_| {
                let s = len;
                len += 5;
                s
            })
            .collect();
        let nuisances = input
            .nuisances
            .iter()
            .map(|g| {
                let s = len;
                len += g.parameters();
                s
            })
            .collect();
        let mut planes = vec![None; input.solved_planes.len()];
        let mut place = |len: &mut usize, k: usize| {
            let spec = &input.solved_planes[k];
            let s = *len;
            *len += match spec.kind {
                SolvedPlaneKind::Vertical { .. } => 2,
                SolvedPlaneKind::Hinged { .. } => 1,
            };
            let u = *len;
            if matches!(spec.kind, SolvedPlaneKind::Vertical { .. }) {
                *len += spec.uprights;
            }
            planes[k] = Some((s, u));
        };
        for k in 0..input.solved_planes.len() {
            if solved[k] && !input.solved_planes[k].dependent {
                place(&mut len, k);
            }
        }
        let segments = input
            .segments
            .iter()
            .map(|_| {
                let s = len;
                len += 1;
                s
            })
            .collect();
        let stage1_len = len;
        for k in 0..input.solved_planes.len() {
            if solved[k] && input.solved_planes[k].dependent {
                place(&mut len, k);
            }
        }
        RefLayout {
            references,
            nuisances,
            planes,
            segments,
            stage1_len,
            len,
        }
    }

    /// Whether an observation belongs to a dependent plane.
    fn dependent(&self, input: &RefInput, t: &SpaceTarget) -> bool {
        match t {
            SpaceTarget::Foot { plane } | SpaceTarget::Upright { plane, .. } => {
                input.solved_planes.get(*plane).is_some_and(|p| p.dependent)
            }
            _ => false,
        }
    }
}

impl RefSolution {
    /// The camera of reference `r` at parameters `x`.
    pub fn camera_at(&self, x: &[f64], r: usize) -> CameraModel {
        camera_at(&self.input, &self.layout, x, r)
    }

    /// Solved plane `k` at parameters `x` (`None` when not solved).
    pub fn plane_at(&self, x: &[f64], k: usize) -> Option<SurfacePlane> {
        let (s, _) = self.layout.planes.get(k).copied().flatten()?;
        solved_plane(&self.input.solved_planes[k], &x[s..])
    }

    /// The camera of reference `r` at the solution.
    pub fn camera(&self, r: usize) -> CameraModel {
        self.camera_at(&self.x, r)
    }
}

fn camera_at(input: &RefInput, layout: &RefLayout, x: &[f64], r: usize) -> CameraModel {
    let b = layout.references[r];
    let distortion = RadialDistortion {
        k1: x[b + 3],
        k2: x[b + 4],
    };
    CameraModel {
        mount: CameraMount {
            camera: input.camera.clone(),
            rotation_centre: FieldPoint::new(x[0], x[1], x[2]),
            attitude: MountAttitude {
                roll_rad: x[3],
                pitch_rad: x[4],
            },
            nodal_offset_m: x[5],
        },
        raster: input.raster,
        principal_point: ImagePoint::new(x[6], x[7]),
        max_valid_radius: distortion.conditioned_radius().min(2.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: x[b],
                tilt_rad: x[b + 1],
                focal_px: x[b + 2].exp(),
            },
            distortion,
        },
    }
}

// ---------------------------------------------------------------------------
// Residuals
// ---------------------------------------------------------------------------

fn shift_target(t: Target, g: &NuisanceGroup, q: &[f64]) -> Target {
    let add = |p: [f64; 2]| rigid(g, q, p);
    let turn = if g.turn.is_some() {
        q.get(2).copied().unwrap_or(0.0)
    } else {
        0.0
    };
    match t {
        Target::Point(p) => Target::Point(add(p)),
        Target::Curve(CentreCurve::Segment { a, b }) => Target::Curve(CentreCurve::Segment {
            a: add(a),
            b: add(b),
        }),
        Target::Curve(CentreCurve::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
        }) => Target::Curve(CentreCurve::Arc {
            centre: add(centre),
            radius_m,
            start_rad: start_rad + turn,
            sweep_rad,
        }),
    }
}

/// The signed image distance from `px` to the image of the field line
/// through `a` with direction `dir`, taken near the point of the line closest
/// to the pixel's ray (one centimetre tangent, as the court residual).
fn line_residual(
    cam: &CameraModel,
    px: ImagePoint,
    a: FieldPoint,
    dir: FieldVector,
) -> Option<f64> {
    let dir = dir.normalised()?;
    let ray = cam.pixel_ray(px)?;
    // Closest points of two lines: the field line a + s dir and the ray.
    let w0 = a.minus(ray.origin);
    let (b, d, e) = (dir.dot(ray.direction), dir.dot(w0), ray.direction.dot(w0));
    let den = 1.0 - b * b;
    if den.abs() < 1e-15 {
        return None;
    }
    let s = (b * e - d) / den;
    let q0 = a.offset(dir, s);
    let q = cam.project(q0)?;
    let t = cam.project(q0.offset(dir, 0.01))?;
    let (dx, dy) = (t.u - q.u, t.v - q.v);
    let len = dx.hypot(dy);
    if len <= 1e-12 {
        return None;
    }
    let v = (dx * (px.v - q.v) - dy * (px.u - q.u)) / len;
    v.is_finite().then_some(v)
}

fn point_residual(cam: &CameraModel, px: ImagePoint, p: FieldPoint) -> Option<[f64; 2]> {
    let q = cam.project(p)?;
    let r = [q.u - px.u, q.v - px.v];
    r.iter().all(|v| v.is_finite()).then_some(r)
}

/// Where a solved vertical plane's upright `u` stands: a field point and the
/// vertical direction.
fn upright(plane: &SurfacePlane, u: f64) -> (FieldPoint, FieldVector) {
    (
        plane.point(SurfacePoint::new(u, 0.0)),
        FieldVector::new(0.0, 0.0, 1.0),
    )
}

fn evaluate(
    input: &RefInput,
    layout: &RefLayout,
    x: &[f64],
    cam: &CameraModel,
    obs: &SpaceObservation,
) -> Option<([f64; 2], usize)> {
    let known = |k: usize| input.planes.get(k);
    let solved = |k: usize| -> Option<(SurfacePlane, usize)> {
        let (s, u) = layout.planes.get(k).copied().flatten()?;
        Some((solved_plane(&input.solved_planes[k], &x[s..])?, u))
    };
    let pt = |r: [f64; 2]| Some((r, 2));
    let ln = |v: f64| Some(([v, 0.0], 1));
    match obs.target {
        SpaceTarget::Ground(t) => {
            let t = match obs.nuisance {
                Some(g) => {
                    let s = *layout.nuisances.get(g)?;
                    let group = input.nuisances.get(g)?;
                    shift_target(t, group, x.get(s..s + group.parameters())?)
                }
                None => t,
            };
            let probe = super::Observation {
                px: obs.px,
                target: t,
                label: String::new(),
            };
            observation_residual(cam, &probe)
        }
        SpaceTarget::PlanePoint { plane, uv } => {
            let p = known(plane)?.point(SurfacePoint::new(uv[0], uv[1]));
            pt(point_residual(cam, obs.px, p)?)
        }
        SpaceTarget::PlaneLine { plane, a, b } => {
            let pl = known(plane)?;
            let pa = pl.point(SurfacePoint::new(a[0], a[1]));
            let pb = pl.point(SurfacePoint::new(b[0], b[1]));
            ln(line_residual(cam, obs.px, pa, pb.minus(pa))?)
        }
        SpaceTarget::Fixed(p) => pt(point_residual(
            cam,
            obs.px,
            FieldPoint::new(p[0], p[1], p[2]),
        )?),
        SpaceTarget::FixedLine { a, b } => {
            let pa = FieldPoint::new(a[0], a[1], a[2]);
            let pb = FieldPoint::new(b[0], b[1], b[2]);
            ln(line_residual(cam, obs.px, pa, pb.minus(pa))?)
        }
        SpaceTarget::Foot { plane } => {
            let (pl, _) = solved(plane)?;
            let a = FieldPoint::new(pl.base_a.x, pl.base_a.y, 0.0);
            ln(line_residual(cam, obs.px, a, pl.e_u())?)
        }
        SpaceTarget::Upright { plane, line } => {
            let (pl, u) = solved(plane)?;
            let (a, dir) = upright(&pl, *x.get(u + line)?);
            ln(line_residual(cam, obs.px, a, dir)?)
        }
        SpaceTarget::SegmentTop { segment } => {
            let s = input.segments.get(segment)?;
            let l = x[*layout.segments.get(segment)?];
            pt(point_residual(
                cam,
                obs.px,
                FieldPoint::new(s.foot[0], s.foot[1], l),
            )?)
        }
    }
}

/// The field position an observation stands for at the solution (for the
/// ground hull): the target's point, or the pixel ray on the ground.
fn footprint(
    input: &RefInput,
    layout: &RefLayout,
    x: &[f64],
    cam: &CameraModel,
    obs: &SpaceObservation,
) -> Option<[f64; 2]> {
    let ground = || {
        let ray = cam.pixel_ray(obs.px)?;
        if ray.direction.z >= -1e-12 {
            return None;
        }
        let t = -ray.origin.z / ray.direction.z;
        let p = ray.at(t);
        Some([p.x, p.y])
    };
    match obs.target {
        SpaceTarget::Ground(_) | SpaceTarget::Foot { .. } => ground(),
        SpaceTarget::PlanePoint { plane, uv } => {
            let p = input
                .planes
                .get(plane)?
                .point(SurfacePoint::new(uv[0], uv[1]));
            Some([p.x, p.y])
        }
        SpaceTarget::PlaneLine { plane, .. } => {
            let ray = cam.pixel_ray(obs.px)?;
            let (_, p) = input.planes.get(plane)?.intersect(&ray)?;
            Some([p.x, p.y])
        }
        SpaceTarget::Fixed(p) => Some([p[0], p[1]]),
        SpaceTarget::FixedLine { a, b } => {
            // The line's point nearest the pixel's ray.
            let ray = cam.pixel_ray(obs.px)?;
            let pa = FieldPoint::new(a[0], a[1], a[2]);
            let dir = FieldPoint::new(b[0], b[1], b[2]).minus(pa).normalised()?;
            let w0 = pa.minus(ray.origin);
            let (bb, d, e) = (dir.dot(ray.direction), dir.dot(w0), ray.direction.dot(w0));
            let den = 1.0 - bb * bb;
            (den.abs() > 1e-15).then(|| {
                let q = pa.offset(dir, (bb * e - d) / den);
                [q.x, q.y]
            })
        }
        SpaceTarget::Upright { plane, line } => {
            let (s, u) = layout.planes.get(plane).copied().flatten()?;
            let pl = solved_plane(&input.solved_planes[plane], &x[s..])?;
            let p = pl.point(SurfacePoint::new(*x.get(u + line)?, 0.0));
            Some([p.x, p.y])
        }
        SpaceTarget::SegmentTop { segment } => input.segments.get(segment).map(|s| s.foot),
    }
}

struct Stage<'a> {
    input: &'a RefInput,
    layout: &'a RefLayout,
    /// Per reference: `(observation index, first row)` of active observations.
    active: Vec<Vec<(usize, usize)>>,
    kept: Vec<Vec<bool>>,
    priors: Vec<PriorRow>,
    prior_px: f64,
    observation_rows: usize,
    total_rows: usize,
    /// Which references a parameter touches (all for shared parameters).
    touches: Vec<Vec<bool>>,
    /// `false`: the cameras' solve (no dependent-plane observation);
    /// `true`: the dependent planes' solve on fixed cameras.
    dependent: bool,
}

impl Stage<'_> {
    fn rebuild(&mut self, x: &[f64]) {
        let mut row = 0;
        for r in 0..self.input.references.len() {
            let cam = camera_at(self.input, self.layout, x, r);
            self.active[r].clear();
            for (o, obs) in self.input.references[r].obs.iter().enumerate() {
                if self.kept[r][o]
                    && self.layout.dependent(self.input, &obs.target) == self.dependent
                    && evaluate(self.input, self.layout, x, &cam, obs).is_some()
                {
                    self.active[r].push((o, row));
                    row += obs.target.rows();
                }
            }
        }
        self.observation_rows = row;
        self.total_rows = row + self.priors.len();
    }
}

impl Problem for Stage<'_> {
    fn residuals(&self, x: &[f64], changed: Option<usize>, baseline: &[f64]) -> Vec<f64> {
        let mut out = if changed.is_some() {
            baseline.to_vec()
        } else {
            vec![0.0; self.total_rows]
        };
        for r in 0..self.input.references.len() {
            if changed.is_some_and(|k| !self.touches[k][r]) {
                continue;
            }
            let cam = camera_at(self.input, self.layout, x, r);
            for &(o, row) in &self.active[r] {
                let obs = &self.input.references[r].obs[o];
                let n = obs.target.rows();
                let (v, _) =
                    evaluate(self.input, self.layout, x, &cam, obs).unwrap_or(([50.0; 2], n));
                out[row..row + n].copy_from_slice(&v[..n]);
            }
        }
        for (i, p) in self.priors.iter().enumerate() {
            out[self.observation_rows + i] = (x[p.parameter] - p.mean) * self.prior_px / p.sigma;
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Starting values (truth-free)
// ---------------------------------------------------------------------------

/// A 3 x 3 matrix as rows.
type M3 = [[f64; 3]; 3];

fn transpose(a: &M3) -> M3 {
    std::array::from_fn(|i| std::array::from_fn(|j| a[j][i]))
}

fn inverse3(a: &M3) -> Option<M3> {
    let c = |i: usize, j: usize| {
        let (i1, i2) = ((i + 1) % 3, (i + 2) % 3);
        let (j1, j2) = ((j + 1) % 3, (j + 2) % 3);
        a[i1][j1] * a[i2][j2] - a[i1][j2] * a[i2][j1]
    };
    let det: f64 = (0..3).map(|j| a[0][j] * c(0, j)).sum();
    if !(det.is_finite() && det.abs() > 1e-300) {
        return None;
    }
    Some(std::array::from_fn(|i| {
        std::array::from_fn(|j| c(j, i) / det)
    }))
}

/// The orthogonal polar factor of `a` (Newton iteration).
fn orthonormalise(mut a: M3) -> Option<M3> {
    for _ in 0..30 {
        let inv_t = transpose(&inverse3(&a)?);
        let next: M3 =
            std::array::from_fn(|i| std::array::from_fn(|j| 0.5 * (a[i][j] + inv_t[i][j])));
        let change: f64 = (0..3)
            .flat_map(|i| (0..3).map(move |j| (i, j)))
            .map(|(i, j)| (next[i][j] - a[i][j]).abs())
            .sum();
        a = next;
        if change < 1e-14 {
            break;
        }
    }
    a.iter().flatten().all(|v| v.is_finite()).then_some(a)
}

/// A level camera's pan and tilt from a field-to-camera rotation (rows
/// right, down, forward); the roll left over is ignored.
fn pan_tilt(r: &M3) -> (f64, f64) {
    let f = r[2];
    (f[0].atan2(f[1]), (-f[2]).clamp(-1.0, 1.0).asin())
}

/// Pan, tilt and focal of a level camera at `centre` from two or more ground
/// points: Wahba's rotation at every focal of a log grid, the best kept.
fn start_at(
    centre: FieldPoint,
    pairs: &[([f64; 2], [f64; 2])],
    centre_px: [f64; 2],
    grid: u32,
) -> Option<(f64, f64, f64)> {
    if pairs.len() < 2 || grid == 0 {
        return None;
    }
    let mut best: Option<(f64, f64, f64, f64)> = None;
    for i in 0..=grid {
        let f = (500.0_f64.ln()
            + f64::from(i) / f64::from(grid) * (400_000.0_f64.ln() - 500.0_f64.ln()))
        .exp();
        // B = sum q d^T; R maximises tr(R^T B): the polar factor of B.
        let mut b = [[0.0; 3]; 3];
        let mut rays = Vec::new();
        for (g, px) in pairs {
            let d = FieldVector::new(g[0] - centre.x, g[1] - centre.y, -centre.z).normalised()?;
            let q = FieldVector::new((px[0] - centre_px[0]) / f, (px[1] - centre_px[1]) / f, 1.0)
                .normalised()?;
            for (r, qv) in [q.x, q.y, q.z].into_iter().enumerate() {
                for (c, dv) in [d.x, d.y, d.z].into_iter().enumerate() {
                    b[r][c] += qv * dv;
                }
            }
            rays.push((q, d));
        }
        let Some(r) = orthonormalise(b) else { continue };
        let det = r[0][0] * (r[1][1] * r[2][2] - r[1][2] * r[2][1])
            - r[0][1] * (r[1][0] * r[2][2] - r[1][2] * r[2][0])
            + r[0][2] * (r[1][0] * r[2][1] - r[1][1] * r[2][0]);
        if det <= 0.0 {
            continue;
        }
        let cost: f64 = rays
            .iter()
            .map(|(q, d)| {
                let rd: [f64; 3] =
                    std::array::from_fn(|k| r[k][0] * d.x + r[k][1] * d.y + r[k][2] * d.z);
                (rd[0] - q.x).powi(2) + (rd[1] - q.y).powi(2) + (rd[2] - q.z).powi(2)
            })
            .sum::<f64>()
            * f
            * f;
        if best.as_ref().is_none_or(|b| cost < b.0) {
            let (pan, tilt) = pan_tilt(&r);
            best = Some((cost, pan, tilt, f));
        }
    }
    best.map(|(_, p, t, f)| (p, t, f))
}

fn ground_points(obs: &[SpaceObservation]) -> Vec<([f64; 2], [f64; 2])> {
    obs.iter()
        .filter_map(|o| match o.target {
            SpaceTarget::Ground(Target::Point(p)) => Some((p, [o.px.u, o.px.v])),
            SpaceTarget::Fixed(p) if p[2] == 0.0 => Some(([p[0], p[1]], [o.px.u, o.px.v])),
            _ => None,
        })
        .collect()
}

/// A camera at `centre` looking along `(pan, tilt)` with focal `f`, level,
/// no distortion, the principal point at the raster centre.
fn simple_camera(
    input: &RefInput,
    centre: FieldPoint,
    ptz: [f64; 3],
    centre_px: [f64; 2],
) -> CameraModel {
    CameraModel {
        mount: CameraMount {
            camera: input.camera.clone(),
            rotation_centre: centre,
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: input.raster,
        principal_point: ImagePoint::new(centre_px[0], centre_px[1]),
        max_valid_radius: 2.0,
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: ptz[0],
                tilt_rad: ptz[1],
                focal_px: ptz[2],
            },
            distortion: RadialDistortion::NONE,
        },
    }
}

/// Ground observations of one reference for the start (no nuisance).
fn ground_observations(obs: &[SpaceObservation]) -> Vec<super::Observation> {
    obs.iter()
        .filter_map(|o| match o.target {
            SpaceTarget::Ground(t) => Some(super::Observation {
                px: o.px,
                target: t,
                label: String::new(),
            }),
            _ => None,
        })
        .collect()
}

fn capped_cost(cam: &CameraModel, obs: &[super::Observation]) -> f64 {
    obs.iter()
        .map(|o| match observation_residual(cam, o) {
            Some((v, n)) => v[..n].iter().map(|r| (r * r).min(2500.0)).sum::<f64>(),
            None => {
                2500.0
                    * if matches!(o.target, Target::Point(_)) {
                        2.0
                    } else {
                        1.0
                    }
            }
        })
        .sum()
}

/// The local start problem: centre, pan, tilt and ln focal of one reference
/// against its ground observations.
struct Local<'a> {
    input: &'a RefInput,
    obs: &'a [super::Observation],
    centre_px: [f64; 2],
}

impl Problem for Local<'_> {
    fn residuals(&self, x: &[f64], _: Option<usize>, _: &[f64]) -> Vec<f64> {
        let cam = simple_camera(
            self.input,
            FieldPoint::new(x[0], x[1], x[2]),
            [x[3], x[4], x[5].exp()],
            self.centre_px,
        );
        let mut r = Vec::new();
        for o in self.obs {
            let n = if matches!(o.target, Target::Point(_)) {
                2
            } else {
                1
            };
            let (v, _) = observation_residual(&cam, o).unwrap_or(([50.0; 2], n));
            r.extend(v[..n].iter().map(|v| v.clamp(-50.0, 50.0)));
        }
        r
    }
}

/// The camera centre, truth-free: on the reference with the most ground
/// rows, a coarse grid of directions (every 15 degrees of azimuth, 1.5 to
/// 24 degrees of elevation) and distances (30 to 480 m) from its ground
/// points' centroid, each scored with the best pan, tilt and focal for its
/// ground points; the six best refined by a local fit on every ground
/// observation, the lowest cost kept.
fn start_centre(input: &RefInput, centre_px: [f64; 2]) -> Option<FieldPoint> {
    let rows = |r: &ReferenceInput| -> usize {
        r.obs
            .iter()
            .filter(|o| matches!(o.target, SpaceTarget::Ground(_)))
            .map(|o| o.target.rows())
            .sum()
    };
    let reference = input
        .references
        .iter()
        .filter(|r| ground_points(&r.obs).len() >= 2)
        .max_by_key(|r| rows(r))?;
    let pairs = ground_points(&reference.obs);
    let obs = ground_observations(&reference.obs);
    let n = pairs.len() as f64;
    let g = [
        pairs.iter().map(|p| p.0[0]).sum::<f64>() / n,
        pairs.iter().map(|p| p.0[1]).sum::<f64>() / n,
    ];
    let mut candidates = Vec::new();
    for ia in 0..24 {
        let az = f64::from(ia) * 15.0_f64.to_radians();
        for el_deg in [1.5_f64, 3.0, 6.0, 12.0, 24.0] {
            let el = el_deg.to_radians();
            for d in [30.0, 60.0, 120.0, 240.0, 480.0] {
                let c = FieldPoint::new(
                    g[0] + d * el.cos() * az.cos(),
                    g[1] + d * el.cos() * az.sin(),
                    d * el.sin(),
                );
                let Some((pan, tilt, f)) = start_at(c, &pairs, centre_px, 40) else {
                    continue;
                };
                let cost = capped_cost(&simple_camera(input, c, [pan, tilt, f], centre_px), &obs);
                candidates.push((cost, [c.x, c.y, c.z, pan, tilt, f.ln()]));
            }
        }
    }
    candidates.sort_by(|a, b| a.0.total_cmp(&b.0));
    let local = Local {
        input,
        obs: &obs,
        centre_px,
    };
    let mut best: Option<(f64, FieldPoint)> = None;
    for (_, x0) in candidates.into_iter().take(6) {
        let Ok(fit) = lm::solve(&local, x0.to_vec(), &[1e-6, 1e-6, 1e-6, 1e-7, 1e-7, 1e-7]) else {
            continue;
        };
        let c = FieldPoint::new(fit.x[0], fit.x[1], fit.x[2]);
        if c.z <= 0.0 {
            continue;
        }
        let cost = capped_cost(
            &simple_camera(input, c, [fit.x[3], fit.x[4], fit.x[5].exp()], centre_px),
            &obs,
        );
        if best.as_ref().is_none_or(|b| cost < b.0) {
            best = Some((cost, c));
        }
    }
    best.map(|b| b.1)
}

fn ground_hit(cam: &CameraModel, px: ImagePoint) -> Option<[f64; 2]> {
    let ray = cam.pixel_ray(px)?;
    (ray.direction.z < -1e-12).then(|| {
        let p = ray.at(-ray.origin.z / ray.direction.z);
        [p.x, p.y]
    })
}

// ---------------------------------------------------------------------------
// The solve
// ---------------------------------------------------------------------------

fn validate(input: &RefInput) -> Result<(), RefError> {
    let bad = |d: String| Err(RefError::BadInput(d));
    let s = input.settings;
    let positive = [
        s.outlier_sigmas,
        s.principal_point_sigma_px,
        s.nodal_sigma_m,
        s.attitude_sigma_rad,
        s.distortion_sigma,
    ];
    if s.fixed_error_model
        .is_some_and(|m| !m.iter().all(|v| v.is_finite() && *v >= 0.0))
    {
        return bad("fixed error model".into());
    }
    if input.raster.width == 0
        || input.raster.height == 0
        || !positive.iter().all(|v| v.is_finite() && *v > 0.0)
        || !(s.bias_floor_px.is_finite() && s.bias_floor_px >= 0.0)
    {
        return bad("raster or settings".into());
    }
    if input.references.is_empty() {
        return Err(RefError::TooFewObservations("no reference".into()));
    }
    let mut ids = std::collections::BTreeSet::new();
    for r in &input.references {
        if r.id.is_empty() || !ids.insert(&r.id) {
            return bad(format!("empty or duplicate reference id `{}`", r.id));
        }
        for o in &r.obs {
            let ok_index = match o.target {
                SpaceTarget::PlanePoint { plane, .. } | SpaceTarget::PlaneLine { plane, .. } => {
                    plane < input.planes.len()
                }
                SpaceTarget::Foot { plane } => plane < input.solved_planes.len(),
                SpaceTarget::Upright { plane, line } => {
                    input.solved_planes.get(plane).is_some_and(|p| {
                        matches!(p.kind, SolvedPlaneKind::Vertical { .. }) && line < p.uprights
                    })
                }
                SpaceTarget::SegmentTop { segment } => segment < input.segments.len(),
                _ => true,
            } && o.nuisance.is_none_or(|g| g < input.nuisances.len())
                && (o.nuisance.is_none() || matches!(o.target, SpaceTarget::Ground(_)));
            if !ok_index || !(o.px.u.is_finite() && o.px.v.is_finite()) || o.label.is_empty() {
                return bad(format!(
                    "reference {}: observation {} is malformed",
                    r.id, o.label
                ));
            }
        }
    }
    for g in &input.nuisances {
        if g.turn.is_some_and(|(c, sg)| {
            !(c[0].is_finite() && c[1].is_finite() && sg.is_finite() && sg > 0.0)
        }) {
            return bad(format!("nuisance {}: turn", g.name));
        }
        if !(g.sigma_x_m.is_finite()
            && g.sigma_x_m > 0.0
            && g.sigma_y_m.is_finite()
            && g.sigma_y_m > 0.0)
        {
            return bad(format!("nuisance {}: sigmas must be positive", g.name));
        }
    }
    let prior_ok = |p: &Prior| p.mean.is_finite() && p.sigma.is_finite() && p.sigma > 0.0;
    for p in &input.solved_planes {
        let ok = match &p.kind {
            SolvedPlaneKind::Vertical {
                facing,
                half_width_m,
                height_m,
                distance_prior,
                distance_start_m,
                ..
            } => {
                unit2(*facing).is_some()
                    && *half_width_m > 0.0
                    && *height_m > 0.0
                    && distance_start_m.is_finite()
                    && distance_prior.as_ref().is_none_or(prior_ok)
            }
            SolvedPlaneKind::Hinged {
                hinge_a,
                hinge_b,
                falls_toward,
                tilt_start_rad,
                tilt_prior,
            } => {
                unit2(*falls_toward).is_some()
                    && hinge_a[2] > 0.0
                    && (hinge_a[2] - hinge_b[2]).abs() < 1e-9
                    && *tilt_start_rad > 0.0
                    && *tilt_start_rad < FRAC_PI_2
                    && tilt_prior.as_ref().is_none_or(prior_ok)
            }
        };
        if !ok {
            return bad(format!("solved plane {}: malformed", p.id));
        }
    }
    for &(k, g) in &input.attached {
        if k >= input.planes.len() || g >= input.nuisances.len() {
            return bad("attached plane or nuisance index".into());
        }
    }
    for s in &input.segments {
        if !prior_ok(&s.length) {
            return bad(format!("standing segment {}: prior", s.name));
        }
    }
    Ok(())
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    let n = v.len();
    if n == 0 {
        0.0
    } else if n.is_multiple_of(2) {
        0.5 * (v[n / 2 - 1] + v[n / 2])
    } else {
        v[n / 2]
    }
}

fn rms(v: &[f64]) -> f64 {
    if v.is_empty() {
        0.0
    } else {
        (v.iter().map(|r| r * r).sum::<f64>() / v.len() as f64).sqrt()
    }
}

/// Starting parameters, or why there are none.
fn start(input: &RefInput, layout: &RefLayout) -> Result<Vec<f64>, RefError> {
    let centre_px = [
        f64::from(input.raster.width) / 2.0,
        f64::from(input.raster.height) / 2.0,
    ];
    let centre = start_centre(input, centre_px).ok_or_else(|| {
        RefError::NoStart(
            "no reference has two ground points and a camera that fits its ground markings".into(),
        )
    })?;
    let mut x = vec![0.0; layout.len];
    x[0] = centre.x;
    x[1] = centre.y;
    x[2] = centre.z;
    x[6] = centre_px[0];
    x[7] = centre_px[1];
    for (r, reference) in input.references.iter().enumerate() {
        let pairs = ground_points(&reference.obs);
        let (pan, tilt, f) = start_at(centre, &pairs, centre_px, 160).ok_or_else(|| {
            RefError::NoStart(format!(
                "reference {}: fewer than two ground points",
                reference.id
            ))
        })?;
        let b = layout.references[r];
        x[b] = pan;
        x[b + 1] = tilt;
        x[b + 2] = f.ln();
    }
    // Solved planes from their foot observations on the starting cameras.
    for (k, spec) in input.solved_planes.iter().enumerate() {
        let Some((s, u)) = layout.planes[k] else {
            continue;
        };
        let mut hits = Vec::new();
        for (r, reference) in input.references.iter().enumerate() {
            let cam = camera_at(input, layout, &x, r);
            for o in &reference.obs {
                if o.target == (SpaceTarget::Foot { plane: k })
                    && let Some(p) = ground_hit(&cam, o.px)
                {
                    hits.push(p);
                }
            }
        }
        match &spec.kind {
            SolvedPlaneKind::Vertical {
                origin,
                facing,
                distance_start_m,
                ..
            } => {
                let n = unit2(*facing).unwrap_or([1.0, 0.0]);
                x[s] = if hits.is_empty() {
                    *distance_start_m
                } else {
                    median(
                        hits.iter()
                            .map(|p| -((p[0] - origin[0]) * n[0] + (p[1] - origin[1]) * n[1]))
                            .collect(),
                    )
                };
                x[s + 1] = 0.0;
            }
            SolvedPlaneKind::Hinged {
                hinge_a,
                falls_toward,
                tilt_start_rad,
                ..
            } => {
                let g = unit2(*falls_toward).unwrap_or([1.0, 0.0]);
                let runs: Vec<f64> = hits
                    .iter()
                    .map(|p| (p[0] - hinge_a[0]) * g[0] + (p[1] - hinge_a[1]) * g[1])
                    .filter(|r| *r > 0.05)
                    .collect();
                x[s] = if runs.is_empty() {
                    *tilt_start_rad
                } else {
                    (hinge_a[2] / median(runs))
                        .atan()
                        .clamp(0.02, FRAC_PI_2 - 0.02)
                };
            }
        }
        // Upright positions: the mean along the starting plane of their rays.
        if let Some(plane) = solved_plane(spec, &x[s..]) {
            for line in 0..spec.uprights {
                let mut us = Vec::new();
                for (r, reference) in input.references.iter().enumerate() {
                    let cam = camera_at(input, layout, &x, r);
                    for o in &reference.obs {
                        if o.target == (SpaceTarget::Upright { plane: k, line })
                            && let Some(ray) = cam.pixel_ray(o.px)
                            && let Some((uv, _)) = plane.intersect(&ray)
                        {
                            us.push(uv.x);
                        }
                    }
                }
                x[u + line] = median(us);
            }
        }
    }
    for (k, seg) in input.segments.iter().enumerate() {
        x[layout.segments[k]] = seg.length.mean;
    }
    Ok(x)
}

fn priors(input: &RefInput, layout: &RefLayout) -> Vec<PriorRow> {
    let s = input.settings;
    let mut v = vec![
        PriorRow {
            parameter: 6,
            mean: f64::from(input.raster.width) / 2.0,
            sigma: s.principal_point_sigma_px,
            group: "principal-point prior".into(),
        },
        PriorRow {
            parameter: 7,
            mean: f64::from(input.raster.height) / 2.0,
            sigma: s.principal_point_sigma_px,
            group: "principal-point prior".into(),
        },
        PriorRow {
            parameter: 5,
            mean: 0.0,
            sigma: s.nodal_sigma_m,
            group: "nodal prior".into(),
        },
    ];
    for p in [3, 4] {
        v.push(PriorRow {
            parameter: p,
            mean: 0.0,
            sigma: s.attitude_sigma_rad,
            group: "head attitude prior".into(),
        });
    }
    for &b in &layout.references {
        for k in [b + 3, b + 4] {
            v.push(PriorRow {
                parameter: k,
                mean: 0.0,
                sigma: s.distortion_sigma,
                group: "distortion prior".into(),
            });
        }
    }
    for (g, &i) in input.nuisances.iter().zip(&layout.nuisances) {
        v.push(PriorRow {
            parameter: i,
            mean: 0.0,
            sigma: g.sigma_x_m,
            group: format!("nuisance {}", g.name),
        });
        v.push(PriorRow {
            parameter: i + 1,
            mean: 0.0,
            sigma: g.sigma_y_m,
            group: format!("nuisance {}", g.name),
        });
        if let Some((_, sigma)) = g.turn {
            v.push(PriorRow {
                parameter: i + 2,
                mean: 0.0,
                sigma,
                group: format!("nuisance {}", g.name),
            });
        }
    }
    for (spec, slot) in input.solved_planes.iter().zip(&layout.planes) {
        let Some((s, _)) = slot else { continue };
        let prior = match &spec.kind {
            SolvedPlaneKind::Vertical { distance_prior, .. } => distance_prior,
            SolvedPlaneKind::Hinged { tilt_prior, .. } => tilt_prior,
        };
        if let Some(p) = prior {
            v.push(PriorRow {
                parameter: *s,
                mean: p.mean,
                sigma: p.sigma,
                group: format!("prior on {} ({})", spec.id, p.provenance),
            });
        }
    }
    for (seg, &i) in input.segments.iter().zip(&layout.segments) {
        v.push(PriorRow {
            parameter: i,
            mean: seg.length.mean,
            sigma: seg.length.sigma,
            group: format!("prior on {} ({})", seg.name, seg.length.provenance),
        });
    }
    v
}

fn steps(input: &RefInput, layout: &RefLayout) -> Vec<f64> {
    let mut s = vec![1e-6; layout.len];
    s[3] = 1e-7;
    s[4] = 1e-7;
    s[6] = 1e-4;
    s[7] = 1e-4;
    for &b in &layout.references {
        s[b] = 1e-7;
        s[b + 1] = 1e-7;
        s[b + 2] = 1e-7;
    }
    for (spec, slot) in input.solved_planes.iter().zip(&layout.planes) {
        if let Some((p, _)) = slot {
            match spec.kind {
                SolvedPlaneKind::Vertical { .. } => s[p + 1] = 1e-7,
                SolvedPlaneKind::Hinged { .. } => s[*p] = 1e-7,
            }
        }
    }
    s
}

/// Sum of `a` and `b` of equal shape.
fn add(a: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    a.iter()
        .zip(b)
        .map(|(r, s)| r.iter().zip(s).map(|(x, y)| x + y).collect())
        .collect()
}

fn mul(a: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let m = b.first().map_or(0, Vec::len);
    a.iter()
        .map(|row| {
            (0..m)
                .map(|j| row.iter().zip(b).map(|(x, r)| x * r[j]).sum())
                .collect()
        })
        .collect()
}

fn tr(a: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let m = a.first().map_or(0, Vec::len);
    (0..m).map(|j| a.iter().map(|r| r[j]).collect()).collect()
}

/// `[[M, M Bᵀ], [B M, B M Bᵀ]]`: a camera-solve covariance part carried into
/// the dependent planes' block.
fn extend(m: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let n1 = m.len();
    let n2 = b.len();
    let bm = mul(b, m);
    let mbt = tr(&bm);
    let bmbt = mul(&bm, &tr(b));
    let mut out = vec![vec![0.0; n1 + n2]; n1 + n2];
    for i in 0..n1 {
        out[i][..n1].copy_from_slice(&m[i]);
        out[i][n1..].copy_from_slice(&mbt[i]);
    }
    for i in 0..n2 {
        out[n1 + i][..n1].copy_from_slice(&bm[i]);
        out[n1 + i][n1..].copy_from_slice(&bmbt[i]);
    }
    out
}

/// A dependent-block-only part of the full covariance.
fn dependent_part(n1: usize, m: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let n2 = m.len();
    let mut out = vec![vec![0.0; n1 + n2]; n1 + n2];
    for i in 0..n2 {
        out[n1 + i][n1..].copy_from_slice(&m[i]);
    }
    out
}

#[allow(
    clippy::too_many_arguments,
    reason = "one solve stage's inputs and accumulators"
)]
fn solve_rounds(
    input: &RefInput,
    layout: &RefLayout,
    joint: &mut Stage<'_>,
    x: &mut Vec<f64>,
    steps: &[f64],
    dropped: &mut Vec<(String, String, String)>,
    iterations: &mut u32,
    what: &str,
) -> Result<lm::Fit, RefError> {
    for round in 0..4 {
        joint.rebuild(x);
        if !joint.dependent {
            check_coverage(input, joint)?;
        }
        let f = lm::solve(&*joint, x.clone(), steps)
            .map_err(|d| RefError::NoConvergence(format!("{what} round {}: {d}", round + 1)))?;
        *iterations += f.iterations;
        x.clone_from(&f.x);
        let count = if round == 3 {
            0
        } else {
            reject(input, layout, joint, &f, dropped)
        };
        if count == 0 {
            return Ok(f);
        }
    }
    Err(RefError::NoConvergence(format!("{what}: no fit")))
}

/// A solved plane or upright left with no observation (all rejected).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Empty {
    Plane(usize),
    Upright(usize, usize),
}

/// Why one attempt stopped.
enum Attempt {
    Failed(RefError),
    Empty(Vec<Empty>),
}

impl From<RefError> for Attempt {
    fn from(e: RefError) -> Attempt {
        Attempt::Failed(e)
    }
}

/// The stage's solved planes and uprights with no active observation.
fn emptied(input: &RefInput, joint: &Stage<'_>) -> Vec<Empty> {
    let mut seen = std::collections::BTreeSet::new();
    for (r, reference) in input.references.iter().enumerate() {
        for &(o, _) in &joint.active[r] {
            match reference.obs[o].target {
                SpaceTarget::Foot { plane } => {
                    seen.insert(Empty::Plane(plane));
                }
                SpaceTarget::Upright { plane, line } => {
                    seen.insert(Empty::Upright(plane, line));
                }
                _ => {}
            }
        }
    }
    let mut out = Vec::new();
    for (k, spec) in input.solved_planes.iter().enumerate() {
        if joint.layout.planes[k].is_none() || spec.dependent != joint.dependent {
            continue;
        }
        if !seen.contains(&Empty::Plane(k)) {
            out.push(Empty::Plane(k));
            continue;
        }
        for l in 0..spec.uprights {
            if !seen.contains(&Empty::Upright(k, l)) {
                out.push(Empty::Upright(k, l));
            }
        }
    }
    out
}

/// Calibrate every reference of one camera jointly (module docs). A solved
/// plane (or one of its uprights) whose observations are all rejected as
/// outliers is dropped, with a note, and the solve is repeated: it is then
/// not evidenced, never solved from nothing.
pub fn calibrate(input: &RefInput) -> Result<RefSolution, RefError> {
    let mut work = input.clone();
    let mut notes = Vec::new();
    for _ in 0..8 {
        match calibrate_once(&work) {
            Ok(mut s) => {
                s.notes.splice(0..0, notes);
                return Ok(s);
            }
            Err(Attempt::Failed(e)) => return Err(e),
            Err(Attempt::Empty(list)) => {
                for e in list.into_iter().rev() {
                    match e {
                        Empty::Plane(k) => {
                            notes.push(format!(
                                "plane {}: every observation was rejected as an outlier, so it is not solved (no plane e95 for it)",
                                work.solved_planes[k].id
                            ));
                            for r in &mut work.references {
                                r.obs.retain(|o| {
                                    !matches!(o.target, SpaceTarget::Foot { plane } | SpaceTarget::Upright { plane, .. } if plane == k)
                                });
                            }
                        }
                        Empty::Upright(k, l) => {
                            notes.push(format!(
                                "plane {}: upright {l}'s observations were all rejected as outliers; dropped",
                                work.solved_planes[k].id
                            ));
                            for r in &mut work.references {
                                r.obs.retain(|o| {
                                    o.target != SpaceTarget::Upright { plane: k, line: l }
                                });
                                for o in &mut r.obs {
                                    if let SpaceTarget::Upright { plane, line } = &mut o.target
                                        && *plane == k
                                        && *line > l
                                    {
                                        *line -= 1;
                                    }
                                }
                            }
                            work.solved_planes[k].uprights -= 1;
                        }
                    }
                }
            }
        }
    }
    Err(RefError::NoConvergence(
        "planes kept losing every observation".into(),
    ))
}

fn calibrate_once(input: &RefInput) -> Result<RefSolution, Attempt> {
    validate(input)?;
    let solved: Vec<bool> = (0..input.solved_planes.len())
        .map(|k| {
            input.references.iter().any(|r| {
                r.obs
                    .iter()
                    .any(|o| matches!(o.target, SpaceTarget::Foot { plane } if plane == k))
            })
        })
        .collect();
    let layout = RefLayout::build(input, &solved);
    let mut notes = Vec::new();
    for (spec, on) in input.solved_planes.iter().zip(&solved) {
        if !on {
            notes.push(format!(
                "plane {}: no foot line observed, so it is not solved (no plane e95 for it)",
                spec.id
            ));
        }
    }
    let mut x = start(input, &layout)?;
    let steps = steps(input, &layout);
    let n1 = layout.stage1_len;
    let mut steps1 = steps.clone();
    steps1[n1..].iter_mut().for_each(|v| *v = 0.0);
    let mut steps2 = steps.clone();
    steps2[..n1].iter_mut().for_each(|v| *v = 0.0);
    let n_refs = input.references.len();
    let touches: Vec<Vec<bool>> = (0..layout.len)
        .map(|k| {
            (0..n_refs)
                .map(|r| {
                    let b = layout.references[r];
                    let own = (b..b + 5).contains(&k);
                    let other_ref = layout.references.iter().any(|&c| (c..c + 5).contains(&k));
                    own || !other_ref
                })
                .collect()
        })
        .collect();
    let all_priors = priors(input, &layout);
    let kept: Vec<Vec<bool>> = input
        .references
        .iter()
        .map(|r| vec![true; r.obs.len()])
        .collect();
    let mut joint = Stage {
        input,
        layout: &layout,
        active: vec![Vec::new(); n_refs],
        kept: kept.clone(),
        priors: all_priors
            .iter()
            .filter(|p| p.parameter < n1)
            .cloned()
            .collect(),
        prior_px: 0.5,
        observation_rows: 0,
        total_rows: 0,
        touches,
        dependent: false,
    };
    let mut dropped = Vec::new();
    let mut iterations = 0;
    // Two passes: the second weights the priors by the first pass's
    // observation sigma, so a prior counts as much as its sigma says against
    // the data actually seen; every reported covariance is the sandwich, so
    // the weighting changes efficiency, never honesty.
    let mut fit = solve_rounds(
        input,
        &layout,
        &mut joint,
        &mut x,
        &steps1,
        &mut dropped,
        &mut iterations,
        "pass 1",
    )?;
    let empty = emptied(input, &joint);
    if !empty.is_empty() {
        return Err(Attempt::Empty(empty));
    }
    let (_, model, _) = covariance(input, &joint, &fit)?;
    joint.prior_px = (model.within_px.powi(2) + model.between_px.powi(2))
        .sqrt()
        .max(0.05);
    fit = solve_rounds(
        input,
        &layout,
        &mut joint,
        &mut x,
        &steps1,
        &mut dropped,
        &mut iterations,
        "pass 2",
    )?;
    let empty = emptied(input, &joint);
    if !empty.is_empty() {
        return Err(Attempt::Empty(empty));
    }
    let (c1, error_model, budget1) = covariance(input, &joint, &fit)?;
    let obs_rows1 = joint.observation_rows;
    let residual_px_rms = rms(&fit.residuals[..obs_rows1]);
    // The dependent planes on the solved cameras.
    let (matrix, budget) = if layout.len > n1 {
        let mut dep = Stage {
            input,
            layout: &layout,
            active: vec![Vec::new(); n_refs],
            kept: joint.kept.clone(),
            priors: all_priors
                .iter()
                .filter(|p| p.parameter >= n1)
                .cloned()
                .collect(),
            prior_px: joint.prior_px,
            observation_rows: 0,
            total_rows: 0,
            touches: vec![vec![true; n_refs]; layout.len],
            dependent: true,
        };
        let f2 = solve_rounds(
            input,
            &layout,
            &mut dep,
            &mut x,
            &steps2,
            &mut dropped,
            &mut iterations,
            "dependent planes",
        )?;
        let empty = emptied(input, &dep);
        if !empty.is_empty() {
            return Err(Attempt::Empty(empty));
        }
        joint.kept.clone_from(&dep.kept);
        let rows = dep.observation_rows;
        let jp: Vec<Vec<f64>> = f2.jacobian.clone();
        let jc =
            lm::jacobian(&dep, &f2.x, &steps1, &f2.residuals).map_err(RefError::NoConvergence)?;
        let qp = lm::information_inverse(&jp).ok_or_else(|| {
            RefError::NoConvergence("dependent plane information is singular".into())
        })?;
        // B = -Q_p J_pᵀ J_c over observation rows (prior rows have no camera term).
        let jpt_jc = mul(&tr(&jp[..rows]), &jc[..rows]);
        let b: Vec<Vec<f64>> = mul(&qp, &jpt_jc)
            .into_iter()
            .map(|r| r.into_iter().map(|v| -v).collect())
            .collect();
        let sand = |inner: &[Vec<f64>]| mul(&mul(&qp, inner), &qp);
        let (w, bb) = (
            error_model.within_px.powi(2),
            error_model.between_px.powi(2),
        );
        let n2 = qp.len();
        let mut noise = vec![vec![0.0; n2]; n2];
        let mut bias = vec![vec![0.0; n2]; n2];
        // One cluster per (label, component) across the references, as in
        // the camera stage (D-082 (c)).
        let mut clusters: BTreeMap<(&str, usize), Vec<usize>> = BTreeMap::new();
        for (r, reference) in input.references.iter().enumerate() {
            for &(o, row) in &dep.active[r] {
                let obs = &reference.obs[o];
                for c in 0..obs.target.rows() {
                    clusters
                        .entry((obs.label.as_str(), c))
                        .or_default()
                        .push(row + c);
                }
            }
        }
        for row in &jp[..rows] {
            for i in 0..n2 {
                for k in 0..n2 {
                    noise[i][k] += w * row[i] * row[k];
                }
            }
        }
        for rows_c in clusters.values() {
            let mut sum = vec![0.0; n2];
            for &r in rows_c {
                for (a, v) in sum.iter_mut().zip(&jp[r]) {
                    *a += v;
                }
            }
            for i in 0..n2 {
                for k in 0..n2 {
                    bias[i][k] += bb * sum[i] * sum[k];
                }
            }
        }
        let mut budget: Vec<BudgetPart> = budget1
            .iter()
            .map(|p| BudgetPart {
                source: p.source.clone(),
                matrix: extend(&p.matrix, &b),
            })
            .collect();
        let names: Vec<String> = input
            .solved_planes
            .iter()
            .filter(|p| p.dependent)
            .map(|p| p.id.to_string())
            .collect();
        budget.push(BudgetPart {
            source: format!("dependent-plane observations ({})", names.join(", ")),
            matrix: dependent_part(n1, &sand(&add(&noise, &bias))),
        });
        let mut groups: Vec<String> = Vec::new();
        for pr in &dep.priors {
            if !groups.contains(&pr.group) {
                groups.push(pr.group.clone());
            }
        }
        for g in groups {
            let mut inner = vec![vec![0.0; n2]; n2];
            for (i, pr) in dep.priors.iter().enumerate() {
                if pr.group == g {
                    let row = &jp[rows + i];
                    for a in 0..n2 {
                        for c in 0..n2 {
                            inner[a][c] += dep.prior_px * dep.prior_px * row[a] * row[c];
                        }
                    }
                }
            }
            budget.push(BudgetPart {
                source: g,
                matrix: dependent_part(n1, &sand(&inner)),
            });
        }
        let mut total = vec![vec![0.0; layout.len]; layout.len];
        for part in &budget {
            total = add(&total, &part.matrix);
        }
        (total, budget)
    } else {
        (c1, budget1)
    };
    if matrix.iter().flatten().any(|v| !v.is_finite()) || matrix.len() != layout.len {
        return Err(
            RefError::NoConvergence("non-finite or misshapen joint covariance".into()).into(),
        );
    }
    let final_x = x;
    let se: Vec<f64> = (0..layout.len)
        .map(|i| matrix[i][i].max(0.0).sqrt())
        .collect();
    let mut references = Vec::new();
    for (r, reference) in input.references.iter().enumerate() {
        let cam = camera_at(input, &layout, &final_x, r);
        let kept_obs: Vec<&SpaceObservation> = reference
            .obs
            .iter()
            .zip(&joint.kept[r])
            .filter(|(o, k)| **k && evaluate(input, &layout, &final_x, &cam, o).is_some())
            .map(|(o, _)| o)
            .collect();
        let rows: Vec<f64> = kept_obs
            .iter()
            .filter(|o| !layout.dependent(input, &o.target))
            .filter_map(|o| {
                evaluate(input, &layout, &final_x, &cam, o).map(|(v, n)| v[..n].to_vec())
            })
            .flatten()
            .collect();
        let footprints = kept_obs
            .iter()
            .filter_map(|o| footprint(input, &layout, &final_x, &cam, o))
            .collect();
        let b = layout.references[r];
        references.push(ReferenceFit {
            id: reference.id.clone(),
            ptz: cam.pose.ptz,
            distortion: cam.pose.distortion,
            residual_px_rms: rms(&rows),
            rows: rows.len(),
            dropped: joint.kept[r].iter().filter(|k| !**k).count(),
            footprints,
            se: std::array::from_fn(|i| se[b + i]),
        });
    }
    let mut planes = Vec::new();
    for (k, spec) in input.solved_planes.iter().enumerate() {
        let Some((s, u)) = layout.planes[k] else {
            planes.push(None);
            continue;
        };
        let Some(plane) = solved_plane(spec, &final_x[s..]) else {
            return Err(RefError::NoConvergence(format!(
                "plane {}: solved outside its range",
                spec.id
            ))
            .into());
        };
        let n = match spec.kind {
            SolvedPlaneKind::Vertical { .. } => 2,
            SolvedPlaneKind::Hinged { .. } => 1,
        };
        // 6 x 6 covariance of the plane vector by central differences.
        let mut jac = vec![[0.0; 6]; n];
        for (i, row) in jac.iter_mut().enumerate() {
            let h = steps[s + i];
            let mut p = final_x[s..s + n].to_vec();
            p[i] += h;
            let a = solved_plane(spec, &p).map(|q| plane_vector(&q));
            p[i] -= 2.0 * h;
            let b = solved_plane(spec, &p).map(|q| plane_vector(&q));
            if let (Some(a), Some(b)) = (a, b) {
                for c in 0..6 {
                    row[c] = (a[c] - b[c]) / (2.0 * h);
                }
            }
        }
        let mut c6 = [[0.0; 6]; 6];
        for (i, ci) in c6.iter_mut().enumerate() {
            for (j, cij) in ci.iter_mut().enumerate() {
                let mut v = 0.0;
                for a in 0..n {
                    for b in 0..n {
                        v += jac[a][i] * matrix[s + a][s + b] * jac[b][j];
                    }
                }
                *cij = v;
            }
        }
        for i in 0..6 {
            for j in 0..i {
                let m = 0.5 * (c6[i][j] + c6[j][i]);
                c6[i][j] = m;
                c6[j][i] = m;
            }
        }
        for i in 0..6 {
            // Exact zeros where the plane vector does not move, so the file
            // check sees a zero row, not rounding.
            if jac.iter().all(|r| r[i] == 0.0) {
                for j in 0..6 {
                    c6[i][j] = 0.0;
                    c6[j][i] = 0.0;
                }
            }
        }
        let mut parameters = Vec::new();
        match spec.kind {
            SolvedPlaneKind::Vertical { .. } => {
                parameters.push(("distance_m".into(), final_x[s], se[s]));
                parameters.push(("yaw_rad".into(), final_x[s + 1], se[s + 1]));
                for line in 0..spec.uprights {
                    parameters.push((
                        format!("upright_{line}_u_m"),
                        final_x[u + line],
                        se[u + line],
                    ));
                }
            }
            SolvedPlaneKind::Hinged { .. } => {
                parameters.push(("tilt_rad".into(), final_x[s], se[s]))
            }
        }
        let observations = input
            .references
            .iter()
            .flat_map(|r| &r.obs)
            .filter(|o| {
                matches!(o.target, SpaceTarget::Foot { plane } | SpaceTarget::Upright { plane, .. } if plane == k)
            })
            .count();
        planes.push(Some(PlaneFit {
            plane,
            covariance6: c6,
            parameters,
            observations,
        }));
    }
    let nuisances = layout
        .nuisances
        .iter()
        .map(|&i| ([final_x[i], final_x[i + 1]], [se[i], se[i + 1]]))
        .collect();
    if se[5] > input.settings.nodal_sigma_m * 0.9 {
        notes.push(format!(
            "nodal offset is set by its prior N(0, {} m), not by the references (standard error {:.3} m)",
            input.settings.nodal_sigma_m, se[5]
        ));
    }
    Ok(RefSolution {
        input: input.clone(),
        mount_se: std::array::from_fn(|i| se[i]),
        principal_point_se_px: [se[6], se[7]],
        residual_px_rms,
        steps,
        covariance: matrix,
        budget,
        error_model,
        references,
        planes,
        nuisances,
        iterations,
        dropped,
        notes,
        x: final_x,
        layout,
    })
}

fn check_coverage(input: &RefInput, joint: &Stage<'_>) -> Result<(), RefError> {
    for (r, reference) in input.references.iter().enumerate() {
        let rows: usize = joint.active[r]
            .iter()
            .map(|&(o, _)| reference.obs[o].target.rows())
            .sum();
        let labels: std::collections::BTreeSet<_> = joint.active[r]
            .iter()
            .map(|&(o, _)| &reference.obs[o].label)
            .collect();
        if rows < input.settings.min_rows_per_reference || labels.len() < 3 {
            return Err(RefError::TooFewObservations(format!(
                "reference {}: {rows} scalar residuals from {} labels (needs {} from 3)",
                reference.id,
                labels.len(),
                input.settings.min_rows_per_reference
            )));
        }
    }
    Ok(())
}

fn reject(
    input: &RefInput,
    layout: &RefLayout,
    joint: &mut Stage<'_>,
    fit: &lm::Fit,
    dropped: &mut Vec<(String, String, String)>,
) -> usize {
    let r = &fit.residuals[..joint.observation_rows];
    let centre = median(r.to_vec());
    let sigma = (1.4826 * median(r.iter().map(|v| (v - centre).abs()).collect())).max(1e-9);
    let mut count = 0;
    let _ = layout;
    for (ri, reference) in input.references.iter().enumerate() {
        for &(o, row) in &joint.active[ri] {
            let n = reference.obs[o].target.rows();
            let largest = fit.residuals[row..row + n]
                .iter()
                .map(|v| v.abs())
                .fold(0.0, f64::max);
            if largest > input.settings.outlier_sigmas * sigma {
                joint.kept[ri][o] = false;
                count += 1;
                dropped.push((
                    reference.id.clone(),
                    reference.obs[o].label.clone(),
                    format!("outlier, {:.1} robust sigmas", largest / sigma),
                ));
            }
        }
    }
    count
}

type CovarianceParts = (Vec<Vec<f64>>, ErrorModel, Vec<BudgetPart>);

/// The names of the parameters, for messages.
fn parameter_names(input: &RefInput, layout: &RefLayout) -> Vec<String> {
    let mut n: Vec<String> = ["cx", "cy", "cz", "roll", "pitch", "nodal", "cu", "cv"]
        .map(String::from)
        .to_vec();
    n.resize(layout.len, String::new());
    for (r, &b) in layout.references.iter().enumerate() {
        for (i, w) in ["pan", "tilt", "ln_f", "k1", "k2"].iter().enumerate() {
            n[b + i] = format!("{}:{w}", input.references[r].id);
        }
    }
    for (g, &i) in layout.nuisances.iter().enumerate() {
        n[i] = format!("{}:dx", input.nuisances[g].name);
        n[i + 1] = format!("{}:dy", input.nuisances[g].name);
        if input.nuisances[g].turn.is_some() {
            n[i + 2] = format!("{}:turn", input.nuisances[g].name);
        }
    }
    for (k, slot) in layout.planes.iter().enumerate() {
        if let Some((s, u)) = slot {
            let spec = &input.solved_planes[k];
            n[*s] = format!("{}:first", spec.id);
            if matches!(spec.kind, SolvedPlaneKind::Vertical { .. }) {
                n[s + 1] = format!("{}:yaw", spec.id);
                for l in 0..spec.uprights {
                    n[u + l] = format!("{}:upright{l}", spec.id);
                }
            }
        }
    }
    for (k, &i) in layout.segments.iter().enumerate() {
        n[i] = format!("{}:length", input.segments[k].name);
    }
    n
}

/// Why the information of a stage is singular: its parameters with no
/// information, by name.
fn singular_detail(input: &RefInput, joint: &Stage<'_>, fit: &lm::Fit) -> String {
    let names = parameter_names(input, joint.layout);
    let free: Vec<usize> = (0..joint.layout.len)
        .filter(|&k| (k < joint.layout.stage1_len) != joint.dependent)
        .collect();
    let empty: Vec<String> = free
        .iter()
        .enumerate()
        .filter(|(c, _)| {
            fit.jacobian
                .iter()
                .all(|row| row.get(*c).is_none_or(|v| *v == 0.0))
        })
        .map(|(_, &k)| names[k].clone())
        .collect();
    if empty.is_empty() {
        "every parameter has observations; a combination is undetermined".into()
    } else {
        format!("no observation constrains {}", empty.join(", "))
    }
}

/// The sandwich covariance, its error model and its parts by source.
fn covariance(
    input: &RefInput,
    joint: &Stage<'_>,
    fit: &lm::Fit,
) -> Result<CovarianceParts, RefError> {
    let inverse = lm::information_inverse(&fit.jacobian).ok_or_else(|| {
        RefError::NoConvergence(format!(
            "joint information is singular; covariance is undefined ({})",
            singular_detail(input, joint, fit)
        ))
    })?;
    // Clusters (label, component) over observation rows, across every
    // reference of the camera: a marking's bias is a property of the marking
    // (its painted edge, its chalk, how it is clicked), so every reference
    // that sees it shares it (D-082 (c), franky's review: per-reference
    // clusters counted about 46 independent biases as 202 and made the maps
    // over-confident). D-049's within term stays per row. Each cluster is
    // tagged ground or off-ground for the budget.
    let mut clusters: BTreeMap<(&str, u8), (Vec<usize>, bool)> = BTreeMap::new();
    let mut off_rows = vec![false; joint.observation_rows];
    for (r, reference) in input.references.iter().enumerate() {
        for &(o, row) in &joint.active[r] {
            let obs = &reference.obs[o];
            let off = obs.target.off_ground();
            for c in 0..obs.target.rows() {
                let e = clusters
                    .entry((obs.label.as_str(), c as u8))
                    .or_insert((Vec::new(), off));
                e.0.push(row + c);
                off_rows[row + c] = off;
            }
        }
    }
    let list: Vec<Vec<usize>> = clusters.values().map(|(v, _)| v.clone()).collect();
    let model = match input.settings.fixed_error_model {
        Some([w, b]) => ErrorModel {
            within_px: w,
            between_px: b,
            between_estimated_px: b,
            clusters: list.len(),
        },
        None => moments_components(
            &fit.residuals[..joint.observation_rows],
            &list,
            &fit.jacobian[..joint.observation_rows],
            &inverse,
            input.settings.bias_floor_px,
        )
        .map_err(|e| RefError::NoConvergence(e.to_string()))?,
    };
    let p = inverse.len();
    let (w, b) = (model.within_px.powi(2), model.between_px.powi(2));
    let sandwich = |m: &dyn Fn(&mut Vec<Vec<f64>>)| {
        let mut inner = vec![vec![0.0; p]; p];
        m(&mut inner);
        // Q inner Q
        let qi: Vec<Vec<f64>> = (0..p)
            .map(|i| {
                (0..p)
                    .map(|j| (0..p).map(|k| inverse[i][k] * inner[k][j]).sum())
                    .collect()
            })
            .collect();
        let mut out: Vec<Vec<f64>> = (0..p)
            .map(|i| {
                (0..p)
                    .map(|j| (0..p).map(|k| qi[i][k] * inverse[k][j]).sum())
                    .collect()
            })
            .collect();
        for i in 0..p {
            for j in 0..i {
                let m = 0.5 * (out[i][j] + out[j][i]);
                out[i][j] = m;
                out[j][i] = m;
            }
        }
        out
    };
    let add_outer = |inner: &mut Vec<Vec<f64>>, v: &[f64], s: f64| {
        for i in 0..p {
            if v[i] == 0.0 {
                continue;
            }
            for j in 0..p {
                inner[i][j] += s * v[i] * v[j];
            }
        }
    };
    let j = &fit.jacobian;
    let mut budget = Vec::new();
    for off in [false, true] {
        let noise = sandwich(&|inner: &mut Vec<Vec<f64>>| {
            for (row, &o) in off_rows.iter().enumerate() {
                if o == off {
                    add_outer(inner, &j[row], w);
                }
            }
        });
        let bias = sandwich(&|inner: &mut Vec<Vec<f64>>| {
            for (rows, o) in clusters.values() {
                if *o != off {
                    continue;
                }
                let mut s = vec![0.0; p];
                for &row in rows {
                    for (a, v) in s.iter_mut().zip(&j[row]) {
                        *a += v;
                    }
                }
                add_outer(inner, &s, b);
            }
        });
        if off {
            let sum: Vec<Vec<f64>> = (0..p)
                .map(|i| (0..p).map(|k| noise[i][k] + bias[i][k]).collect())
                .collect();
            if off_rows.iter().any(|o| *o) {
                budget.push(BudgetPart {
                    source: "plane-feature observations".into(),
                    matrix: sum,
                });
            }
        } else {
            budget.push(BudgetPart {
                source: "marking bias (estimated or floored)".into(),
                matrix: bias,
            });
            budget.push(BudgetPart {
                source: "per-sample noise".into(),
                matrix: noise,
            });
        }
    }
    let mut groups: Vec<String> = Vec::new();
    for pr in &joint.priors {
        if !groups.contains(&pr.group) {
            groups.push(pr.group.clone());
        }
    }
    for g in groups {
        let m = sandwich(&|inner: &mut Vec<Vec<f64>>| {
            for (i, pr) in joint.priors.iter().enumerate() {
                if pr.group == g {
                    add_outer(
                        inner,
                        &j[joint.observation_rows + i],
                        joint.prior_px * joint.prior_px,
                    );
                }
            }
        });
        budget.push(BudgetPart {
            source: g,
            matrix: m,
        });
    }
    let mut total = vec![vec![0.0; p]; p];
    for part in &budget {
        for i in 0..p {
            for k in 0..p {
                total[i][k] += part.matrix[i][k];
            }
        }
    }
    if total.iter().flatten().any(|v| !v.is_finite()) {
        return Err(RefError::NoConvergence(
            "non-finite joint covariance".into(),
        ));
    }
    Ok((total, model, budget))
}

/// `p` moved by nuisance group `g`'s parameters `q` (its base ends turned
/// about the pivot and translated).
pub fn moved(p: &SurfacePlane, g: &NuisanceGroup, q: &[f64]) -> SurfacePlane {
    let a = rigid(g, q, [p.base_a.x, p.base_a.y]);
    let b = rigid(g, q, [p.base_b.x, p.base_b.y]);
    SurfacePlane {
        base_a: SurfacePoint::new(a[0], a[1]),
        base_b: SurfacePoint::new(b[0], b[1]),
        ..p.clone()
    }
}

impl RefSolution {
    /// Each attached plane at the solution, translated by its nuisance's
    /// estimate, with its D-074 6 x 6 covariance (both base ends move with
    /// the one offset).
    pub fn attached_planes(&self) -> Vec<(SurfacePlane, [[f64; 6]; 6])> {
        self.input
            .attached
            .iter()
            .filter_map(|&(k, gi)| {
                let p = self.input.planes.get(k)?;
                let g = self.input.nuisances.get(gi)?;
                let i = *self.layout.nuisances.get(gi)?;
                let n = g.parameters();
                let q = self.x.get(i..i + n)?.to_vec();
                let vec6 = |pl: &SurfacePlane| plane_vector(pl);
                let mut jac = vec![[0.0; 6]; n];
                for (a, row) in jac.iter_mut().enumerate() {
                    let h = self.steps[i + a];
                    let mut up = q.clone();
                    up[a] += h;
                    let mut dn = q.clone();
                    dn[a] -= h;
                    let (pu, pd) = (vec6(&moved(p, g, &up)), vec6(&moved(p, g, &dn)));
                    for c in 0..6 {
                        row[c] = (pu[c] - pd[c]) / (2.0 * h);
                    }
                }
                let mut m = [[0.0; 6]; 6];
                for (r, mr) in m.iter_mut().enumerate() {
                    for (c, mc) in mr.iter_mut().enumerate() {
                        let mut v = 0.0;
                        for a in 0..n {
                            for b in 0..n {
                                v += jac[a][r] * self.covariance[i + a][i + b] * jac[b][c];
                            }
                        }
                        *mc = v;
                    }
                }
                for r in 0..6 {
                    for c in 0..r {
                        let v = 0.5 * (m[r][c] + m[c][r]);
                        m[r][c] = v;
                        m[c][r] = v;
                    }
                    if jac.iter().all(|row| row[r] == 0.0) {
                        for c in 0..6 {
                            m[r][c] = 0.0;
                            m[c][r] = 0.0;
                        }
                    }
                }
                Some((moved(p, g, &q), m))
            })
            .collect()
    }
}

/// What a map of one reference is taken on.
#[derive(Clone, Debug, PartialEq)]
pub enum MapSurface {
    Ground,
    /// A known plane (it does not move with the parameters).
    Known(SurfacePlane),
    /// A known plane translated by nuisance group `nuisance`'s offset.
    Attached {
        plane: SurfacePlane,
        nuisance: usize,
    },
    /// Solved plane `k` ([`RefInput::solved_planes`]).
    Solved(usize),
}

/// One reference of a solution as the confidence module's world.
pub struct ReferenceWorld<'a> {
    pub solution: &'a RefSolution,
    pub reference: usize,
    pub surface: MapSurface,
}

impl crate::confidence::World for ReferenceWorld<'_> {
    fn camera(&self, x: &[f64]) -> Option<CameraModel> {
        (x.len() == self.solution.layout.len).then(|| self.solution.camera_at(x, self.reference))
    }

    fn plane(&self, x: &[f64]) -> Option<Option<SurfacePlane>> {
        match &self.surface {
            MapSurface::Ground => Some(None),
            MapSurface::Known(p) => Some(Some(p.clone())),
            MapSurface::Attached { plane, nuisance } => {
                let i = *self.solution.layout.nuisances.get(*nuisance)?;
                let g = self.solution.input.nuisances.get(*nuisance)?;
                Some(Some(moved(plane, g, x.get(i..i + g.parameters())?)))
            }
            MapSurface::Solved(k) => self.solution.plane_at(x, *k).map(Some),
        }
    }
}

impl RefSolution {
    /// The confidence module's view of the solution's parameters.
    pub fn joint(&self) -> crate::confidence::JointCovariance<'_> {
        crate::confidence::JointCovariance {
            x: &self.x,
            steps: &self.steps,
            covariance: &self.covariance,
        }
    }

    /// The solution's covariance parts by source, for
    /// [`crate::confidence::variance_shares`].
    pub fn budget_parts(&self) -> Vec<(String, &[Vec<f64>])> {
        self.budget
            .iter()
            .map(|p| (p.source.clone(), p.matrix.as_slice()))
            .collect()
    }
}
