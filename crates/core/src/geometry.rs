//! Points, vectors and rotations in the three frames of SPEC §4: field,
//! camera and image. Each frame has its own type so a point in one frame can
//! never be passed where another is expected.

/// A point in the **field frame** (SPEC §4.1), metres.
///
/// Right-handed. Origin on the playing surface at the centre of the field
/// (the transverse centre line crossed with the longitudinal centre line).
/// `+x` runs along the field toward the end on the right of an observer
/// standing on the venue's reference sideline facing the field; `+y` runs
/// across the field away from the reference sideline; `+z` is up. A point on
/// the turf has `z = surface height at (x, y)` (SPEC §4.2), which is `0.0`
/// everywhere on a flat field.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct FieldPoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// A direction or displacement in the field frame, metres (or unitless when
/// normalised). Same axes as [`FieldPoint`].
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct FieldVector {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// A position on the playing surface given by its field-frame `x` and `y`
/// only, metres. Its height is always taken from the venue's surface model
/// (SPEC §4.2), so graphics and markings defined this way are draped on the
/// crown automatically.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct SurfacePoint {
    pub x: f64,
    pub y: f64,
}

/// A point in the **camera frame** (SPEC §4.3), metres.
///
/// Origin at the camera's projection centre (entrance pupil). `+x` right,
/// `+y` down, `+z` forward along the optical axis (the computer-vision
/// convention). Points in front of the camera have `z > 0`.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct CameraPoint {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

/// An **undistorted normalised** image-plane point: `x = X/Z`, `y = Y/Z` of a
/// [`CameraPoint`] (SPEC §4.4). Unitless. Lens distortion is defined on these
/// coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct NormalisedPoint {
    pub x: f64,
    pub y: f64,
}

/// A point in the **image frame** (SPEC §4.4), pixels of the full active
/// raster, *as seen through the lens* (distorted).
///
/// Origin at the top-left corner of the top-left pixel; `u` right, `v` down.
/// Pixel `(column i, row j)` covers `[i, i+1) x [j, j+1)`, so its centre is
/// `(i + 0.5, j + 0.5)`. The image of a 1920x1080 raster spans
/// `[0, 1920] x [0, 1080]` and its geometric centre is `(960.0, 540.0)`.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct ImagePoint {
    pub u: f64,
    pub v: f64,
}

/// Size of an active picture raster in pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ImageSize {
    pub width: u32,
    pub height: u32,
}

impl ImageSize {
    /// The house raster (brief §3): 1920 x 1080 active pixels.
    pub const HD_1080: ImageSize = ImageSize {
        width: 1920,
        height: 1080,
    };
}

/// A rotation as a 3x3 orthonormal matrix with determinant +1, row-major:
/// `m[row][col]`.
///
/// Where a `Rotation` maps frame A to frame B, the doc comment of the field
/// that holds it says so (for example, field to camera). Applying it is
/// `b = m * a` with `a` and `b` as column vectors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rotation {
    pub m: [[f64; 3]; 3],
}

impl Rotation {
    /// The identity rotation.
    pub const IDENTITY: Rotation = Rotation {
        m: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
    };
}

/// A ray in the field frame: every point `origin + t * direction` for
/// `t >= 0`. `direction` has unit length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldRay {
    pub origin: FieldPoint,
    pub direction: FieldVector,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hd_raster_centre_is_on_a_pixel_corner() {
        // SPEC §4.4: pixel centres at integer + 0.5, so the geometric centre
        // of an even-sized raster falls on a pixel corner.
        let s = ImageSize::HD_1080;
        assert_eq!(f64::from(s.width) / 2.0, 960.0);
        assert_eq!(f64::from(s.height) / 2.0, 540.0);
    }

    #[test]
    fn identity_rotation_is_orthonormal() {
        let m = Rotation::IDENTITY.m;
        for (r, row) in m.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                let want = if r == c { 1.0 } else { 0.0 };
                assert_eq!(*v, want);
            }
        }
    }
}
