//! Camera, lens and pose parameterisation (SPEC §4.3 to §4.6).
//!
//! Per venue and camera, fixed: the rotation centre, the mount attitude
//! ("roll" in brief §4.2), the nodal offset, the principal point and the
//! lens's distortion-versus-focal table. Per frame: pan, tilt, focal length
//! and the distortion actually used.

use crate::CameraId;
use crate::geometry::{
    CameraPoint, FieldPoint, FieldRay, ImagePoint, ImageSize, NormalisedPoint, Rotation,
};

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
    /// Largest undistorted radius `r` for which the distortion polynomial is
    /// monotonic; projections beyond it are invalid (SPEC §4.6).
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
