//! Camera, lens and pose parameterisation (SPEC §4.3 to §4.6) and the one
//! implementation of [`Projection`] (SPEC §4.7, card M1-02).
//!
//! Per venue and camera, fixed: the rotation centre, the mount attitude
//! ("roll" in brief §4.2), the nodal offset, the principal point and the
//! lens's distortion-versus-focal table. Per frame: pan, tilt, focal length
//! and the distortion actually used.
//!
//! Nothing here panics: every operation that can fail on its inputs
//! (behind the camera, outside the lens's valid radius, a non-converging
//! inverse, a malformed lens table) returns `None` or an error.

use crate::CameraId;
use crate::geometry::{
    CameraPoint, FieldPoint, FieldRay, FieldVector, ImagePoint, ImageSize, NormalisedPoint,
    Rotation,
};
use std::fmt;

/// How the pan axis of a tripod head deviates from the field's vertical
/// (SPEC §4.5). Fixed per venue camera; solved once at venue calibration.
///
/// The head frame `H` is the field frame rotated by
/// `M = R_y(roll_rad) * R_x(pitch_rad)`, where `R_a(t)` is a right-handed
/// rotation by `t` about field axis `a`. A level head has both angles zero
/// and `H` equals the field frame.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct MountAttitude {
    /// Rotation about field `+y`, radians.
    pub roll_rad: f64,
    /// Rotation about field `+x`, radians.
    pub pitch_rad: f64,
}

/// The fixed part of one camera's geometry in one venue (SPEC §4.5).
#[derive(Clone, Debug, PartialEq)]
pub struct CameraMount {
    pub camera: CameraId,
    /// The point the head pans and tilts about, field frame, metres.
    pub rotation_centre: FieldPoint,
    pub attitude: MountAttitude,
    /// Distance from the rotation centre to the projection centre along the
    /// optical axis, metres, positive forward (SPEC §4.5). Constant over the
    /// zoom range in Phase 1; M3 measures whether that holds.
    pub nodal_offset_m: f64,
}

/// Radial lens distortion, Brown-Conrady polynomial on undistorted
/// normalised coordinates (SPEC §4.6):
/// `s = 1 + k1 * r^2 + k2 * r^4`, `r^2 = x^2 + y^2`, distorted = `s * (x, y)`.
/// Negative `k1` is barrel distortion. No tangential terms.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct RadialDistortion {
    pub k1: f64,
    pub k2: f64,
}

/// One calibrated point of a zoom lens's distortion-versus-focal table.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LensSample {
    /// Focal length in pixels at which `distortion` was calibrated.
    pub focal_px: f64,
    pub distortion: RadialDistortion,
}

/// The fixed part of a camera's lens model (SPEC §4.6). Calibrated per
/// camera and lens; reused across venues when the lens is the same.
#[derive(Clone, Debug, PartialEq)]
pub struct LensProfile {
    /// Active raster the profile is calibrated for.
    pub raster: ImageSize,
    /// Principal point in image coordinates. Constant over zoom in Phase 1.
    pub principal_point: ImagePoint,
    /// Distortion prior as a function of focal length, sorted by
    /// `focal_px` ascending, interpolated linearly in `ln(focal_px)`.
    /// At least one sample.
    pub samples: Vec<LensSample>,
    /// Smallest and largest focal length (pixels) the lens can produce,
    /// including any range extender the profile covers. A solve outside this
    /// range is rejected (SPEC §7.3).
    pub focal_range_px: (f64, f64),
    /// Largest undistorted radius `r` the profile is valid for: at most the
    /// radius where the radial magnification `d(r s(r))/dr` falls to
    /// [`MIN_RADIAL_SLOPE`] for every sample (SPEC §4.6). Projections beyond
    /// it are invalid.
    pub max_valid_radius: f64,
}

/// The per-frame variable part of the camera (SPEC §4.5).
///
/// Viewing direction in the head frame: `f = (sin pan * cos tilt,
/// cos pan * cos tilt, -sin tilt)`. Pan zero, tilt zero looks along `+y`
/// (across the field from the reference sideline); positive pan turns toward
/// `+x`; positive tilt looks down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ptz {
    pub pan_rad: f64,
    pub tilt_rad: f64,
    /// Focal length in pixels of the active raster (square pixels).
    pub focal_px: f64,
}

