//! Venue calibration (card M2-03; SPEC §4.2, §4.5, §4.6, §7.6, §8.3, §9.2).
//!
//! From annotated frames of one camera (zoom sweeps with and without an
//! extender, locked shots, optional moving frames) [`solve::calibrate`]
//! recovers the [`CameraMount`], one [`LensProfile`] per lens configuration
//! (principal point and distortion versus focal), a crown fit with its
//! decision, and a fixed pose with covariance for every locked shot.
//! [`file`] reads and writes the venue file and the lens files that record
//! the result (SPEC §9.2, docs/DECISIONS.md D-047).
//!
//! The types in this module are the interface between the solver, the file
//! format and `notele-tools calibrate`; they carry no I/O.

pub mod file;
mod lm;
pub mod reference;
pub mod solve;

#[cfg(test)]
mod tests;

use crate::CameraId;
use crate::camera::{CameraMount, LensProfile, LensProfileError, Ptz, RadialDistortion};
use crate::field::SurfaceModel;
use crate::geometry::{FieldPoint, ImagePoint, ImageSize};
use crate::tracking::{PoseCovariance, SolveQuality};
use std::fmt;

/// A marking's centre line on the field (field frame, metres; SPEC §4.1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CentreCurve {
    /// A straight stripe whose centre line runs from `a` to `b` (its painted
    /// extent). Residuals use the infinite supporting line (point-to-line,
    /// not clamped to the extent); the extent is used only by the extent
    /// check.
    Segment { a: [f64; 2], b: [f64; 2] },
    /// An arc of a circle: centre, centre-line radius, start angle and
    /// signed sweep in radians, counter-clockwise seen from `+z`, from `+x`
    /// (SPEC §9.1). Residuals use the whole supporting circle.
    Arc {
        centre: [f64; 2],
        radius_m: f64,
        start_rad: f64,
        sweep_rad: f64,
    },
}

/// What an annotated image position is on the field.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Target {
    /// A known surface position (a crossing or a centre): two residuals.
    Point([f64; 2]),
    /// Somewhere on a marking's centre line (a line or arc sample): one
    /// residual, the signed image distance to the projected curve.
    Curve(CentreCurve),
}

/// One annotated image position (SPEC §4.4 image frame).
#[derive(Clone, Debug, PartialEq)]
pub struct Observation {
    pub px: ImagePoint,
    pub target: Target,
    /// The feature or marking it came from, for reports.
    pub label: String,
}

/// How a frame takes part in the calibration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FrameRole {
    /// One step of a zoom sweep with the head locked: every frame of the
    /// named sweep shares one pan and tilt (the head did not move), so the
    /// zoom centre fixes the principal point; each frame's own focal length
    /// and distortion are fitted, and the distortion becomes a sample of its
    /// lens profile.
    Sweep { sweep: String },
    /// A frame of the locked shot named here: its distortion comes from the
    /// lens profile, and all frames of the shot share one fixed pose.
    Locked { shot: String },
    /// Any other frame (a pan, a moving shot): it constrains the mount; its
    /// distortion comes from the lens profile.
    Moving,
}

/// One annotated frame of the tuning set.
#[derive(Clone, Debug, PartialEq)]
pub struct CalFrame {
    /// Unique and stable, e.g. `<annotation file>#<frame>`.
    pub id: String,
    pub role: FrameRole,
    /// The lens configuration (lens plus any extender) the frame was shot
    /// with; one [`LensProfile`] is solved per distinct value.
    pub lens: String,
    pub obs: Vec<Observation>,
}

/// The verifier's configured contrast, in 10-bit luma codes (SPEC §8.3):
/// a sample hits when its centre differs from both outside samples in the
/// same direction by at least this. Provisional; card M3-07 tunes it with
/// evidence. At calibration a marking whose contrast is below twice this is
/// flagged not verifiable in the venue file.
pub const DEFAULT_VERIFY_CONTRAST_CODES: f64 = 20.0;

