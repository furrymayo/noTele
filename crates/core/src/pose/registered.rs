//! The registered pose of an operated camera (SPEC §7.7, §21.4; card MB-04r,
//! D-083): the pure maths, generic (any sport, any surface).
//!
//! A venue's reference framings are calibrated cameras (`[[reference]]`,
//! card MB-04) that share one mount. Per frame the render measures where each
//! stored patch of one reference is in the live frame (`notele_render::
//! register`); this module turns those correspondences into the frame's
//! camera:
//!
//! - **Motion model** ([`ReferenceMotion`]): a rotation about the reference camera's
//!   own axes (right, down, forward) and a focal ratio, applied in the
//!   reference's **undistorted** coordinates with its own `k1`, `k2` and the
//!   shared principal point: a reference pixel is undistorted, rotated and
//!   re-projected with focal `f_ref x ratio` ([`warp`]). This is the
//!   rotation-and-zoom model MB-04's accumulation used (D-082 (c)), not a
//!   pixel similarity: a camera turning about a fixed head is exactly this,
//!   whatever the scene's depth (SPEC §21.4 "Why (a) holds").
//! - **Fit** ([`fit`]): Huber IRLS (Gauss-Newton) over the correspondences at
//!   or above the NCC floor, an outlier rule on the robust scale, and the
//!   4 x 4 covariance `s² (JᵀWJ)⁻¹` with `s²` from the weighted residuals
//!   (floored), plus a cluster (sandwich) estimate over image blocks for
//!   spatially correlated errors such as heat shimmer ([`Fit::covariance`]
//!   says which one the gate uses).
//! - **Model check** ([`ModelCheck`]): an 8-parameter homography fitted on the
//!   same inliers with the same weights, in undistorted pixels; if it fits
//!   much better the scene has broken the rotation model (a moved camera,
//!   rolling shutter, shimmer beyond the model) and the frame is refused.
//! - **Refusals** ([`judge`], [`RegistrationRefusal`]): SPEC §21.4's rules with its
//!   values as named constants, one reason per frame in a fixed precedence;
//!   [`judge_with_contrast`] adds the contrast rule of D-083 review round 3
//!   (a transition frame, [`contrast_ratio`]).
//! - **Composition** ([`compose`]): the reference camera with the motion
//!   applied, as a core `CameraModel` whose rotation is exactly the reference
//!   rotation after the motion and whose projection centre is the calibrated
//!   one (the mount attitude is re-expressed, see [`compose`]).
//! - **Error** ([`registration_e95_m`], [`sample_e95_m`]): the motion
//!   covariance propagated to any surface sample as an in-surface 2D e95
//!   (D-054's rule), combined with the reference's map value. The
//!   covariance used ([`Fit::covariance_used`], D-083 review round 2) is the
//!   fit's ([`Fit::covariance`]) plus a **reference term** for what the
//!   frame's residuals cannot see: the stored patches' own remaining
//!   displacement and the common-mode error of the reference, both measured
//!   at calibration from the hold ([`Fit::covariance_reference`],
//!   `venue::file::PatchMean`). A reference without that record has no
//!   covariance used: its registered e95 is infinite (fail-closed). Whether
//!   any graphic may gate on a registered e95 at all is
//!   [`REGISTERED_E95_GATES`].
//!
//! Nothing here stores or changes a reference: every function takes the
//! reference camera by shared reference and returns new values (SPEC §18,
//! the US 8,599,317 row).
//!
//! Pixel thresholds are in 1080p-equivalent pixels; the functions take the
//! live raster's scale (`px_scale`, 1080p-equivalent pixels per raster
//! pixel: 1 at 1920 wide, 2 at 960) and convert at the edges.

use crate::camera::{CameraModel, MountAttitude, Projection};
use crate::confidence::R95;
use crate::gate::fixed::FIXED_E95_SAFETY;
use crate::geometry::{FieldPoint, ImagePoint, ImageSize, NormalisedPoint, Rotation};
use crate::venue::file::PatchMean;

/// Fewer inlier patches than this and the frame is refused (SPEC §21.4).
pub const MIN_INLIERS: usize = 16;
/// Inliers in fewer image quadrants than this and the frame is refused.
pub const MIN_QUADRANTS: usize = 3;
/// A match below this NCC is never an inlier (SPEC §21.4 "an inlier's NCC
/// below 0.5" refuses; in code a match under the floor never enters the fit,
/// so the rule is enforced by construction, and a frame left with fewer than
/// [`MIN_INLIERS`] matches at or above it is refused as [`RegistrationRefusal::NccFloor`]).
pub const MIN_INLIER_NCC: f64 = 0.5;
/// Inliers fewer than this share of the usable patches and the frame is
/// refused as [`RegistrationRefusal::TooFewInliers`] (D-083; a rule narrower
/// than SPEC §21.4's, set on `SYN-BSB-OPCAM`: during a reframe the robust fit
/// can keep a self-consistent wrong subset of 16 to 19 of 34 patches and
/// publish a pose 11 to 16 px off, up to 2.8 in at the zone; on the sweep
/// every published frame beyond the zone's 1 in cut threshold had a share
/// between 0.47 and 0.6, none at or above 0.6 (largest error there 0.52 in):
/// a fit that too many of the reference's usable patches disagree with is
/// not trusted).
pub const MIN_INLIER_SHARE: f64 = 0.6;
/// Inlier RMS residual above this (1080p-equivalent px, the 2D residual
/// length) and the frame is refused.
pub const MAX_RESIDUAL_PX: f64 = 0.5;
/// The model check's margin: the frame is refused when the 8-parameter fit's
/// DOF-corrected RMS is below the 4-parameter fit's by more than this ratio
/// ([`ModelCheck::ratio`] > margin). SPEC gives no number; set on
/// `SYN-BSB-OPCAM` by card MB-04r (D-083).
pub const MODEL_CHECK_MARGIN: f64 = 1.5;
/// A reference's validated focal-ratio range when it states none (SPEC §21.4).
pub const DEFAULT_FOCAL_RATIO_RANGE: [f64; 2] = [0.85, 1.15];
/// Huber's constant on the 2D residual length, in units of the robust
/// per-axis scale: a 2D Gaussian residual is longer with probability
/// `exp(-k²/2)`, 4.4 % at 2.5 (the 1D 1.345 would down-weight 40 % of good
/// matches and make `s²` small).
pub const HUBER_K: f64 = 2.5;
/// A correspondence whose residual exceeds this many robust scales (and
/// [`MAX_RESIDUAL_PX`]) is an outlier.
pub const OUTLIER_SCALES: f64 = 3.0;
/// Least robust scale, 1080p-equivalent px (a noise-free frame would
/// otherwise reject every patch that is not exact).
pub const SCALE_FLOOR_PX: f64 = 0.05;
/// Least residual sigma in the covariance, 1080p-equivalent px (the
/// matcher's sub-pixel floor; a noise-free frame does not get a zero
/// covariance).
pub const SIGMA_FLOOR_PX: f64 = 0.02;
/// Side of the image blocks of the cluster covariance, 1080p-equivalent px
/// (SPEC §21.4's shimmer correlation length reaches 200 px).
pub const CLUSTER_BLOCK_PX: f64 = 240.0;
/// The correlation length of the correlated-error covariance
/// ([`CovarianceKind::PlainInflatedToCorrelated`]), 1080p-equivalent px: the
/// top of SPEC §21.4's heat-shimmer range (20 to 200 px), a stated model,
/// not a value fitted to any venue.
pub const CORRELATION_PX: f64 = 200.0;
/// Gauss-Newton iterations of the 4-parameter fit at most.
pub const MAX_ITERATIONS: u32 = 40;
/// A frame whose inlier patches kept less than this share of their contrast
/// against the track's own recent frames is refused as
/// [`RegistrationRefusal::ContrastDrop`] ([`contrast_ratio`]; D-083 review
/// round 3, a new refusal narrower than SPEC §21.4, for Rayleigh's
/// decision). Why this value: a transition frame (an extender step, an iris
/// flash, a dissolve) that straddles the shutter holds the framing the
/// tracker knows at weight `w` and another image at `1 - w`; it is wrong to
/// publish the known framing exactly when `w` is at most one half (the
/// frame's mid-shutter camera is the other one), and the statistic reads
/// about `w` there (0.43 to 0.45 on `SYN-BSB-GATEOFF` `extender-step`,
/// `w` = 14/32 from its shutter). On good frames it reads about 1: over the
/// 55 420 accepted frames of every `SYN-BSB-OPCAM` clip at seed 1 (clean
/// and 30 Mb/s, both calibrations) its minimum is 0.782, its 0.1st
/// percentile 0.862, its standard deviation 0.032, and no frame there was
/// refused by it. 0.7 sits in that gap: 0.2 above the worst dangerous
/// blend's 0.5, 0.25 above the measured 0.44, 0.08 below the good frames'
/// lowest. On 29 seeds of `extender-step` (20 held out) the transition frame
/// read 0.420 to 0.454 (D-083 round 3).
pub const MIN_CONTRAST_RATIO: f64 = 0.7;
/// The track's recent frames [`contrast_ratio`] compares against: each
/// patch's LK gain on up to this many of the last frames whose matching
/// found the camera on the same reference (their median). Per-frame
/// tracker state, never a reference (D-083 round 3).
pub const CONTRAST_HISTORY: usize = 3;
/// Whether any graphic may gate on a registered e95; false until T-REG's
/// accuracy row passes on the synthetic sweep (D-083). While false the
/// registered graphic gate reads every registered e95 as infinite (a
/// registered graphic never fades in) and says why. **True since D-083
/// review round 2:** with the reference term the zone's corners were covered
/// by their published sample e95 on every leg of the synthetic sweep (clean,
/// 30 Mb/s and the 10 Mb/s set, 0.5 px and 1.26 px calibrations: 99.2 to
/// 100.0 %, none above 2x, worst 1.21x; synthetic only, the real rows pending
/// deployment clips). **Kept true in review round 3 on multi-seed evidence**
/// (D-083 (r3-i)): with the contrast rule, T-REG passed every leg of the
/// repeated sweep (99.1 to 100.0 %, none above 2x) and the extender-step
/// population (29 seeds, 20 held out, and the full GATEOFF set at two unseen
/// seeds) had no refusal before error, no T-WRONG and nothing above 2x.
pub const REGISTERED_E95_GATES: bool = true;