/// Everything that varies per frame: pan, tilt, focal length and the
/// distortion used for that frame (SPEC §4.5). The distortion normally comes
/// from the [`LensProfile`] at `ptz.focal_px`; the solver may refine it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CameraPose {
    pub ptz: Ptz,
    pub distortion: RadialDistortion,
}

/// A complete camera for one frame: the fixed mount and lens plus the
/// per-frame pose. This is what projection takes.
#[derive(Clone, Debug, PartialEq)]
pub struct CameraModel {
    pub mount: CameraMount,
    pub raster: ImageSize,
    pub principal_point: ImagePoint,
    pub max_valid_radius: f64,
    pub pose: CameraPose,
}

/// Projection through the camera and lens model (SPEC §4.7). The single
/// implementation lives in `notele-core` (card M1-02); the GPU shader is
/// tested against it (SPEC §4.8). No crate writes its own.
pub trait Projection {
    /// Field-to-camera rotation for this frame (SPEC §4.5).
    fn rotation(&self) -> Rotation;

    /// Projection centre in the field frame for this frame (SPEC §4.5).
    fn centre(&self) -> FieldPoint;

    /// Field point to camera frame. Always defined.
    fn field_to_camera(&self, p: FieldPoint) -> CameraPoint;

    /// Field point to distorted image point. `None` if the point is not in
    /// front of the camera or falls outside the lens's valid radius.
    fn project(&self, p: FieldPoint) -> Option<ImagePoint>;

    /// Distorted image point to undistorted normalised coordinates
    /// (iterative inverse of the distortion, SPEC §4.6). `None` if it does
    /// not converge within the valid radius.
    fn undistort(&self, px: ImagePoint) -> Option<NormalisedPoint>;

    /// The field-frame ray through an image point.
    fn pixel_ray(&self, px: ImagePoint) -> Option<FieldRay>;
}

// ---------------------------------------------------------------------------
// Mount attitude and pose (SPEC §4.5)
// ---------------------------------------------------------------------------

impl MountAttitude {
    /// `M = R_y(roll_rad) * R_x(pitch_rad)`: head frame to field frame
    /// (a head-frame vector `v_H` is `M * v_H` in the field frame).
    pub fn matrix(&self) -> Rotation {
        Rotation::about_y(self.roll_rad).compose(&Rotation::about_x(self.pitch_rad))
    }
}

/// Camera axes in the head frame for a pan and tilt (SPEC §4.5): right
/// `r_H`, down `d_H = f_H x r_H`, forward `f_H`.
fn head_axes(pan_rad: f64, tilt_rad: f64) -> [[f64; 3]; 3] {
    let (sp, cp) = pan_rad.sin_cos();
    let (st, ct) = tilt_rad.sin_cos();
    let f = [sp * ct, cp * ct, -st];
    let r = [cp, -sp, 0.0];
    let d = [
        f[1] * r[2] - f[2] * r[1],
        f[2] * r[0] - f[0] * r[2],
        f[0] * r[1] - f[1] * r[0],
    ];
    [r, d, f]
}

impl Ptz {
    /// Viewing direction in the head frame,
    /// `f_H = (sin p * cos t, cos p * cos t, -sin t)` (SPEC §4.5).
    pub fn forward_in_head(&self) -> [f64; 3] {
        head_axes(self.pan_rad, self.tilt_rad)[2]
    }
}

// ---------------------------------------------------------------------------
// Radial distortion and its inverse (SPEC §4.6)
// ---------------------------------------------------------------------------

/// Convergence tolerance of the distortion inverse, in undistorted `r`
/// (SPEC §4.6).
pub const UNDISTORT_TOLERANCE: f64 = 1e-12;

/// Iteration limit of the distortion inverse's Newton phase (SPEC §4.6):
/// updates of the iterate; the iterate of the last update is still checked
/// for convergence (MB-01 review R4-S1, card t_6f038794).
pub const UNDISTORT_MAX_ITERATIONS: u32 = 20;