/// Limits and tolerances of a calibration. [`CalSettings::DEFAULT`] holds
/// the values the card states and justifies (docs/STATUS.md, M2-03).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CalSettings {
    /// A frame needs at least this many scalar residuals (a point gives two,
    /// a curve sample one) from at least three distinct markings, or it is
    /// dropped and reported.
    pub min_residuals_per_frame: usize,
    /// A lens needs at least this many sweep frames ...
    pub min_sweep_steps: usize,
    /// ... spanning at least this ratio of largest to smallest focal length.
    pub min_zoom_ratio: f64,
    /// Sorted focals within this ratio of the knot's smallest focal merge
    /// into one sweep knot (bounded span, not chained adjacent ratios); the
    /// written range is `(fmin / ratio, fmax * ratio)`, holding end distortion.
    /// Default 1.01: one mechanical zoom position scatters under fitting noise
    /// (1799.6/1799.7 versus 1800 px, about 0.02% in the synthetic proof).
    /// The existing 1% knot resolution is also the end tolerance, at least
    /// 50 times that scatter, not an assumption that held-end error is small:
    /// corner checks and truth comparisons cover the entire written range.
    /// Must be finite, greater than 1.0 and at most 1.05 (D-049).
    pub focal_end_ratio: f64,
    /// Minimum shared marking-bias sigma in pixels, finite and nonnegative.
    /// Default 0.05: the snap's documented +/-0.086 px per-line pixel-phase
    /// bias (D-028; measured placed-position RMS 0.055 px, STATUS M2-02)
    /// has sigma 0.086/sqrt(3) = 0.0497 px as a uniform error, rounded up.
    /// Bias absorbed into the fit cannot be recovered from its residuals;
    /// a larger estimated component takes over. Real snap bias is M2-13b.
    pub bias_floor_px: f64,
    /// A curve sample whose surface position lies beyond its marking's
    /// painted extent by more than this, after a fit, is dropped and
    /// counted (M2-13a A2 follow-up).
    pub extent_tolerance_m: f64,
    /// Residuals above this many robust standard deviations are dropped
    /// and counted, then the solve is repeated.
    pub outlier_sigmas: f64,
    /// The crown is adopted only if the fitted height exceeds this many
    /// standard errors ...
    pub crown_significance: f64,
    /// ... and this height (SPEC §4.2, D-031 h).
    pub crown_min_height_m: f64,
}

impl CalSettings {
    pub const DEFAULT: CalSettings = CalSettings {
        min_residuals_per_frame: 8,
        min_sweep_steps: 3,
        min_zoom_ratio: 1.5,
        focal_end_ratio: 1.01,
        bias_floor_px: 0.05,
        extent_tolerance_m: 0.10,
        outlier_sigmas: 5.0,
        crown_significance: 2.0,
        crown_min_height_m: 0.005,
    };
}

/// Everything the solver needs.
#[derive(Clone, Debug, PartialEq)]
pub struct CalInput {
    pub camera: CameraId,
    pub raster: ImageSize,
    /// The operator's rough camera position (field frame, metres), the
    /// starting point of the search; it need only be within a few metres.
    pub approx_centre: FieldPoint,
    /// The half width used by the crown model `z = -h (y / w)^2` (SPEC §4.2).
    pub crown_half_width_m: f64,
    pub frames: Vec<CalFrame>,
    pub settings: CalSettings,
    /// Lens ids calibrated in fixed-focal mode (D-052): no sweep; the lens
    /// carries exactly one locked shot, whose own focal and distortion are
    /// fitted and written as a one-sample profile spanning
    /// `focal / focal_end_ratio ..= focal * focal_end_ratio`. The zoom must
    /// stay at that shot's position; any other focal is refused by the
    /// existing profile-range checks. Moving frames on such a lens are not
    /// part of the joint fit (they are hand-solved at evaluation only).
    pub fixed_focal: Vec<String>,
}