/// The motion of a frame against one reference (module docs): a rotation
/// vector about the reference camera's axes (right `+x`, down `+y`,
/// forward `+z`, SPEC §4.3), radians, and the natural log of the focal ratio
/// (frame focal over reference focal). A reference camera ray `x` is
/// `ReferenceMotion::rotation() * x` in the frame's camera.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ReferenceMotion {
    pub right_rad: f64,
    pub down_rad: f64,
    pub axis_rad: f64,
    pub ln_focal_ratio: f64,
}

impl ReferenceMotion {
    pub const IDENTITY: ReferenceMotion = ReferenceMotion {
        right_rad: 0.0,
        down_rad: 0.0,
        axis_rad: 0.0,
        ln_focal_ratio: 0.0,
    };

    pub fn params(&self) -> [f64; 4] {
        [
            self.right_rad,
            self.down_rad,
            self.axis_rad,
            self.ln_focal_ratio,
        ]
    }

    pub fn from_params(p: [f64; 4]) -> ReferenceMotion {
        ReferenceMotion {
            right_rad: p[0],
            down_rad: p[1],
            axis_rad: p[2],
            ln_focal_ratio: p[3],
        }
    }

    pub fn focal_ratio(&self) -> f64 {
        self.ln_focal_ratio.exp()
    }

    /// The rotation (reference camera to frame camera), Rodrigues' formula.
    pub fn rotation(&self) -> Rotation {
        rotation_vector([self.right_rad, self.down_rad, self.axis_rad])
    }

    /// The motion that takes a reference camera `from` to the camera `to`
    /// (both of one mount): `to`'s rotation times `from`'s transpose, and the
    /// focal ratio. Used to carry a motion measured against one reference to
    /// another by calibrated geometry alone (D-083).
    pub fn between(from: &CameraModel, to: &CameraModel) -> Option<ReferenceMotion> {
        let d = to.rotation().compose(&from.rotation().transpose());
        let w = rotation_log(&d)?;
        let ratio = to.pose.ptz.focal_px / from.pose.ptz.focal_px;
        (ratio.is_finite() && ratio > 0.0).then(|| ReferenceMotion {
            right_rad: w[0],
            down_rad: w[1],
            axis_rad: w[2],
            ln_focal_ratio: ratio.ln(),
        })
    }
}

/// `exp([w]x)`.
pub fn rotation_vector(w: [f64; 3]) -> Rotation {
    let t2 = w[0] * w[0] + w[1] * w[1] + w[2] * w[2];
    let t = t2.sqrt();
    // sin(t)/t and (1 - cos t)/t², by series below 1e-4 rad.
    let (a, b) = if t < 1e-4 {
        (1.0 - t2 / 6.0, 0.5 - t2 / 24.0)
    } else {
        (t.sin() / t, (1.0 - t.cos()) / t2)
    };
    let k = [[0.0, -w[2], w[1]], [w[2], 0.0, -w[0]], [-w[1], w[0], 0.0]];
    let mut m = [[0.0; 3]; 3];
    for (i, row) in m.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            let kk: f64 = (0..3).map(|l| k[i][l] * k[l][j]).sum();
            *v = f64::from(u8::from(i == j)) + a * k[i][j] + b * kk;
        }
    }
    Rotation { m }
}

/// The rotation vector of `r` (inverse of [`rotation_vector`]); `None` at a
/// half turn (never a registration motion).
pub fn rotation_log(r: &Rotation) -> Option<[f64; 3]> {
    let m = &r.m;
    let c = ((m[0][0] + m[1][1] + m[2][2] - 1.0) * 0.5).clamp(-1.0, 1.0);
    let t = c.acos();
    if t > 3.0 {
        return None;
    }
    let v = [m[2][1] - m[1][2], m[0][2] - m[2][0], m[1][0] - m[0][1]];
    let s = if t < 1e-4 {
        0.5 * (1.0 + t * t / 6.0)
    } else {
        t / (2.0 * t.sin())
    };
    Some([v[0] * s, v[1] * s, v[2] * s])
}

/// Projects a reference camera ray into the frame under `rot` and focal
/// `focal`, with the reference's distortion and principal point.
fn project_ray(
    reference: &CameraModel,
    rot: &Rotation,
    focal: f64,
    ray: [f64; 3],
) -> Option<ImagePoint> {
    let x = rot.apply(ray);
    if !above(x[2], 0.0) {
        return None;
    }
    let n = NormalisedPoint::new(x[0] / x[2], x[1] / x[2]);
    if !(n.radius().is_finite() && !above(n.radius(), reference.valid_radius())) {
        return None;
    }
    let d = reference.pose.distortion.distort(n);
    let p = ImagePoint::new(
        reference.principal_point.u + focal * d.x,
        reference.principal_point.v + focal * d.y,
    );
    (p.u.is_finite() && p.v.is_finite()).then_some(p)
}

/// The reference camera ray of a reference pixel (undistorted).
fn ray_of(reference: &CameraModel, q: ImagePoint) -> Option<[f64; 3]> {
    let n = reference.undistort(q)?;
    Some([n.x, n.y, 1.0])
}

/// Where the content at reference pixel `q` is in the frame under `m`
/// (module docs). `None` when `q` cannot be undistorted or the ray leaves
/// the lens's valid radius.
pub fn warp(reference: &CameraModel, m: &ReferenceMotion, q: ImagePoint) -> Option<ImagePoint> {
    let ray = ray_of(reference, q)?;
    project_ray(
        reference,
        &m.rotation(),
        reference.pose.ptz.focal_px * m.focal_ratio(),
        ray,
    )
}

/// The inverse of [`warp`]: the reference pixel whose content is at frame
/// pixel `p` under `m`.
pub fn unwarp(reference: &CameraModel, m: &ReferenceMotion, p: ImagePoint) -> Option<ImagePoint> {
    let mut frame = reference.clone();
    frame.pose.ptz.focal_px *= m.focal_ratio();
    let n = frame.undistort(p)?;
    let ray = m.rotation().apply_transpose([n.x, n.y, 1.0]);
    project_ray(
        reference,
        &Rotation::IDENTITY,
        reference.pose.ptz.focal_px,
        ray,
    )
}

/// One matched patch: where its centre is in the reference and in the frame
/// (raster pixels of the frame being registered), its NCC there, and the
/// shape of its 2 x 2 information in the frame (`[xx, xy, yy]`, normalised
/// to trace 2: [`ISOTROPIC`] for a patch textured in every direction; a
/// patch along an edge constrains only across it, the aperture problem).
/// Every residual is measured in that metric (`sqrt(rᵀ H r)`), so a patch
/// on a line does not pull the fit along the line.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Correspondence {
    pub reference_px: ImagePoint,
    pub frame_px: ImagePoint,
    pub ncc: f64,
    pub info: [f64; 3],
}

/// The information shape of an isotropic match.
pub const ISOTROPIC: [f64; 3] = [1.0, 0.0, 1.0];

/// The least eigenvalue of a match's information shape, as a share of the
/// largest (a floor: no direction is free, D-083).
pub const INFO_FLOOR: f64 = 0.02;

/// `info` normalised to trace 2 with its smaller eigenvalue floored at
/// [`INFO_FLOOR`] of the larger; [`ISOTROPIC`] for a malformed one.
pub fn info_shape(info: [f64; 3]) -> [f64; 3] {
    let [a, b, c] = info;
    let tr = a + c;
    let det = a * c - b * b;
    if !(tr.is_finite() && det.is_finite() && tr > 0.0 && det >= 0.0) {
        return ISOTROPIC;
    }
    let disc = (0.25 * tr * tr - det).max(0.0).sqrt();
    let (l1, l2) = (0.5 * tr + disc, (0.5 * tr - disc).max(0.0));
    let l2f = l2.max(INFO_FLOOR * l1);
    // Eigenvector of l1.
    let (vx, vy) = if b.abs() > 1e-300 {
        (l1 - c, b)
    } else if a >= c {
        (1.0, 0.0)
    } else {
        (0.0, 1.0)
    };
    let n = vx.hypot(vy);
    let (vx, vy) = (vx / n, vy / n);
    let k = 2.0 / (l1 + l2f);
    [
        k * (l1 * vx * vx + l2f * vy * vy),
        k * (l1 - l2f) * vx * vy,
        k * (l1 * vy * vy + l2f * vx * vx),
    ]
}

/// The whitening `U` (upper triangular, `UᵀU = H`) of an information shape.
fn whitening(info: [f64; 3]) -> [[f64; 2]; 2] {
    let [a, b, c] = info_shape(info);
    // H = L Lᵀ with L lower; U = Lᵀ.
    let l11 = a.sqrt();
    let l21 = b / l11;
    let l22 = (c - l21 * l21).max(0.0).sqrt();
    [[l11, l21], [0.0, l22]]
}