/// Halving limit of the distortion inverse's bisection fallback, which
/// runs when the Newton phase has not converged (SPEC §4.6; card
/// t_6f038794, D-077). Every bracket the inverse forms is finite, at most
/// `2^1024` wide, and a halving stops once the width is at most
/// [`UNDISTORT_TOLERANCE`] (> `2^-40`) or the midpoint is an end (adjacent
/// floats): at most 1 064 halvings, so 1 100 always suffice and
/// [`UndistortError::NotConverged`] cannot come from this limit.
pub const UNDISTORT_MAX_BISECTIONS: u32 = 1100;

/// Why the distortion inverse has no root (SPEC §4.6; card t_6f038794,
/// D-077): the located failure the `Option` forms collapse to `None`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum UndistortError {
    /// A non-finite or negative distorted radius or radius limit, or a
    /// non-finite coefficient (or, for a pixel, a focal length that is not
    /// finite and positive).
    BadInput,
    /// The distorted radius `rd` lies beyond the distorted radius of the
    /// valid radius `limit` (`min(r_max, conditioned radius)`): the point
    /// is outside the lens model's domain.
    BeyondValidRadius { rd: f64, limit: f64 },
    /// Neither Newton nor the bisection of the bracket `[lo, hi]` it kept
    /// converged, or no finite bracket was found (`hi` the last tried).
    /// The bisection cannot end here with [`UNDISTORT_MAX_BISECTIONS`]
    /// (see there); it is reported, never folded into a silent `None`, by
    /// the checks that admit lenses and frames
    /// ([`LensProfile::check`], the renderer's view region).
    NotConverged { rd: f64, lo: f64, hi: f64 },
}

impl fmt::Display for UndistortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UndistortError::BadInput => write!(f, "distortion inverse: input not finite"),
            UndistortError::BeyondValidRadius { rd, limit } => write!(
                f,
                "distorted radius {rd} is beyond the valid radius {limit} (undistorted)"
            ),
            UndistortError::NotConverged { rd, lo, hi } => write!(
                f,
                "distortion inverse did not converge for distorted radius {rd} \
                 (bracket [{lo}, {hi}])"
            ),
        }
    }
}

impl std::error::Error for UndistortError {}

/// A pixel the distortion inverse could not undistort, and why.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PixelUndistortError {
    pub px: ImagePoint,
    pub error: UndistortError,
}

impl fmt::Display for PixelUndistortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "pixel ({}, {}): {}", self.px.u, self.px.v, self.error)
    }
}

impl std::error::Error for PixelUndistortError {}

/// Smallest radial magnification `g'(r) = d(r s(r))/dr` inside the valid
/// radius (SPEC §4.6). Where `g'` approaches zero the inverse is ill
/// conditioned (an error `e` in the distorted radius becomes `e / g'` in
/// `r`) and Newton slows to bisection, so the valid radius stops where
/// `g'` falls to this value, inside the turnover.
pub const MIN_RADIAL_SLOPE: f64 = 0.1;

impl RadialDistortion {
    /// No distortion.
    pub const NONE: RadialDistortion = RadialDistortion { k1: 0.0, k2: 0.0 };

    /// `s = 1 + k1 * r^2 + k2 * r^4` for `r2 = r^2`.
    pub fn scale(&self, r2: f64) -> f64 {
        1.0 + r2 * (self.k1 + self.k2 * r2)
    }

    /// The distorted radius `g(r) = r * s(r)`.
    pub fn distorted_radius(&self, r: f64) -> f64 {
        r * self.scale(r * r)
    }

    /// `g'(r) = 1 + 3 k1 r^2 + 5 k2 r^4`.
    fn distorted_radius_slope(&self, r: f64) -> f64 {
        let q = r * r;
        1.0 + q * (3.0 * self.k1 + 5.0 * self.k2 * q)
    }

    /// Undistorted normalised point to distorted normalised point,
    /// `s(r) * (x, y)`. No validity check; see [`Projection::project`].
    pub fn distort(&self, n: NormalisedPoint) -> NormalisedPoint {
        let s = self.scale(n.x * n.x + n.y * n.y);
        NormalisedPoint::new(s * n.x, s * n.y)
    }