impl CalInput {
    /// Whether `lens` is calibrated in fixed-focal mode (D-052).
    pub fn is_fixed_focal(&self, lens: &str) -> bool {
        self.fixed_focal.iter().any(|l| l == lens)
    }
}

/// The solved mount and its standard errors.
#[derive(Clone, Debug, PartialEq)]
pub struct MountFit {
    pub mount: CameraMount,
    /// Standard errors of rotation centre x, y, z (m), roll, pitch (rad)
    /// and nodal offset (m).
    pub se: [f64; 6],
}

/// One sweep frame's contribution to a lens profile.
#[derive(Clone, Debug, PartialEq)]
pub struct StepFit {
    pub frame: String,
    pub focal_px: f64,
    pub distortion: RadialDistortion,
    /// Standard errors of `k1`, `k2`.
    pub se_k: [f64; 2],
    pub residual_px_rms: f64,
    pub residuals: usize,
}

/// One lens configuration's profile and evidence.
#[derive(Clone, Debug, PartialEq)]
pub struct LensFit {
    pub lens: String,
    /// Passes [`LensProfile::check`]; its fitted swept range is widened by
    /// [`CalSettings::focal_end_ratio`], with distortion held at the end
    /// samples there. Corner validation covers the whole written range.
    pub profile: LensProfile,
    /// Standard errors of the principal point, pixels.
    pub principal_point_se_px: [f64; 2],
    /// Ordered by focal length.
    pub steps: Vec<StepFit>,
}

/// The crown term's fit and the decision taken (SPEC §4.2, D-031 h).
#[derive(Clone, Debug, PartialEq)]
pub struct CrownFit {
    /// Signed fitted height `h` (positive: centre high).
    pub height_m: f64,
    pub se_m: f64,
    /// `height_m > crown_significance * se_m && height_m > crown_min_height_m`.
    pub adopted: bool,
    /// What the venue file records: `Flat` unless adopted.
    pub surface: SurfaceModel,
}

/// A locked shot's pose (SPEC §7.6).
#[derive(Clone, Debug, PartialEq)]
pub struct FixedPoseFit {
    pub shot: String,
    pub lens: String,
    pub ptz: Ptz,
    /// The profile's distortion at `ptz.focal_px`.
    pub distortion: RadialDistortion,
    /// Over `(pan_rad, tilt_rad, ln focal_px)`: the shot's block of the
    /// joint calibration covariance (so it carries the mount's, principal
    /// point's and lens profile's own uncertainty, not only the pose's given
    /// them), using absorption-aware within/between marking-error moments
    /// and the shared snap-bias floor (D-049).
    /// All frames of a locked shot share image-group marking biases.
    /// This is marginal uncertainty, not conditioning on the recovered mount.
    pub covariance: PoseCovariance,
    pub quality: SolveQuality,
    /// The tuning frames it was solved from.
    pub frames: Vec<String>,
    /// The full joint covariance propagated to the floor over the region
    /// this shot's observations cover (D-054); what the gate reads.
    pub floor_e95: Option<crate::gate::fixed::FloorE95Map>,
}

/// One frame's solved pose and fit.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameFit {
    pub id: String,
    pub role: FrameRole,
    pub lens: String,
    pub ptz: Ptz,
    pub distortion: RadialDistortion,
    pub residual_px_rms: f64,
    /// Scalar residuals kept.
    pub residuals: usize,
    /// Observations dropped (extent or outlier).
    pub dropped: usize,
}