fn white(u: &[[f64; 2]; 2], r: (f64, f64)) -> (f64, f64) {
    (u[0][0] * r.0 + u[0][1] * r.1, u[1][1] * r.1)
}

fn white_rows(u: &[[f64; 2]; 2], j: [[f64; 4]; 2]) -> [[f64; 4]; 2] {
    let mut out = [[0.0; 4]; 2];
    for k in 0..4 {
        out[0][k] = u[0][0] * j[0][k] + u[0][1] * j[1][k];
        out[1][k] = u[1][1] * j[1][k];
    }
    out
}

/// The 8-parameter diagnostic (module docs), on the 4-parameter fit's
/// inliers and final weights, in undistorted pixels.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelCheck {
    /// Weighted residual sums of squares (raster px²).
    pub rss4: f64,
    pub rss8: f64,
    /// DOF-corrected RMS, 1080p-equivalent px: `sqrt(rss / (2n - k))`.
    pub rms4_px: f64,
    pub rms8_px: f64,
    /// `rms4 / rms8`: how much better the homography fits (>= about 1).
    pub ratio: f64,
    /// `((rss4 - rss8) / 4) / (rss8 / (2n - 8))`, reported beside the ratio.
    pub f_stat: f64,
}

/// A 4-parameter fit (module docs).
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    pub motion: ReferenceMotion,
    /// The covariance the gate uses (over [`ReferenceMotion::params`]); see
    /// [`COVARIANCE_IN_USE`].
    pub covariance: [[f64; 4]; 4],
    /// `s² (JᵀWJ)⁻¹`.
    pub covariance_plain: [[f64; 4]; 4],
    /// The cluster (sandwich) estimate over [`CLUSTER_BLOCK_PX`] image
    /// blocks; `None` with fewer than 3 blocks holding inliers.
    pub covariance_cluster: Option<[[f64; 4]; 4]>,
    /// The delete-one-block jackknife over the same blocks (the fit
    /// repeated without each block, weights and inliers held); `None` with
    /// fewer than 4 blocks.
    pub covariance_jackknife: Option<[[f64; 4]; 4]>,
    /// The correlated-error sandwich ([`CovarianceKind::PlainInflatedToCorrelated`]).
    pub covariance_correlated: Option<[[f64; 4]; 4]>,
    /// The reference term (D-083 review round 2): `Σ_motion + Σ_patch`, the
    /// reference's common-mode `motion_covariance` and its stored patches'
    /// remaining displacement `A⁻¹ Jᵀ W C W J A⁻¹` over this fit's inliers
    /// (`C` the 2 x 2 blocks `σ² exp(-d²/(2 L²)) I₂`, `σ` the reference's
    /// `patch_sigma_px` times the focal ratio, `d` the two matches' frame
    /// distance, `L` = [`CORRELATION_PX`]). `None` when the reference has no
    /// hold-mean record ([`fit_with_reference`]).
    pub covariance_reference: Option<[[f64; 4]; 4]>,
    /// Residual sigma `s` of the plain covariance, 1080p-equivalent px.
    pub sigma_px: f64,
    /// Per correspondence: an inlier of the fit.
    pub inlier: Vec<bool>,
    /// Per correspondence: its residual length, 1080p-equivalent px
    /// (infinite when it could not be predicted).
    pub residual_px: Vec<f64>,
    pub inliers: usize,
    pub quadrants: usize,
    /// Inlier RMS residual length, 1080p-equivalent px.
    pub rms_px: f64,
    pub iterations: u32,
    pub model_check: Option<ModelCheck>,
}

impl Fit {
    /// The covariance the registered e95 uses: [`Fit::covariance`] plus
    /// [`Fit::covariance_reference`]; `None` (an infinite e95) without the
    /// reference term.
    pub fn covariance_used(&self) -> Option<[[f64; 4]; 4]> {
        self.covariance_reference.map(|r| {
            std::array::from_fn(|i| std::array::from_fn(|j| self.covariance[i][j] + r[i][j]))
        })
    }
}

/// Which covariance [`Fit::covariance`] is (D-083: decided on T-REG's
/// coverage on `SYN-BSB-OPCAM`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CovarianceKind {
    /// `s² (JᵀWJ)⁻¹`.
    Plain,
    /// The plain covariance inflated by `max(1, λ)`, `λ` the largest
    /// eigenvalue of `C_plain⁻¹ C_cluster`, so it is at least as large as
    /// both in every direction (a correction for spatially correlated
    /// matching error, in the spirit of D-049's clusters).
    PlainInflatedToCluster,
    /// The plain covariance inflated the same way to the jackknife.
    PlainInflatedToJackknife,
    /// The plain covariance inflated the same way to the sandwich under a
    /// spatially correlated matching error (D-083): every pair of matches
    /// `i`, `j` correlated by `exp(-d²/(2 L²))` at their frame distance `d`,
    /// `L` = [`CORRELATION_PX`], with the plain `s²`.
    PlainInflatedToCorrelated,
}

/// The covariance the gate uses (D-083).
pub const COVARIANCE_IN_USE: CovarianceKind = CovarianceKind::PlainInflatedToCorrelated;

/// `max(1, λmax(a⁻¹ b))` for symmetric positive definite `a` and symmetric
/// positive semi-definite `b` (power iteration); `None` when `a` is singular.
pub fn inflation(a: &[[f64; 4]; 4], b: &[[f64; 4]; 4]) -> Option<f64> {
    let ai = invert(*a)?;
    let mut m = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            m[i][j] = (0..4).map(|k| ai[i][k] * b[k][j]).sum();
        }
    }
    let mut v = [1.0, 0.7, 0.4, 0.2];
    let mut lambda = 0.0;
    for _ in 0..200 {
        let w: [f64; 4] = std::array::from_fn(|i| (0..4).map(|k| m[i][k] * v[k]).sum());
        let n = w.iter().map(|x| x * x).sum::<f64>().sqrt();
        if !(n.is_finite() && n > 0.0) {
            return Some(1.0);
        }
        let next = n / v.iter().map(|x| x * x).sum::<f64>().sqrt();
        v = std::array::from_fn(|i| w[i] / n);
        if (next - lambda).abs() <= 1e-12 * next {
            lambda = next;
            break;
        }
        lambda = next;
    }
    Some(lambda.max(1.0))
}

fn predict_all(
    reference: &CameraModel,
    rays: &[Option<[f64; 3]>],
    p: [f64; 4],
) -> Vec<Option<ImagePoint>> {
    let m = ReferenceMotion::from_params(p);
    let rot = m.rotation();
    let f = reference.pose.ptz.focal_px * m.focal_ratio();
    rays.iter()
        .map(|r| r.and_then(|r| project_ray(reference, &rot, f, r)))
        .collect()
}

/// Numeric Jacobian of the predicted frame pixel per parameter (central
/// differences): `out[i][k]` is `d(u, v)_i / d p_k`.
fn jacobian(
    reference: &CameraModel,
    rays: &[Option<[f64; 3]>],
    p: [f64; 4],
) -> Vec<Option<[[f64; 4]; 2]>> {
    const H: f64 = 1e-7;
    let mut plus = Vec::with_capacity(4);
    let mut minus = Vec::with_capacity(4);
    for k in 0..4 {
        let (mut a, mut b) = (p, p);
        a[k] += H;
        b[k] -= H;
        plus.push(predict_all(reference, rays, a));
        minus.push(predict_all(reference, rays, b));
    }
    (0..rays.len())
        .map(|i| {
            let mut j = [[0.0; 4]; 2];
            for k in 0..4 {
                let (a, b) = (plus[k][i]?, minus[k][i]?);
                j[0][k] = (a.u - b.u) / (2.0 * H);
                j[1][k] = (a.v - b.v) / (2.0 * H);
            }
            Some(j)
        })
        .collect()
}

/// Solves `a x = b` for a small dense system by Gaussian elimination with
/// partial pivoting; `None` when singular.
pub fn solve_dense<const N: usize>(mut a: [[f64; N]; N], mut b: [f64; N]) -> Option<[f64; N]> {
    let scale = a
        .iter()
        .flat_map(|r| r.iter())
        .fold(0.0f64, |s, v| s.max(v.abs()));
    if !(scale.is_finite() && scale > 0.0) {
        return None;
    }
    for c in 0..N {
        let piv = (c..N).max_by(|&x, &y| a[x][c].abs().total_cmp(&a[y][c].abs()))?;
        if !above(a[piv][c].abs(), scale * 1e-14) {
            return None;
        }
        a.swap(c, piv);
        b.swap(c, piv);
        for r in c + 1..N {
            let f = a[r][c] / a[c][c];
            for k in c..N {
                a[r][k] -= f * a[c][k];
            }
            b[r] -= f * b[c];
        }
    }
    let mut x = [0.0; N];
    for c in (0..N).rev() {
        let s: f64 = (c + 1..N).map(|k| a[c][k] * x[k]).sum();
        x[c] = (b[c] - s) / a[c][c];
    }
    x.iter().all(|v| v.is_finite()).then_some(x)
}

/// The inverse of a small dense matrix; `None` when singular.
pub fn invert<const N: usize>(a: [[f64; N]; N]) -> Option<[[f64; N]; N]> {
    let mut out = [[0.0; N]; N];
    for c in 0..N {
        let mut e = [0.0; N];
        e[c] = 1.0;
        let x = solve_dense(a, e)?;
        for r in 0..N {
            out[r][c] = x[r];
        }
    }
    Some(out)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => f64::NAN,
        n if n % 2 == 1 => v[n / 2],
        n => 0.5 * (v[n / 2 - 1] + v[n / 2]),
    }
}