    /// The largest `r` such that `g(r) = r * s(r)` is strictly increasing
    /// on `[0, r]`: the first positive root of `g'(r)`, or
    /// `f64::INFINITY` when `g` increases everywhere. `0.0` for
    /// non-finite coefficients (nothing is valid).
    pub fn monotonic_radius(&self) -> f64 {
        self.radius_with_slope(0.0)
    }

    /// The largest `r` such that `g'(ρ) >= MIN_RADIAL_SLOPE` for every
    /// `ρ` in `[0, r]` (SPEC §4.6): the radius out to which the inverse is
    /// well conditioned. Always inside [`RadialDistortion::monotonic_radius`].
    pub fn conditioned_radius(&self) -> f64 {
        self.radius_with_slope(MIN_RADIAL_SLOPE)
    }

    /// First positive `r` with `g'(r) = m` (for `0 <= m < 1`), or
    /// `f64::INFINITY` when `g'` stays above `m`; `0.0` for non-finite
    /// coefficients.
    fn radius_with_slope(&self, m: f64) -> f64 {
        let (k1, k2) = (self.k1, self.k2);
        if !k1.is_finite() || !k2.is_finite() {
            return 0.0;
        }
        // g'(r) - m = (1 - m) + 3 k1 q + 5 k2 q^2 with q = r^2; positive at 0.
        let a = 5.0 * k2;
        let b = 3.0 * k1;
        let c = 1.0 - m;
        let q = if a == 0.0 {
            if b < 0.0 { -c / b } else { f64::INFINITY }
        } else {
            let disc = b * b - 4.0 * a * c;
            if disc < 0.0 {
                f64::INFINITY
            } else {
                // Stable roots of a q^2 + b q + c = 0.
                let sq = disc.sqrt();
                let t = -0.5 * (b + if b >= 0.0 { sq } else { -sq });
                let roots = [t / a, if t == 0.0 { f64::NAN } else { c / t }];
                roots
                    .into_iter()
                    .filter(|q| q.is_finite() && *q > 0.0)
                    .fold(f64::INFINITY, f64::min)
            }
        };
        q.sqrt()
    }

    /// Solves `g(r) = rd` for the undistorted radius `r` in
    /// `[0, min(r_max, conditioned_radius)]` (SPEC §4.6): safeguarded
    /// Newton iteration (a Newton step that leaves the current bracket is
    /// replaced by a bisection step), converged when a step is at most
    /// [`UNDISTORT_TOLERANCE`], checked after every update including the
    /// last of [`UNDISTORT_MAX_ITERATIONS`]; when that has not converged
    /// (Newton can cycle inside a bracket it barely shrinks, MB-01 review
    /// R4-S1), the bracket it kept is bisected to a width of the tolerance
    /// (card t_6f038794, D-077). Every root the Newton phase returned
    /// before that card is returned bit for bit. `None` exactly when
    /// [`RadialDistortion::try_undistort_radius`] gives an error: bad
    /// input, or `rd` beyond the valid radius.
    pub fn undistort_radius(&self, rd: f64, r_max: f64) -> Option<f64> {
        self.try_undistort_radius(rd, r_max).ok()
    }

    /// [`RadialDistortion::undistort_radius`] with the located reason for
    /// a missing root ([`UndistortError`]).
    pub fn try_undistort_radius(&self, rd: f64, r_max: f64) -> Result<f64, UndistortError> {
        self.solve_radius(rd, r_max, UNDISTORT_MAX_BISECTIONS)
    }