/// Why an observation was left out of the final fit.
#[derive(Clone, Debug, PartialEq)]
pub enum DropReason {
    /// Beyond its marking's painted extent by this much (m).
    OutsideExtent { by_m: f64 },
    /// Residual this many robust standard deviations out.
    Outlier { sigmas: f64 },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Dropped {
    pub frame: String,
    pub label: String,
    pub reason: DropReason,
}

/// A frame left out of the solve, and why.
#[derive(Clone, Debug, PartialEq)]
pub struct SkippedFrame {
    pub frame: String,
    pub reason: String,
}

/// Estimated observation error components used by every reported covariance
/// and standard error (D-049). Exchangeable rows share a bias within each
/// (image group, marking label, residual component) cluster; components are
/// estimated globally by exact linearised residual moment equations that
/// account for fit absorption (no extra N/(N-p) scaling). The shared sigma
/// used is at least the documented snap-bias floor. Priors are not clustered.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ErrorModel {
    /// Independent within-cluster standard deviation, pixels.
    pub within_px: f64,
    /// Shared between-cluster bias sigma actually used, pixels: the larger
    /// of the estimated component and [`CalSettings::bias_floor_px`].
    pub between_px: f64,
    /// Estimated shared marking-bias sigma before the documented snap floor.
    pub between_estimated_px: f64,
    /// Number of nonempty observation-row clusters, not image groups.
    pub clusters: usize,
}

/// The whole result.
#[derive(Clone, Debug, PartialEq)]
pub struct Calibration {
    pub mount: MountFit,
    pub lenses: Vec<LensFit>,
    pub crown: CrownFit,
    pub fixed_poses: Vec<FixedPoseFit>,
    pub frames: Vec<FrameFit>,
    pub skipped: Vec<SkippedFrame>,
    pub dropped: Vec<Dropped>,
    /// Over every kept scalar residual, pixels.
    pub residual_px_rms: f64,
    /// Observation components used for every reported SE and covariance.
    /// Printed by calibration; the schema-1 venue format is unchanged.
    pub error_model: ErrorModel,
    pub iterations: u32,
    /// Plain statements about what the data could not determine (for
    /// example a nodal offset not separable from the rotation centre).
    pub notes: Vec<String>,
}

/// Why a calibration was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum CalError {
    /// Fewer usable frames or residuals than the problem needs.
    TooFewObservations { detail: String },
    /// A lens has no sweep, too few steps, or too small a zoom range.
    NoZoomRange { lens: String, detail: String },
    /// A frame.s focal length is outside its lens profile.s range: a locked
    /// shot named by its id, or a hand-fitted frame ([`solve::solve_frame_pose`]).
    FocalOutsideProfile { shot: String, focal_px: f64 },
    /// The solver did not converge.
    NoConvergence { detail: String },
    /// The solved profile fails SPEC §4.6 (including the corner check
    /// across the whole focal range).
    BadProfile { lens: String, error: ProfileFault },
    /// Inconsistent input (duplicate frame ids, a shot on two lenses, a
    /// non-finite value).
    BadInput { detail: String },
}

/// How a solved profile failed SPEC §4.6.
#[derive(Clone, Debug, PartialEq)]
pub enum ProfileFault {
    Check(LensProfileError),
    /// A raster corner does not undistort (or round-trip within 1e-6 px) at
    /// this focal length inside the profile's range.
    Corner {
        focal_px: f64,
        corner: usize,
    },
}

impl fmt::Display for CalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CalError::TooFewObservations { detail } => write!(f, "too few observations: {detail}"),
            CalError::NoZoomRange { lens, detail } => {
                write!(f, "lens {lens}: no usable zoom range: {detail}")
            }
            CalError::FocalOutsideProfile { shot, focal_px } => write!(
                f,
                "{shot}: focal {focal_px:.1} px is outside its lens profile's range"
            ),
            CalError::NoConvergence { detail } => write!(f, "the solve did not converge: {detail}"),
            CalError::BadProfile { lens, error } => match error {
                ProfileFault::Check(e) => write!(f, "lens {lens}: profile fails SPEC 4.6: {e}"),
                ProfileFault::Corner { focal_px, corner } => write!(
                    f,
                    "lens {lens}: raster corner {corner} does not undistort at focal {focal_px:.1} px"
                ),
            },
            CalError::BadInput { detail } => write!(f, "bad input: {detail}"),
        }
    }
}

impl std::error::Error for CalError {}