/// The image quadrant of a raster position (0..4).
pub fn quadrant(raster: ImageSize, p: ImagePoint) -> usize {
    usize::from(p.u >= f64::from(raster.width) / 2.0)
        + 2 * usize::from(p.v >= f64::from(raster.height) / 2.0)
}

/// The 4-parameter robust fit (module docs) of the correspondences at or
/// above [`MIN_INLIER_NCC`], from `seed`. `raster` is the frame's raster
/// (quadrants), `px_scale` its 1080p-equivalent pixels per raster pixel.
/// `None` when fewer than 3 correspondences can be used or the normal
/// equations are singular. Without a reference's hold-mean record: its
/// [`Fit::covariance_reference`] is `None` ([`fit_with_reference`]).
pub fn fit(
    reference: &CameraModel,
    matches: &[Correspondence],
    seed: ReferenceMotion,
    raster: ImageSize,
    px_scale: f64,
) -> Option<Fit> {
    fit_with_reference(reference, matches, seed, raster, px_scale, None)
}

/// [`fit`] against a reference whose stored patches carry the hold-mean
/// record `patch_mean` (the venue's `[reference.patch_mean]`): the fit is
/// the same; [`Fit::covariance_reference`] is computed from the record.
pub fn fit_with_reference(
    reference: &CameraModel,
    matches: &[Correspondence],
    seed: ReferenceMotion,
    raster: ImageSize,
    px_scale: f64,
    patch_mean: Option<&PatchMean>,
) -> Option<Fit> {
    let n = matches.len();
    let rays: Vec<Option<[f64; 3]>> = matches
        .iter()
        .map(|c| {
            if c.ncc >= MIN_INLIER_NCC {
                ray_of(reference, c.reference_px)
            } else {
                None
            }
        })
        .collect();
    if rays.iter().filter(|r| r.is_some()).count() < 3 {
        return None;
    }
    let to_raster = 1.0 / px_scale;
    let wm: Vec<[[f64; 2]; 2]> = matches.iter().map(|c| whitening(c.info)).collect();
    let residuals = |pred: &[Option<ImagePoint>]| -> Vec<Option<(f64, f64)>> {
        pred.iter()
            .zip(matches)
            .zip(&wm)
            .map(|((q, c), u)| q.map(|q| white(u, (q.u - c.frame_px.u, q.v - c.frame_px.v))))
            .collect()
    };
    let jac_white = |p: [f64; 4]| -> Vec<Option<[[f64; 4]; 2]>> {
        jacobian(reference, &rays, p)
            .into_iter()
            .zip(&wm)
            .map(|(j, u)| j.map(|j| white_rows(u, j)))
            .collect()
    };
    let mut p = seed.params();
    let mut active: Vec<bool> = rays.iter().map(Option::is_some).collect();
    let mut w = vec![0.0; n];
    let mut iterations = 0;
    for it in 0..MAX_ITERATIONS {
        iterations = it + 1;
        let res = residuals(&predict_all(reference, &rays, p));
        // Robust scale from the median residual length of the active set
        // (2D Gaussian: median length = 1.1774 sigma), floored.
        let lens: Vec<f64> = res
            .iter()
            .zip(&active)
            .filter(|(_, a)| **a)
            .filter_map(|(r, _)| r.map(|r| r.0.hypot(r.1)))
            .collect();
        let scale = (median(lens) / 1.1774).max(SCALE_FLOOR_PX * to_raster);
        if !scale.is_finite() {
            return None;
        }
        // Outlier rule after the first pass (the seed may be far off).
        let cut = (OUTLIER_SCALES * scale).max(MAX_RESIDUAL_PX * to_raster);
        for i in 0..n {
            active[i] =
                rays[i].is_some() && res[i].is_some_and(|r| it == 0 || r.0.hypot(r.1) <= cut);
            w[i] = match (active[i], res[i]) {
                (true, Some(r)) => {
                    let l = r.0.hypot(r.1);
                    if l <= HUBER_K * scale {
                        1.0
                    } else {
                        HUBER_K * scale / l
                    }
                }
                _ => 0.0,
            };
        }
        if active.iter().filter(|a| **a).count() < 3 {
            return None;
        }
        let jac = jac_white(p);
        let mut a = [[0.0; 4]; 4];
        let mut b = [0.0; 4];
        for i in 0..n {
            let (Some(j), Some(r)) = (jac[i], res[i]) else {
                continue;
            };
            if w[i] == 0.0 {
                continue;
            }
            let e = [r.0, r.1];
            for row in 0..2 {
                for k in 0..4 {
                    b[k] -= w[i] * j[row][k] * e[row];
                    for l in 0..4 {
                        a[k][l] += w[i] * j[row][k] * j[row][l];
                    }
                }
            }
        }
        let d = solve_dense(a, b)?;
        for k in 0..4 {
            p[k] += d[k];
        }
        let step = d[0].abs().max(d[1].abs()).max(d[2].abs()).max(d[3].abs());
        if step < 1e-11 && it > 0 {
            break;
        }
    }
    // Final residuals, inliers and weights at the solution.
    let res = residuals(&predict_all(reference, &rays, p));
    let lens: Vec<f64> = res
        .iter()
        .zip(&active)
        .filter(|(_, a)| **a)
        .filter_map(|(r, _)| r.map(|r| r.0.hypot(r.1)))
        .collect();
    let scale = (median(lens) / 1.1774).max(SCALE_FLOOR_PX * to_raster);
    let cut = (OUTLIER_SCALES * scale).max(MAX_RESIDUAL_PX * to_raster);
    let mut inlier = vec![false; n];
    let mut residual_px = vec![f64::INFINITY; n];
    for i in 0..n {
        if let Some(r) = res[i] {
            let l = r.0.hypot(r.1);
            residual_px[i] = l * px_scale;
            inlier[i] = rays[i].is_some() && l <= cut;
            w[i] = if !inlier[i] {
                0.0
            } else if l <= HUBER_K * scale {
                1.0
            } else {
                HUBER_K * scale / l
            };
        }
    }
    let inliers = inlier.iter().filter(|x| **x).count();
    let mut quads = [false; 4];
    let mut ss = 0.0;
    for i in 0..n {
        if inlier[i] {
            quads[quadrant(raster, matches[i].frame_px)] = true;
            ss += (residual_px[i] / px_scale).powi(2);
        }
    }
    let quadrants = quads.iter().filter(|q| **q).count();
    let rms_px = if inliers > 0 {
        (ss / inliers as f64).sqrt() * px_scale
    } else {
        f64::INFINITY
    };
    // Covariance at the solution.
    let jac = jac_white(p);
    let mut info = [[0.0; 4]; 4];
    let mut wss = 0.0;
    for i in 0..n {
        let (Some(j), Some(r)) = (jac[i], res[i]) else {
            continue;
        };
        if w[i] == 0.0 {
            continue;
        }
        wss += w[i] * (r.0 * r.0 + r.1 * r.1);
        for jr in &j {
            for k in 0..4 {
                for l in 0..4 {
                    info[k][l] += w[i] * jr[k] * jr[l];
                }
            }
        }
    }
    let dof = (2 * inliers).saturating_sub(4).max(1) as f64;
    let s2 = (wss / dof).max((SIGMA_FLOOR_PX * to_raster).powi(2));
    let inv = invert(info)?;
    let covariance_plain = scaled(&inv, s2);
    let covariance_cluster = cluster_covariance(&inv, &jac, &res, &w, matches, px_scale, inliers);
    let covariance_jackknife = jackknife(&jac, &res, &w, matches, px_scale, &inv);
    let covariance_correlated = correlated(&inv, &jac, &w, matches, px_scale, s2);
    let inflate = |c: Option<[[f64; 4]; 4]>| {
        c.map_or(covariance_plain, |c| {
            scaled(
                &covariance_plain,
                inflation(&covariance_plain, &c).unwrap_or(1.0),
            )
        })
    };
    let covariance = match COVARIANCE_IN_USE {
        CovarianceKind::PlainInflatedToCluster => inflate(covariance_cluster),
        CovarianceKind::PlainInflatedToJackknife => inflate(covariance_jackknife),
        CovarianceKind::PlainInflatedToCorrelated => inflate(covariance_correlated),
        CovarianceKind::Plain => covariance_plain,
    };
    let motion = ReferenceMotion::from_params(p);
    let covariance_reference = patch_mean.map(|pm| {
        let sigma = pm.patch_sigma_px * motion.focal_ratio();
        let sp = reference_patches(&inv, &jac, &w, &wm, matches, px_scale, sigma);
        std::array::from_fn(|i| std::array::from_fn(|j| sp[i][j] + pm.motion_covariance[i][j]))
    });
    let model_check = model_check(
        reference, &rays, matches, &wm, &inlier, &w, &motion, px_scale,
    );
    Some(Fit {
        motion,
        covariance,
        covariance_plain,
        covariance_cluster,
        covariance_jackknife,
        covariance_correlated,
        covariance_reference,
        sigma_px: s2.sqrt() * px_scale,
        inlier,
        residual_px,
        inliers,
        quadrants,
        rms_px,
        iterations,
        model_check,
    })
}

/// `x > y`, false for NaN (a NaN is never large enough).
fn above(x: f64, y: f64) -> bool {
    x > y
}

fn scaled(m: &[[f64; 4]; 4], k: f64) -> [[f64; 4]; 4] {
    std::array::from_fn(|i| std::array::from_fn(|j| m[i][j] * k))
}

#[cfg(test)]
fn trace(m: &[[f64; 4]; 4]) -> f64 {
    // Over the rotation parameters (radians) and ln focal alike: every
    // entry is dimensionless.
    m[0][0] + m[1][1] + m[2][2] + m[3][3]
}