    /// The inverse with a given bisection limit (tests force
    /// [`UndistortError::NotConverged`] with a small one).
    pub(crate) fn solve_radius(
        &self,
        rd: f64,
        r_max: f64,
        max_bisections: u32,
    ) -> Result<f64, UndistortError> {
        if !rd.is_finite()
            || rd < 0.0
            || r_max.is_nan()
            || r_max < 0.0
            || !self.k1.is_finite()
            || !self.k2.is_finite()
        {
            return Err(UndistortError::BadInput);
        }
        if rd == 0.0 {
            return Ok(0.0);
        }
        let limit = r_max.min(self.conditioned_radius());
        let mut lo = 0.0_f64;
        // The iterate never leaves [lo, hi], and hi <= limit.
        let mut hi = if limit.is_finite() {
            // A few ulps of slack: a point projected from just inside the
            // limit must come back, whatever the rounding of g.
            if self.distorted_radius(limit) < rd * (1.0 - 8.0 * f64::EPSILON) {
                return Err(UndistortError::BeyondValidRadius { rd, limit });
            }
            limit
        } else {
            // g increases without bound here; find a finite bracket.
            let mut h = rd.max(1.0);
            let mut n = 0;
            while self.distorted_radius(h) < rd {
                h *= 2.0;
                n += 1;
                if n > 64 || !h.is_finite() {
                    return Err(UndistortError::NotConverged { rd, lo: 0.0, hi: h });
                }
            }
            h
        };
        let mut r = rd.clamp(lo, hi);
        // The initial upper end is the valid limit; a root can sit within
        // rounding of it, where every Newton step overshoots. Try it once
        // before bisecting.
        let mut tried_hi = false;
        // UNDISTORT_MAX_ITERATIONS updates; the pass after the last one
        // only checks its iterate (review R4-S1: an update that lands within
        // the tolerance is a root even when it was the last) and takes no
        // further step. The passes before it are main's, unchanged.
        for pass in 0..=UNDISTORT_MAX_ITERATIONS {
            let f = self.distorted_radius(r) - rd;
            if f < 0.0 {
                lo = r;
            } else {
                hi = r;
            }
            if f == 0.0 {
                return Ok(r);
            }
            let slope = self.distorted_radius_slope(r);
            let newton = r - f / slope;
            let newton_ok = slope > 0.0 && newton.is_finite();
            // A Newton step this small has converged, even when rounding
            // puts it on the bracket's edge.
            if newton_ok && (newton - r).abs() <= UNDISTORT_TOLERANCE {
                return Ok(newton.clamp(lo, hi));
            }
            if pass == UNDISTORT_MAX_ITERATIONS {
                break;
            }
            let next = if newton_ok && newton > lo && newton < hi {
                newton
            } else if newton_ok && newton >= hi && !tried_hi {
                tried_hi = true;
                hi
            } else {
                0.5 * (lo + hi)
            };
            if !next.is_finite() {
                break;
            }
            if (next - r).abs() <= UNDISTORT_TOLERANCE {
                return Ok(next);
            }
            r = next;
        }
        // Newton did not converge: it can cycle between two points that
        // both stay inside a bracket it barely shrinks (review R4-S1, the
        // k1 = 3, k2 = -1 lens: steps alternating between r 0.0012 and
        // 1.285). The bracket [lo, hi] it kept holds the root (g(lo) < rd
        // <= g(hi), up to the valid limit's rounding slack), so bisect it
        // to the same tolerance, or until the midpoint is an end (adjacent
        // floats: the root to machine precision).
        for _ in 0..max_bisections {
            let m = lo + 0.5 * (hi - lo);
            if hi - lo <= UNDISTORT_TOLERANCE || m <= lo || m >= hi {
                return Ok(m.clamp(lo, hi));
            }
            if self.distorted_radius(m) < rd {
                lo = m;
            } else {
                hi = m;
            }
        }
        Err(UndistortError::NotConverged { rd, lo, hi })
    }

    /// Distorted normalised point back to undistorted normalised point
    /// (SPEC §4.6), limited to undistorted radius `r_max`.
    pub fn undistort(&self, d: NormalisedPoint, r_max: f64) -> Option<NormalisedPoint> {
        self.try_undistort(d, r_max).ok()
    }

    /// [`RadialDistortion::undistort`] with the located reason for a
    /// missing point.
    pub fn try_undistort(
        &self,
        d: NormalisedPoint,
        r_max: f64,
    ) -> Result<NormalisedPoint, UndistortError> {
        let rd = d.radius();
        let r = self.try_undistort_radius(rd, r_max)?;
        if rd == 0.0 {
            return Ok(NormalisedPoint::new(0.0, 0.0));
        }
        let k = r / rd;
        Ok(NormalisedPoint::new(k * d.x, k * d.y))
    }
}