/// The sandwich `A⁻¹ (Σ_b g_b g_bᵀ) A⁻¹ G/(G-1) (n-1)/(n-4)` over image
/// blocks `b` (CR1 small-sample factor), `g_b = Σ_{i in b} J_iᵀ w_i r_i`.
fn cluster_covariance(
    inv: &[[f64; 4]; 4],
    jac: &[Option<[[f64; 4]; 2]>],
    res: &[Option<(f64, f64)>],
    w: &[f64],
    matches: &[Correspondence],
    px_scale: f64,
    inliers: usize,
) -> Option<[[f64; 4]; 4]> {
    let mut blocks: std::collections::BTreeMap<(i64, i64), [f64; 4]> = Default::default();
    for i in 0..matches.len() {
        let (Some(j), Some(r)) = (jac[i], res[i]) else {
            continue;
        };
        if w[i] == 0.0 {
            continue;
        }
        let key = (
            (matches[i].frame_px.u * px_scale / CLUSTER_BLOCK_PX).floor() as i64,
            (matches[i].frame_px.v * px_scale / CLUSTER_BLOCK_PX).floor() as i64,
        );
        let g = blocks.entry(key).or_insert([0.0; 4]);
        for (k, gk) in g.iter_mut().enumerate() {
            *gk += w[i] * (j[0][k] * r.0 + j[1][k] * r.1);
        }
    }
    let nb = blocks.len();
    if nb < 3 || inliers < 5 {
        return None;
    }
    let mut meat = [[0.0; 4]; 4];
    for g in blocks.values() {
        for k in 0..4 {
            for l in 0..4 {
                meat[k][l] += g[k] * g[l];
            }
        }
    }
    let n = (2 * inliers) as f64;
    let factor = nb as f64 / (nb as f64 - 1.0) * (n - 1.0) / (n - 4.0);
    let mut out = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            let mut s = 0.0;
            for k in 0..4 {
                for l in 0..4 {
                    s += inv[i][k] * meat[k][l] * inv[l][j];
                }
            }
            out[i][j] = s * factor;
        }
    }
    Some(out)
}

/// The delete-one-block jackknife of the fit at its solution (linearised:
/// one Gauss-Newton step from the solution without the block, weights and
/// inliers held), `(G-1)/G Σ (θ_b - θ̄)(θ_b - θ̄)ᵀ` over the
/// [`CLUSTER_BLOCK_PX`] blocks holding inliers.
fn jackknife(
    jac: &[Option<[[f64; 4]; 2]>],
    res: &[Option<(f64, f64)>],
    w: &[f64],
    matches: &[Correspondence],
    px_scale: f64,
    full_inv: &[[f64; 4]; 4],
) -> Option<[[f64; 4]; 4]> {
    let _ = full_inv;
    let key = |i: usize| {
        (
            (matches[i].frame_px.u * px_scale / CLUSTER_BLOCK_PX).floor() as i64,
            (matches[i].frame_px.v * px_scale / CLUSTER_BLOCK_PX).floor() as i64,
        )
    };
    let mut blocks: Vec<(i64, i64)> = (0..matches.len())
        .filter(|&i| w[i] > 0.0 && jac[i].is_some() && res[i].is_some())
        .map(key)
        .collect();
    blocks.sort_unstable();
    blocks.dedup();
    let g = blocks.len();
    if g < 4 {
        return None;
    }
    let mut thetas = Vec::with_capacity(g);
    for b in &blocks {
        let mut a = [[0.0; 4]; 4];
        let mut rhs = [0.0; 4];
        for i in 0..matches.len() {
            let (Some(j), Some(r)) = (jac[i], res[i]) else {
                continue;
            };
            if w[i] == 0.0 || key(i) == *b {
                continue;
            }
            let e = [r.0, r.1];
            for row in 0..2 {
                for k in 0..4 {
                    rhs[k] -= w[i] * j[row][k] * e[row];
                    for l in 0..4 {
                        a[k][l] += w[i] * j[row][k] * j[row][l];
                    }
                }
            }
        }
        thetas.push(solve_dense(a, rhs)?);
    }
    let mean: [f64; 4] =
        std::array::from_fn(|k| thetas.iter().map(|t| t[k]).sum::<f64>() / g as f64);
    let f = (g as f64 - 1.0) / g as f64;
    let mut out = [[0.0; 4]; 4];
    for t in &thetas {
        for k in 0..4 {
            for l in 0..4 {
                out[k][l] += f * (t[k] - mean[k]) * (t[l] - mean[l]);
            }
        }
    }
    Some(out)
}

/// `s² A⁻¹ B A⁻¹` with `B = Σ_ij w_i w_j ρ_ij (J_iᵀ J_j)` row by row (the
/// whitened residual axes), `ρ_ij = exp(-d_ij² / (2 L²))` over the frame
/// distance of the two matches, `L` = [`CORRELATION_PX`].
fn correlated(
    inv: &[[f64; 4]; 4],
    jac: &[Option<[[f64; 4]; 2]>],
    w: &[f64],
    matches: &[Correspondence],
    px_scale: f64,
    s2: f64,
) -> Option<[[f64; 4]; 4]> {
    let l = CORRELATION_PX / px_scale;
    let used: Vec<usize> = (0..matches.len())
        .filter(|&i| w[i] > 0.0 && jac[i].is_some())
        .collect();
    if used.len() < 5 {
        return None;
    }
    let mut b = [[0.0; 4]; 4];
    for &i in &used {
        let ji = jac[i]?;
        for &j in &used {
            let jj = jac[j]?;
            let d = matches[i].frame_px.distance(matches[j].frame_px);
            let rho = (-(d * d) / (2.0 * l * l)).exp();
            if rho < 1e-6 {
                continue;
            }
            let k = w[i] * w[j] * rho;
            for row in 0..2 {
                for p in 0..4 {
                    for q in 0..4 {
                        b[p][q] += k * ji[row][p] * jj[row][q];
                    }
                }
            }
        }
    }
    let mut out = [[0.0; 4]; 4];
    for i in 0..4 {
        for j in 0..4 {
            let mut v = 0.0;
            for k in 0..4 {
                for m in 0..4 {
                    v += inv[i][k] * b[k][m] * inv[m][j];
                }
            }
            out[i][j] = s2 * v;
        }
    }
    Some(out)
}

/// `Σ_patch = A⁻¹ (Σ_ij w_i w_j ρ_ij G_i G_jᵀ) A⁻¹ σ²` (the reference
/// term's patch part, [`Fit::covariance_reference`]): `G_i = J_iᵀ U_i` maps a
/// raw displacement of match `i`'s frame position through its whitening
/// `U_i` and whitened Jacobian rows `J_i` into the parameters; `ρ_ij =
/// exp(-d_ij²/(2 L²))` over the frame distance, `L` = [`CORRELATION_PX`];
/// `sigma_px` in 1080p-equivalent px.
fn reference_patches(
    inv: &[[f64; 4]; 4],
    jac: &[Option<[[f64; 4]; 2]>],
    w: &[f64],
    wm: &[[[f64; 2]; 2]],
    matches: &[Correspondence],
    px_scale: f64,
    sigma_px: f64,
) -> [[f64; 4]; 4] {
    let l = CORRELATION_PX / px_scale;
    let s2 = (sigma_px / px_scale).powi(2);
    let g: Vec<Option<[[f64; 2]; 4]>> = (0..matches.len())
        .map(|i| {
            let j = jac[i]?;
            (w[i] > 0.0).then(|| {
                let u = &wm[i];
                std::array::from_fn(|k| {
                    std::array::from_fn(|c| (0..2).map(|r| j[r][k] * u[r][c]).sum())
                })
            })
        })
        .collect();
    let mut b = [[0.0; 4]; 4];
    for (i, gi) in g.iter().enumerate() {
        let Some(gi) = gi else { continue };
        for (j, gj) in g.iter().enumerate() {
            let Some(gj) = gj else { continue };
            let d = matches[i].frame_px.distance(matches[j].frame_px);
            let rho = (-(d * d) / (2.0 * l * l)).exp();
            if rho < 1e-6 {
                continue;
            }
            let k = w[i] * w[j] * rho;
            for p in 0..4 {
                for q in 0..4 {
                    b[p][q] += k * (gi[p][0] * gj[q][0] + gi[p][1] * gj[q][1]);
                }
            }
        }
    }
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            let mut v = 0.0;
            for k in 0..4 {
                for m in 0..4 {
                    v += inv[i][k] * b[k][m] * inv[m][j];
                }
            }
            s2 * v
        })
    })
}

/// Undistorted pixels of a frame pixel for a frame camera of focal `focal`
/// with the reference's distortion and principal point.
fn undistorted_px(reference: &CameraModel, focal: f64, p: ImagePoint) -> Option<(f64, f64)> {
    let mut c = reference.clone();
    c.pose.ptz.focal_px = focal;
    let n = c.undistort(p)?;
    Some((
        reference.principal_point.u + focal * n.x,
        reference.principal_point.v + focal * n.y,
    ))
}

fn apply_h(h: &[f64; 8], x: (f64, f64)) -> Option<(f64, f64)> {
    let d = h[6] * x.0 + h[7] * x.1 + 1.0;
    if !above(d.abs(), 1e-12) {
        return None;
    }
    Some((
        (h[0] * x.0 + h[1] * x.1 + h[2]) / d,
        (h[3] * x.0 + h[4] * x.1 + h[5]) / d,
    ))
}

/// The 8-parameter check (module docs). Coordinates are centred on the
/// principal point and scaled by the reference focal so the homography's
/// normal equations are well conditioned; residuals stay in raster pixels.
#[allow(clippy::too_many_arguments)]
fn model_check(
    reference: &CameraModel,
    rays: &[Option<[f64; 3]>],
    matches: &[Correspondence],
    wm: &[[[f64; 2]; 2]],
    inlier: &[bool],
    w: &[f64],
    motion: &ReferenceMotion,
    px_scale: f64,
) -> Option<ModelCheck> {
    let f_ref = reference.pose.ptz.focal_px;
    let f = f_ref * motion.focal_ratio();
    let pp = reference.principal_point;
    let rot = motion.rotation();
    let mut src = Vec::new();
    let mut dst = Vec::new();
    let mut ww = Vec::new();
    let mut us = Vec::new();
    let mut rss4 = 0.0;
    for i in 0..matches.len() {
        if !inlier[i] || w[i] == 0.0 {
            continue;
        }
        let ray = rays[i]?;
        let x = rot.apply(ray);
        if !above(x[2], 0.0) {
            continue;
        }
        let Some(m) = undistorted_px(reference, f, matches[i].frame_px) else {
            continue;
        };
        let pred = (pp.u + f * x[0] / x[2], pp.v + f * x[1] / x[2]);
        let e = white(&wm[i], (pred.0 - m.0, pred.1 - m.1));
        rss4 += w[i] * (e.0 * e.0 + e.1 * e.1);
        us.push(wm[i]);
        // Normalised: reference ray (x/z = ray), frame (m - pp) / f_ref.
        src.push((ray[0], ray[1]));
        dst.push(((m.0 - pp.u) / f_ref, (m.1 - pp.v) / f_ref));
        ww.push(w[i]);
    }
    let n = src.len();
    if n < 5 {
        return None;
    }
    // Start from the 4-parameter model: dst = (f/f_ref) pi(R (src, 1)).
    let k = f / f_ref;
    let r = &rot.m;
    let d = r[2][2];
    if !above(d.abs(), 1e-12) {
        return None;
    }
    let mut h = [
        k * r[0][0] / d,
        k * r[0][1] / d,
        k * r[0][2] / d,
        k * r[1][0] / d,
        k * r[1][1] / d,
        k * r[1][2] / d,
        r[2][0] / d,
        r[2][1] / d,
    ];
    let rss = |h: &[f64; 8]| -> Option<f64> {
        let mut s = 0.0;
        for i in 0..n {
            let p = apply_h(h, src[i])?;
            let e = white(&us[i], (p.0 - dst[i].0, p.1 - dst[i].1));
            s += ww[i] * (e.0 * e.0 + e.1 * e.1);
        }
        Some(s * f_ref * f_ref)
    };
    let mut best = rss(&h)?;
    for _ in 0..20 {
        let mut a = [[0.0; 8]; 8];
        let mut b = [0.0; 8];
        for i in 0..n {
            let (x, y) = src[i];
            let den = h[6] * x + h[7] * y + 1.0;
            let px = (h[0] * x + h[1] * y + h[2]) / den;
            let py = (h[3] * x + h[4] * y + h[5]) / den;
            let jx = [
                x / den,
                y / den,
                1.0 / den,
                0.0,
                0.0,
                0.0,
                -px * x / den,
                -px * y / den,
            ];
            let jy = [
                0.0,
                0.0,
                0.0,
                x / den,
                y / den,
                1.0 / den,
                -py * x / den,
                -py * y / den,
            ];
            let (ex, ey) = (px - dst[i].0, py - dst[i].1);
            for k in 0..8 {
                b[k] -= ww[i] * (jx[k] * ex + jy[k] * ey);
                for l in 0..8 {
                    a[k][l] += ww[i] * (jx[k] * jx[l] + jy[k] * jy[l]);
                }
            }
        }
        let Some(step) = solve_dense(a, b) else {
            break;
        };
        let mut next = h;
        for k in 0..8 {
            next[k] += step[k];
        }
        match rss(&next) {
            Some(v) if v <= best => {
                let done = best - v <= 1e-12 * best.max(1e-300);
                h = next;
                best = v;
                if done {
                    break;
                }
            }
            _ => break,
        }
    }
    let rss8 = best.min(rss4);
    let rms4 = (rss4 / (2 * n - 4) as f64).sqrt() * px_scale;
    let rms8 = (rss8 / (2 * n - 8).max(1) as f64).sqrt() * px_scale;
    let ratio = if rms8 > 0.0 { rms4 / rms8 } else { 1.0 };
    let f_stat = if rss8 > 0.0 {
        ((rss4 - rss8) / 4.0) / (rss8 / (2 * n - 8).max(1) as f64)
    } else {
        0.0
    };
    Some(ModelCheck {
        rss4,
        rss8,
        rms4_px: rms4,
        rms8_px: rms8,
        ratio,
        f_stat,
    })
}

/// Why a frame publishes no registered pose (SPEC §21.4; the gate cuts
/// `CutReason::NotRegistered`, or `CameraMoved` for [`RegistrationRefusal::MountShift`]).
/// Each refused frame counts under one reason; [`judge`] and
/// [`judge_with_contrast`] check them in the order listed (the
/// registration's own order: reference, matching, fit, model).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RegistrationRefusal {
    /// The chosen reference's `lens_certified = false` (D-077, D-082 (j)):
    /// it never publishes a pose; the reference is named by its index in the
    /// venue's `[[reference]]` list.
    LensUncertified { reference: u16 },
    /// The predicted view is in no reference's validated focal range, or no
    /// reference is usable (off every known framing).
    NoReference,
    /// After a loss, the search over the references has not found a fit
    /// yet.
    SearchLost,
    /// Fewer than [`MIN_INLIERS`] patches usable on this frame (occluded by
    /// the matte, or off the raster).
    PatchCount,
    /// Fewer than [`MIN_INLIERS`] usable patches with a peak bracketed
    /// inside the search window (the motion is beyond the search range).
    SearchRange,
    /// Fewer than [`MIN_INLIERS`] matches at or above [`MIN_INLIER_NCC`].
    NccFloor,
    /// Fewer than [`MIN_INLIERS`] inliers of the robust fit, or fewer than
    /// [`MIN_INLIER_SHARE`] of the usable patches.
    TooFewInliers,
    /// Inliers in fewer than [`MIN_QUADRANTS`] image quadrants.
    TooFewQuadrants,
    /// The inlier patches lost their contrast together: the median of each
    /// inlier's LK gain over its gain on the track's recent frames below
    /// [`MIN_CONTRAST_RATIO`], or no recent frame of the track to compare
    /// against (fail-closed: the first frame of a track, after a re-acquire
    /// or a change of reference, cannot pass). A transition frame (an
    /// extender step, an iris flash, a dissolve) holds the framing the
    /// tracker knows only as a partial-contrast component, and every rule
    /// above measures that component's self-consistency (D-083 review round
    /// 3; a new refusal, narrower than SPEC §21.4, for Rayleigh's decision).
    ContrastDrop,
    /// Inlier RMS residual above [`MAX_RESIDUAL_PX`].
    Residual,
    /// The focal ratio outside the reference's validated range.
    FocalRange,
    /// The 8-parameter fit beats the 4-parameter fit by more than
    /// [`MODEL_CHECK_MARGIN`].
    ModelCheck,
    /// The model check failed on consecutive frames with otherwise good
    /// matches: the camera moved on its mount (D-083; the render decides,
    /// the gate cuts `CameraMoved`).
    MountShift,
}

impl RegistrationRefusal {
    /// Every reason, in [`judge`]'s order (reports).
    pub const WORDS: [&'static str; 13] = [
        "lens_uncertified",
        "no_reference",
        "search_lost",
        "patch_count",
        "search_range",
        "ncc_floor",
        "too_few_inliers",
        "too_few_quadrants",
        "contrast_drop",
        "residual",
        "focal_range",
        "model_check",
        "mount_shift",
    ];

    /// The reason's word (status text, reports).
    pub fn word(&self) -> &'static str {
        match self {
            RegistrationRefusal::LensUncertified { .. } => "lens_uncertified",
            RegistrationRefusal::NoReference => "no_reference",
            RegistrationRefusal::SearchLost => "search_lost",
            RegistrationRefusal::PatchCount => "patch_count",
            RegistrationRefusal::SearchRange => "search_range",
            RegistrationRefusal::NccFloor => "ncc_floor",
            RegistrationRefusal::TooFewInliers => "too_few_inliers",
            RegistrationRefusal::TooFewQuadrants => "too_few_quadrants",
            RegistrationRefusal::ContrastDrop => "contrast_drop",
            RegistrationRefusal::Residual => "residual",
            RegistrationRefusal::FocalRange => "focal_range",
            RegistrationRefusal::ModelCheck => "model_check",
            RegistrationRefusal::MountShift => "mount_shift",
        }
    }
}

/// How many of a reference's patches got how far on one frame (the
/// matcher's counts, in its order).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MatchCounts {
    pub patches: usize,
    /// Keyed paintable everywhere and inside the raster.
    pub usable: usize,
    /// Usable with the NCC peak bracketed inside the search window.
    pub bracketed: usize,
    /// Bracketed at or above [`MIN_INLIER_NCC`].
    pub above_floor: usize,
}

/// The refusal rules of SPEC §21.4 on one frame (module docs), in
/// [`RegistrationRefusal`]'s order; `None`: the frame publishes its pose. `fit` is
/// `None` when the fit could not be made.
pub fn judge(
    counts: &MatchCounts,
    fit: Option<&Fit>,
    focal_ratio_range: [f64; 2],
) -> Option<RegistrationRefusal> {
    judge_with(counts, fit, focal_ratio_range, MAX_RESIDUAL_PX)
}