// ---------------------------------------------------------------------------
// Lens profile (SPEC §4.6)
// ---------------------------------------------------------------------------

/// Why a [`LensProfile`] is unusable.
#[derive(Clone, Debug, PartialEq)]
pub enum LensProfileError {
    /// The distortion table is empty.
    NoSamples,
    /// A sample's focal length is not finite and positive, or the samples
    /// are not in strictly ascending focal order. Index of the sample.
    BadSampleFocal(usize),
    /// A sample's coefficients are not finite. Index of the sample.
    BadSampleDistortion(usize),
    /// `focal_range_px` is not a finite, positive, ordered pair.
    BadFocalRange,
    /// `max_valid_radius` is not finite and positive.
    BadValidRadius,
    /// `max_valid_radius` exceeds the conditioned radius of this sample's
    /// distortion ([`RadialDistortion::conditioned_radius`], SPEC §4.6).
    /// Index of the sample.
    ValidRadiusBeyondConditioned(usize),
    /// The principal point is not on the raster.
    BadPrincipalPoint,
    /// At the shortest focal length a raster corner falls outside
    /// `max_valid_radius`, so it could not be undistorted. Index of the
    /// corner in [`ImageSize::corners`] order.
    CornerOutsideValidRadius(usize),
    /// At the shortest focal length the distortion inverse did not
    /// converge at a raster corner inside the valid radius (card
    /// t_6f038794, D-077: not expected; reported, never taken for "outside
    /// the valid radius"). Index of the corner and the inverse's error.
    CornerNotInverted(usize, UndistortError),
}

impl fmt::Display for LensProfileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LensProfileError::NoSamples => write!(f, "lens profile has no distortion samples"),
            LensProfileError::BadSampleFocal(i) => write!(
                f,
                "lens sample {i}: focal length must be finite, positive and strictly ascending"
            ),
            LensProfileError::BadSampleDistortion(i) => {
                write!(f, "lens sample {i}: distortion coefficients must be finite")
            }
            LensProfileError::BadFocalRange => {
                write!(f, "focal range must be finite, positive and ordered")
            }
            LensProfileError::BadValidRadius => {
                write!(f, "max_valid_radius must be finite and positive")
            }
            LensProfileError::ValidRadiusBeyondConditioned(i) => write!(
                f,
                "max_valid_radius exceeds the conditioned radius of lens sample {i}"
            ),
            LensProfileError::BadPrincipalPoint => {
                write!(f, "principal point is not on the raster")
            }
            LensProfileError::CornerOutsideValidRadius(i) => write!(
                f,
                "raster corner {i} is outside max_valid_radius at the shortest focal length"
            ),
            LensProfileError::CornerNotInverted(i, e) => {
                write!(f, "raster corner {i} at the shortest focal length: {e}")
            }
        }
    }
}

impl std::error::Error for LensProfileError {}