/// [`judge`] with another residual bound (1080p-equivalent px): for an
/// evaluation's labelled diagnostic only (D-083); the render's live path
/// uses [`judge`]'s SPEC value.
pub fn judge_with(
    counts: &MatchCounts,
    fit: Option<&Fit>,
    focal_ratio_range: [f64; 2],
    max_residual_px: f64,
) -> Option<RegistrationRefusal> {
    if counts.usable < MIN_INLIERS {
        return Some(RegistrationRefusal::PatchCount);
    }
    if counts.bracketed < MIN_INLIERS {
        return Some(RegistrationRefusal::SearchRange);
    }
    if counts.above_floor < MIN_INLIERS {
        return Some(RegistrationRefusal::NccFloor);
    }
    let Some(fit) = fit else {
        return Some(RegistrationRefusal::TooFewInliers);
    };
    if fit.inliers < MIN_INLIERS || (fit.inliers as f64) < MIN_INLIER_SHARE * counts.usable as f64 {
        return Some(RegistrationRefusal::TooFewInliers);
    }
    if fit.quadrants < MIN_QUADRANTS {
        return Some(RegistrationRefusal::TooFewQuadrants);
    }
    // NaN is never good enough.
    if !fit.rms_px.is_finite() || above(fit.rms_px, max_residual_px) {
        return Some(RegistrationRefusal::Residual);
    }
    let ratio = fit.motion.focal_ratio();
    if !(ratio >= focal_ratio_range[0] && ratio <= focal_ratio_range[1]) {
        return Some(RegistrationRefusal::FocalRange);
    }
    if !fit
        .model_check
        .is_some_and(|m| m.ratio <= MODEL_CHECK_MARGIN)
    {
        return Some(RegistrationRefusal::ModelCheck);
    }
    None
}

/// The contrast the frame's matched patches kept (D-083 review round 3):
/// for each inlier, its LK gain (the least-squares `a` of `frame ≈ a ×
/// patch + b` at the refined position) over the median of the same patch's
/// gain on the track's recent frames (`history`, one slice per frame indexed
/// by patch, `None` where the patch was not matched), and the median of
/// those ratios. `current` is `(patch index, gain)` per inlier. ZNCC and
/// the fit are blind to a uniform loss of contrast; a light change scales
/// the gain too, but slowly against [`CONTRAST_HISTORY`] frames, whereas a
/// transition frame drops every inlier's gain to the known framing's weight
/// at once. `None` (cannot pass) when fewer than half of the inliers have a
/// recent gain, or with no inlier.
pub fn contrast_ratio(current: &[(usize, f64)], history: &[Vec<Option<f64>>]) -> Option<f64> {
    let mut ratios = Vec::with_capacity(current.len());
    for &(patch, gain) in current {
        let past: Vec<f64> = history
            .iter()
            .filter_map(|h| h.get(patch).copied().flatten())
            .collect();
        let m = median(past);
        if m.is_finite() && m > 0.0 && gain.is_finite() {
            ratios.push(gain / m);
        }
    }
    (!current.is_empty() && 2 * ratios.len() >= current.len()).then(|| median(ratios))
}

/// [`judge_with`] and then the contrast rule at its place in
/// [`RegistrationRefusal`]'s order (after the quadrants, before the
/// residual): a frame that [`judge_with`] would publish, or refuse only for
/// its residual, focal range or model check, is refused as
/// [`RegistrationRefusal::ContrastDrop`] unless `contrast` ([`contrast_ratio`])
/// is at least [`MIN_CONTRAST_RATIO`] (`None` or NaN never passes). So a
/// transition frame never counts as a frame whose matching found the camera
/// (D-083 review round 3).
pub fn judge_with_contrast(
    counts: &MatchCounts,
    fit: Option<&Fit>,
    focal_ratio_range: [f64; 2],
    max_residual_px: f64,
    contrast: Option<f64>,
) -> Option<RegistrationRefusal> {
    contrast_rule(
        judge_with(counts, fit, focal_ratio_range, max_residual_px),
        contrast,
    )
}

/// The contrast rule on a refusal of the SPEC rules (see
/// [`judge_with_contrast`]); also applied to the consensus at a forced
/// motion.
pub fn contrast_rule(
    refusal: Option<RegistrationRefusal>,
    contrast: Option<f64>,
) -> Option<RegistrationRefusal> {
    match refusal {
        None
        | Some(
            RegistrationRefusal::Residual
            | RegistrationRefusal::FocalRange
            | RegistrationRefusal::ModelCheck,
        ) if !contrast.is_some_and(|c| c >= MIN_CONTRAST_RATIO) => {
            Some(RegistrationRefusal::ContrastDrop)
        }
        other => other,
    }
}

/// Reference choice by geometry (SPEC §21.4, D-083; never a shot
/// classifier): every reference of a camera shares one calibrated mount, so
/// a frame camera measured against one gives its motion against any other.
/// Of the references whose validated focal-ratio range contains the frame's
/// focal ratio against them, the one whose optical axis is nearest the
/// frame's (smallest angle), then the smallest `|ln focal ratio|`, then the
/// lowest index. Returns its index and the frame's motion against it;
/// `None` when no range contains the frame.
pub fn choose_reference(
    references: &[(&CameraModel, [f64; 2])],
    frame: &CameraModel,
) -> Option<(usize, ReferenceMotion)> {
    let axis = frame.optical_axis();
    let mut best: Option<(usize, ReferenceMotion, f64)> = None;
    for (i, (cam, range)) in references.iter().enumerate() {
        let Some(m) = ReferenceMotion::between(cam, frame) else {
            continue;
        };
        let ratio = m.focal_ratio();
        if !(ratio >= range[0] && ratio <= range[1]) {
            continue;
        }
        let angle = cam.optical_axis().dot(axis).clamp(-1.0, 1.0).acos();
        let better = match &best {
            None => true,
            Some((_, bm, ba)) => {
                angle < *ba - 1e-12
                    || ((angle - ba).abs() <= 1e-12
                        && m.ln_focal_ratio.abs() < bm.ln_focal_ratio.abs())
            }
        };
        if better {
            best = Some((i, m, angle));
        }
    }
    best.map(|(i, m, _)| (i, m))
}

/// The patch consensus at a given motion, without a refit (D-083, the
/// verifier change of SPEC §21.4): each correspondence's residual against
/// `motion`'s prediction, the inliers by [`fit`]'s outlier rule (robust
/// scale of these residuals, floored), their quadrants and RMS.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Consensus {
    pub inliers: usize,
    pub quadrants: usize,
    /// Inlier RMS residual length, 1080p-equivalent px.
    pub rms_px: f64,
}

/// [`Consensus`] of `matches` at `motion`.
pub fn consensus(
    reference: &CameraModel,
    matches: &[Correspondence],
    motion: &ReferenceMotion,
    raster: ImageSize,
    px_scale: f64,
) -> Consensus {
    let to_raster = 1.0 / px_scale;
    let lens: Vec<Option<f64>> = matches
        .iter()
        .map(|c| {
            if c.ncc < MIN_INLIER_NCC {
                return None;
            }
            let p = warp(reference, motion, c.reference_px)?;
            let e = white(&whitening(c.info), (p.u - c.frame_px.u, p.v - c.frame_px.v));
            Some(e.0.hypot(e.1))
        })
        .collect();
    let scale =
        (median(lens.iter().flatten().copied().collect()) / 1.1774).max(SCALE_FLOOR_PX * to_raster);
    let cut = (OUTLIER_SCALES * scale).max(MAX_RESIDUAL_PX * to_raster);
    let (mut n, mut ss, mut quads) = (0, 0.0, [false; 4]);
    for (c, l) in matches.iter().zip(&lens) {
        if let Some(l) = l
            && *l <= cut
        {
            n += 1;
            ss += l * l;
            quads[quadrant(raster, c.frame_px)] = true;
        }
    }
    Consensus {
        inliers: n,
        quadrants: quads.iter().filter(|q| **q).count(),
        rms_px: if n > 0 {
            (ss / n as f64).sqrt() * px_scale
        } else {
            f64::INFINITY
        },
    }
}

/// The refusal rules on a [`Consensus`] (the count rules, inliers,
/// quadrants and residual; there is no fit, so no model check or focal
/// rule).
pub fn judge_consensus(counts: &MatchCounts, c: &Consensus) -> Option<RegistrationRefusal> {
    if counts.usable < MIN_INLIERS {
        return Some(RegistrationRefusal::PatchCount);
    }
    if counts.bracketed < MIN_INLIERS {
        return Some(RegistrationRefusal::SearchRange);
    }
    if counts.above_floor < MIN_INLIERS {
        return Some(RegistrationRefusal::NccFloor);
    }
    if c.inliers < MIN_INLIERS || (c.inliers as f64) < MIN_INLIER_SHARE * counts.usable as f64 {
        return Some(RegistrationRefusal::TooFewInliers);
    }
    if c.quadrants < MIN_QUADRANTS {
        return Some(RegistrationRefusal::TooFewQuadrants);
    }
    if !c.rms_px.is_finite() || above(c.rms_px, MAX_RESIDUAL_PX) {
        return Some(RegistrationRefusal::Residual);
    }
    None
}

/// The reference camera with `m` applied (module docs): rotation
/// `m.rotation() * R_ref` exactly, focal `f_ref x ratio`, the reference's
/// distortion and principal point, and the calibrated rotation centre and
/// projection centre. A `CameraModel` carries the head's pan and tilt on a mount
/// attitude of roll about field `+y` and pitch about `+x`; a roll about the
/// optical axis is not a pan or a tilt, so the attitude is re-expressed: the
/// tilt is the optical axis's on the calibrated attitude, the pan and the
/// attitude are solved so the rotation is exact. The projection centre is
/// the reference's (its rotation centre plus its nodal offset along its
/// axis), written as the rotation centre with a zero nodal offset: the fit
/// measures the motion as a rotation about the reference's centre, and
/// moving the centre along the new axis as well would count the nodal
/// parallax twice (SPEC §21.4 bounds what the fit absorbs at 0.16 to 0.32
/// px). `None` in a degenerate configuration.
pub fn compose(reference: &CameraModel, m: &ReferenceMotion) -> Option<CameraModel> {
    let r = m.rotation().compose(&reference.rotation());
    let mut out = reference.clone();
    out.pose.ptz.focal_px = reference.pose.ptz.focal_px * m.focal_ratio();
    out.mount.rotation_centre = reference.centre();
    out.mount.nodal_offset_m = 0.0;
    // Optical axis in the calibrated head frame: its tilt.
    let axis = r.apply_transpose([0.0, 0.0, 1.0]);
    let fh = reference.mount.attitude.matrix().apply_transpose(axis);
    let tilt = -fh[2].clamp(-1.0, 1.0).asin();
    let (st, ct) = tilt.sin_cos();
    // M[1][0] = 0 (M = R_y(a) R_x(b)) fixes the pan: g0 cp + sp (ct g2 - st g1) = 0
    // with g the field's +y in camera coordinates (column 1 of R).
    let g = [r.m[0][1], r.m[1][1], r.m[2][1]];
    let (num, den) = (-g[0], ct * g[2] - st * g[1]);
    if !above(num.abs() + den.abs(), 1e-15) {
        return None;
    }
    let p0 = num.atan2(den);
    let hint = fh[0].atan2(fh[1]);
    let wrap = |a: f64| {
        (a + std::f64::consts::PI).rem_euclid(2.0 * std::f64::consts::PI) - std::f64::consts::PI
    };
    let pan = [p0, p0 + std::f64::consts::PI]
        .into_iter()
        .min_by(|a, b| wrap(a - hint).abs().total_cmp(&wrap(b - hint).abs()))?;
    let mut head = out.clone();
    head.mount.attitude = MountAttitude::default();
    head.pose.ptz.pan_rad = pan;
    head.pose.ptz.tilt_rad = tilt;
    let h = head.rotation();
    // M = R^T H.
    let mm = r.transpose().compose(&h).m;
    let a = (-mm[2][0]).atan2(mm[0][0]);
    let b = (-mm[1][2]).atan2(mm[1][1]);
    out.pose.ptz.pan_rad = pan;
    out.pose.ptz.tilt_rad = tilt;
    out.mount.attitude = MountAttitude {
        roll_rad: a,
        pitch_rad: b,
    };
    let err = out
        .rotation()
        .m
        .iter()
        .flatten()
        .zip(r.m.iter().flatten())
        .fold(0.0f64, |e, (x, y)| e.max((x - y).abs()));
    (err < 1e-9).then_some(out)
}

/// The registration covariance propagated to one surface sample (module
/// docs): the image Jacobian of the sample's drawn position with respect
/// to the motion, the image covariance, mapped into the surface through the
/// local surface-to-image Jacobian, `R95 sqrt(largest eigenvalue)` (D-054's
/// 2D rule; no safety factor). `composed` is [`compose`] of the reference
/// with `motion`; `place` maps the surface's 2D coordinates to the field
/// (the ground `(x, y, 0)`, a plane's `(u, v)`). The rotation part of the
/// Jacobian perturbs the sample's camera-frame point by a small rotation
/// (central differences) times the left Jacobian of the rotation vector, so
/// it is exact for the parameterisation the covariance is over. Infinite
/// when the sample does not project.
pub fn registration_e95_m(
    composed: &CameraModel,
    motion: &ReferenceMotion,
    covariance: &[[f64; 4]; 4],
    place: &dyn Fn([f64; 2]) -> FieldPoint,
    at: [f64; 2],
) -> f64 {
    registration_e95_inner(composed, motion, covariance, place, at).unwrap_or(f64::INFINITY)
}

/// The left Jacobian of the rotation vector: `exp(w + d) = exp(J d) exp(w)`
/// to first order.
fn left_jacobian(w: [f64; 3]) -> [[f64; 3]; 3] {
    let t2 = w[0] * w[0] + w[1] * w[1] + w[2] * w[2];
    let t = t2.sqrt();
    let (a, b) = if t < 1e-4 {
        (0.5 - t2 / 24.0, 1.0 / 6.0 - t2 / 120.0)
    } else {
        ((1.0 - t.cos()) / t2, (t - t.sin()) / (t2 * t))
    };
    let k = [[0.0, -w[2], w[1]], [w[2], 0.0, -w[0]], [-w[1], w[0], 0.0]];
    std::array::from_fn(|i| {
        std::array::from_fn(|j| {
            let kk: f64 = (0..3).map(|l| k[i][l] * k[l][j]).sum();
            f64::from(u8::from(i == j)) + a * k[i][j] + b * kk
        })
    })
}

fn registration_e95_inner(
    composed: &CameraModel,
    motion: &ReferenceMotion,
    covariance: &[[f64; 4]; 4],
    place: &dyn Fn([f64; 2]) -> FieldPoint,
    at: [f64; 2],
) -> Option<f64> {
    const H: f64 = 1e-7;
    const HS: f64 = 1e-3;
    let xc = composed.field_to_camera(place(at));
    let q0 = composed.project_camera_point(xc)?;
    let turned = |d: [f64; 3]| -> Option<ImagePoint> {
        let v = rotation_vector(d).apply([xc.x, xc.y, xc.z]);
        composed.project_camera_point(crate::geometry::CameraPoint::new(v[0], v[1], v[2]))
    };
    let mut jphi = [[0.0; 3]; 2];
    for k in 0..3 {
        let (mut a, mut b) = ([0.0; 3], [0.0; 3]);
        a[k] = H;
        b[k] = -H;
        let (qa, qb) = (turned(a)?, turned(b)?);
        jphi[0][k] = (qa.u - qb.u) / (2.0 * H);
        jphi[1][k] = (qa.v - qb.v) / (2.0 * H);
    }
    let jl = left_jacobian([motion.right_rad, motion.down_rad, motion.axis_rad]);
    let mut jq = [[0.0; 4]; 2];
    for r in 0..2 {
        for k in 0..3 {
            jq[r][k] = (0..3).map(|l| jphi[r][l] * jl[l][k]).sum();
        }
    }
    // The focal scales the distorted offset from the principal point.
    jq[0][3] = q0.u - composed.principal_point.u;
    jq[1][3] = q0.v - composed.principal_point.v;
    let mut g = [[0.0; 2]; 2];
    for k in 0..2 {
        let (mut a, mut b) = (at, at);
        a[k] += HS;
        b[k] -= HS;
        let qa = composed.project(place(a))?;
        let qb = composed.project(place(b))?;
        g[0][k] = (qa.u - qb.u) / (2.0 * HS);
        g[1][k] = (qa.v - qb.v) / (2.0 * HS);
    }
    // Image covariance S = Jq C Jqᵀ.
    let mut s = [[0.0; 2]; 2];
    for i in 0..2 {
        for j in 0..2 {
            let mut v = 0.0;
            for k in 0..4 {
                for l in 0..4 {
                    v += jq[i][k] * covariance[k][l] * jq[j][l];
                }
            }
            s[i][j] = v;
        }
    }
    let gi = invert(g)?;
    // Surface covariance Gi S Giᵀ.
    let mut c = [[0.0; 2]; 2];
    for i in 0..2 {
        for j in 0..2 {
            let mut v = 0.0;
            for k in 0..2 {
                for l in 0..2 {
                    v += gi[i][k] * s[k][l] * gi[j][l];
                }
            }
            c[i][j] = v;
        }
    }
    let tr = c[0][0] + c[1][1];
    let det = c[0][0] * c[1][1] - c[0][1] * c[1][0];
    let lmax = 0.5 * tr + (0.25 * tr * tr - det).max(0.0).sqrt();
    let e = R95 * lmax.max(0.0).sqrt();
    e.is_finite().then_some(e)
}

/// One sample's published e95 (SPEC §21.4 "Gate on a registered pose"):
/// `max(map x 1.5, sqrt(map² + reg²) x 1.5)` with `map` the reference's
/// gating map value there (infinite when unverified or uncertified) and
/// `reg` [`registration_e95_m`]. Infinite when either is not finite.
pub fn sample_e95_m(map_m: f64, reg_m: f64) -> f64 {
    if !(map_m.is_finite() && reg_m.is_finite()) {
        return f64::INFINITY;
    }
    (map_m * FIXED_E95_SAFETY).max((map_m * map_m + reg_m * reg_m).sqrt() * FIXED_E95_SAFETY)
}

/// A graphic's published e95: the largest [`sample_e95_m`] over its SPEC
/// §8.2 samples, infinite when there is none or any is infinite.
pub fn graphic_e95_m(samples: impl IntoIterator<Item = (f64, f64)>) -> f64 {
    let mut any = false;
    let mut e: f64 = 0.0;
    for (m, r) in samples {
        any = true;
        let v = sample_e95_m(m, r);
        if !v.is_finite() {
            return f64::INFINITY;
        }
        e = e.max(v);
    }
    if any { e } else { f64::INFINITY }
}

#[cfg(test)]
mod tests;