impl LensProfile {
    /// Checks the profile against SPEC §4.6: a non-empty table in strictly
    /// ascending focal order, finite coefficients, a valid focal range, a
    /// `max_valid_radius` inside every sample's conditioned radius, and every
    /// raster corner undistortable at the shortest focal length. (The
    /// interpolated distortion between two valid samples is valid too:
    /// `g'(r) >= MIN_RADIAL_SLOPE` is linear in `(k1, k2)` for fixed `r`.) The calibration
    /// card decides the margin on top of this.
    pub fn check(&self) -> Result<(), LensProfileError> {
        if self.samples.is_empty() {
            return Err(LensProfileError::NoSamples);
        }
        let mut prev = 0.0;
        for (i, s) in self.samples.iter().enumerate() {
            if !(s.focal_px.is_finite() && s.focal_px > prev) {
                return Err(LensProfileError::BadSampleFocal(i));
            }
            prev = s.focal_px;
            if !(s.distortion.k1.is_finite() && s.distortion.k2.is_finite()) {
                return Err(LensProfileError::BadSampleDistortion(i));
            }
        }
        let (fmin, fmax) = self.focal_range_px;
        if !(fmin.is_finite() && fmax.is_finite() && fmin > 0.0 && fmin <= fmax) {
            return Err(LensProfileError::BadFocalRange);
        }
        if !(self.max_valid_radius.is_finite() && self.max_valid_radius > 0.0) {
            return Err(LensProfileError::BadValidRadius);
        }
        for (i, s) in self.samples.iter().enumerate() {
            if self.max_valid_radius > s.distortion.conditioned_radius() {
                return Err(LensProfileError::ValidRadiusBeyondConditioned(i));
            }
        }
        if !self.raster.contains(self.principal_point) {
            return Err(LensProfileError::BadPrincipalPoint);
        }
        let k = self
            .distortion_at(fmin)
            .ok_or(LensProfileError::BadFocalRange)?;
        for (i, c) in self.raster.corners().into_iter().enumerate() {
            let d = NormalisedPoint::new(
                (c.u - self.principal_point.u) / fmin,
                (c.v - self.principal_point.v) / fmin,
            );
            match k.try_undistort(d, self.max_valid_radius) {
                Ok(_) => {}
                Err(e @ UndistortError::NotConverged { .. }) => {
                    return Err(LensProfileError::CornerNotInverted(i, e));
                }
                Err(_) => return Err(LensProfileError::CornerOutsideValidRadius(i)),
            }
        }
        Ok(())
    }

    /// The distortion prior at `focal_px` (SPEC §4.6): linear interpolation
    /// of `k1` and `k2` in `ln(focal_px)` between the two neighbouring
    /// samples. Between the focal range's ends and the first or last sample
    /// the nearest sample's value is used (no extrapolation). `None` outside
    /// `focal_range_px`, for a non-finite or non-positive focal length, or
    /// for a table that is empty or not strictly ascending.
    pub fn distortion_at(&self, focal_px: f64) -> Option<RadialDistortion> {
        let (fmin, fmax) = self.focal_range_px;
        if !(focal_px.is_finite() && focal_px > 0.0 && focal_px >= fmin && focal_px <= fmax) {
            return None;
        }
        let first = self.samples.first()?;
        if self
            .samples
            .windows(2)
            .any(|w| w.first().map(|s| s.focal_px) >= w.get(1).map(|s| s.focal_px))
        {
            return None;
        }
        if focal_px <= first.focal_px {
            return Some(first.distortion);
        }
        let lf = focal_px.ln();
        for w in self.samples.windows(2) {
            let (Some(a), Some(b)) = (w.first(), w.get(1)) else {
                continue;
            };
            if focal_px <= b.focal_px {
                let la = a.focal_px.ln();
                let lb = b.focal_px.ln();
                let t = ((lf - la) / (lb - la)).clamp(0.0, 1.0);
                // (1 - t) a + t b: exact at both samples.
                return Some(RadialDistortion {
                    k1: (1.0 - t) * a.distortion.k1 + t * b.distortion.k1,
                    k2: (1.0 - t) * a.distortion.k2 + t * b.distortion.k2,
                });
            }
        }
        self.samples.last().map(|s| s.distortion)
    }
}

// ---------------------------------------------------------------------------
// Camera model and the projection (SPEC §4.5, §4.7)
// ---------------------------------------------------------------------------

impl CameraModel {
    /// A camera for one frame with the lens profile's distortion at
    /// `ptz.focal_px` (SPEC §4.6). `None` if the profile does not cover that
    /// focal length.
    pub fn from_profile(mount: CameraMount, lens: &LensProfile, ptz: Ptz) -> Option<CameraModel> {
        let distortion = lens.distortion_at(ptz.focal_px)?;
        Some(CameraModel {
            mount,
            raster: lens.raster,
            principal_point: lens.principal_point,
            max_valid_radius: lens.max_valid_radius,
            pose: CameraPose { ptz, distortion },
        })
    }

    /// The undistorted radius this frame can project and undistort:
    /// `min(max_valid_radius, conditioned radius of this frame's distortion)`.
    /// The second term matters when the solver refines `k1` (SPEC §4.6).
    pub fn valid_radius(&self) -> f64 {
        self.max_valid_radius
            .min(self.pose.distortion.conditioned_radius())
    }

    /// The optical axis (camera `+z`) as a unit field-frame vector.
    pub fn optical_axis(&self) -> FieldVector {
        FieldVector::from_array(self.rotation().apply_transpose([0.0, 0.0, 1.0]))
    }

    /// [`Projection::undistort`] with the located reason for a missing
    /// point: the pixel and the inverse's [`UndistortError`] (card
    /// t_6f038794, D-077).
    pub fn try_undistort(&self, px: ImagePoint) -> Result<NormalisedPoint, PixelUndistortError> {
        let located = |error| PixelUndistortError { px, error };
        let f = self.pose.ptz.focal_px;
        if !(f.is_finite() && f > 0.0) {
            return Err(located(UndistortError::BadInput));
        }
        let d = NormalisedPoint::new(
            (px.u - self.principal_point.u) / f,
            (px.v - self.principal_point.v) / f,
        );
        self.pose
            .distortion
            .try_undistort(d, self.valid_radius())
            .map_err(located)
    }

    /// Camera-frame point to field frame (the inverse of
    /// [`Projection::field_to_camera`]).
    pub fn camera_to_field(&self, p: CameraPoint) -> FieldPoint {
        let v = self.rotation().apply_transpose([p.x, p.y, p.z]);
        let c = self.centre();
        FieldPoint::new(c.x + v[0], c.y + v[1], c.z + v[2])
    }

    /// Camera-frame point to distorted image point (SPEC §4.6): `None`
    /// behind the camera or beyond [`CameraModel::valid_radius`].
    pub fn project_camera_point(&self, p: CameraPoint) -> Option<ImagePoint> {
        let n = p.normalised()?;
        self.normalised_to_image(n)
    }

    /// Undistorted normalised point to distorted image point:
    /// `u = c_u + f * s * x`, `v = c_v + f * s * y` (SPEC §4.6). `None`
    /// beyond [`CameraModel::valid_radius`] or for a non-finite result.
    pub fn normalised_to_image(&self, n: NormalisedPoint) -> Option<ImagePoint> {
        if n.radius() > self.valid_radius() {
            return None;
        }
        let d = self.pose.distortion.distort(n);
        let f = self.pose.ptz.focal_px;
        let px = ImagePoint::new(
            self.principal_point.u + f * d.x,
            self.principal_point.v + f * d.y,
        );
        (px.u.is_finite() && px.v.is_finite()).then_some(px)
    }
}

impl Projection for CameraModel {
    /// `R = [r_H; d_H; f_H] * M^T` (SPEC §4.5).
    fn rotation(&self) -> Rotation {
        let [r, d, f] = head_axes(self.pose.ptz.pan_rad, self.pose.ptz.tilt_rad);
        Rotation::from_rows(r, d, f).compose(&self.mount.attitude.matrix().transpose())
    }

    /// `C = rotation_centre + nodal_offset_m * (M * f_H)` (SPEC §4.5).
    fn centre(&self) -> FieldPoint {
        let f = self
            .mount
            .attitude
            .matrix()
            .apply(self.pose.ptz.forward_in_head());
        self.mount
            .rotation_centre
            .offset(FieldVector::from_array(f), self.mount.nodal_offset_m)
    }

    /// `X_C = R * (X_F - C)` (SPEC §4.5).
    fn field_to_camera(&self, p: FieldPoint) -> CameraPoint {
        let c = p.minus(self.centre());
        let v = self.rotation().apply(c.to_array());
        CameraPoint::new(v[0], v[1], v[2])
    }

    fn project(&self, p: FieldPoint) -> Option<ImagePoint> {
        self.project_camera_point(self.field_to_camera(p))
    }

    fn undistort(&self, px: ImagePoint) -> Option<NormalisedPoint> {
        self.try_undistort(px).ok()
    }

    fn pixel_ray(&self, px: ImagePoint) -> Option<FieldRay> {
        let n = self.undistort(px)?;
        let dir = self.rotation().apply_transpose([n.x, n.y, 1.0]);
        let direction = FieldVector::from_array(dir).normalised()?;
        Some(FieldRay {
            origin: self.centre(),
            direction,
        })
    }
}

#[cfg(test)]
mod tests;
