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

    /// `R_x(t)`: right-handed rotation by `t` radians about the `x` axis
    /// (SPEC §4.5). It turns `+y` toward `+z`.
    pub fn about_x(t: f64) -> Rotation {
        let (s, c) = t.sin_cos();
        Rotation {
            m: [[1.0, 0.0, 0.0], [0.0, c, -s], [0.0, s, c]],
        }
    }

    /// `R_y(t)`: right-handed rotation by `t` radians about the `y` axis
    /// (SPEC §4.5). It turns `+z` toward `+x`.
    pub fn about_y(t: f64) -> Rotation {
        let (s, c) = t.sin_cos();
        Rotation {
            m: [[c, 0.0, s], [0.0, 1.0, 0.0], [-s, 0.0, c]],
        }
    }

    /// `R_z(t)`: right-handed rotation by `t` radians about the `z` axis.
    /// It turns `+x` toward `+y`.
    pub fn about_z(t: f64) -> Rotation {
        let (s, c) = t.sin_cos();
        Rotation {
            m: [[c, -s, 0.0], [s, c, 0.0], [0.0, 0.0, 1.0]],
        }
    }

    /// The rotation whose rows are `r0`, `r1`, `r2`. The caller is
    /// responsible for the rows being orthonormal and right-handed.
    pub const fn from_rows(r0: [f64; 3], r1: [f64; 3], r2: [f64; 3]) -> Rotation {
        Rotation { m: [r0, r1, r2] }
    }

    /// The inverse rotation (the transpose).
    pub fn transpose(&self) -> Rotation {
        let m = &self.m;
        Rotation {
            m: [
                [m[0][0], m[1][0], m[2][0]],
                [m[0][1], m[1][1], m[2][1]],
                [m[0][2], m[1][2], m[2][2]],
            ],
        }
    }

    /// The matrix product `self * rhs`: apply `rhs` first, then `self`.
    pub fn compose(&self, rhs: &Rotation) -> Rotation {
        let a = &self.m;
        let b = &rhs.m;
        let mut m = [[0.0; 3]; 3];
        for (r, row) in m.iter_mut().enumerate() {
            for (c, v) in row.iter_mut().enumerate() {
                *v = a[r][0] * b[0][c] + a[r][1] * b[1][c] + a[r][2] * b[2][c];
            }
        }
        Rotation { m }
    }

    /// `m * v` with `v` as a column vector.
    pub fn apply(&self, v: [f64; 3]) -> [f64; 3] {
        let m = &self.m;
        [
            m[0][0] * v[0] + m[0][1] * v[1] + m[0][2] * v[2],
            m[1][0] * v[0] + m[1][1] * v[1] + m[1][2] * v[2],
            m[2][0] * v[0] + m[2][1] * v[1] + m[2][2] * v[2],
        ]
    }

    /// `m^T * v` with `v` as a column vector (the inverse rotation applied
    /// without forming the transpose).
    pub fn apply_transpose(&self, v: [f64; 3]) -> [f64; 3] {
        let m = &self.m;
        [
            m[0][0] * v[0] + m[1][0] * v[1] + m[2][0] * v[2],
            m[0][1] * v[0] + m[1][1] * v[1] + m[2][1] * v[2],
            m[0][2] * v[0] + m[1][2] * v[1] + m[2][2] * v[2],
        ]
    }

    /// Largest absolute entry of `m * m^T - I`, and `|det(m) - 1|`, as one
    /// number: how far this matrix is from a proper rotation.
    pub fn orthonormality_error(&self) -> f64 {
        let p = self.compose(&self.transpose());
        let mut e: f64 = 0.0;
        for (r, row) in p.m.iter().enumerate() {
            for (c, v) in row.iter().enumerate() {
                let want = if r == c { 1.0 } else { 0.0 };
                e = e.max((v - want).abs());
            }
        }
        let m = &self.m;
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        e.max((det - 1.0).abs())
    }
}

impl FieldPoint {
    pub const fn new(x: f64, y: f64, z: f64) -> FieldPoint {
        FieldPoint { x, y, z }
    }

    /// `self + t * v`.
    pub fn offset(self, v: FieldVector, t: f64) -> FieldPoint {
        FieldPoint {
            x: self.x + t * v.x,
            y: self.y + t * v.y,
            z: self.z + t * v.z,
        }
    }

    /// The displacement `self - other`.
    pub fn minus(self, other: FieldPoint) -> FieldVector {
        FieldVector {
            x: self.x - other.x,
            y: self.y - other.y,
            z: self.z - other.z,
        }
    }

    /// Euclidean distance, metres.
    pub fn distance(self, other: FieldPoint) -> f64 {
        self.minus(other).norm()
    }

    /// The `(x, y)` of this point.
    pub fn surface_point(self) -> SurfacePoint {
        SurfacePoint {
            x: self.x,
            y: self.y,
        }
    }

    pub fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }
}

impl FieldVector {
    pub const fn new(x: f64, y: f64, z: f64) -> FieldVector {
        FieldVector { x, y, z }
    }

    pub const fn from_array(a: [f64; 3]) -> FieldVector {
        FieldVector {
            x: a[0],
            y: a[1],
            z: a[2],
        }
    }

    pub fn to_array(self) -> [f64; 3] {
        [self.x, self.y, self.z]
    }

    pub fn dot(self, o: FieldVector) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: FieldVector) -> FieldVector {
        FieldVector {
            x: self.y * o.z - self.z * o.y,
            y: self.z * o.x - self.x * o.z,
            z: self.x * o.y - self.y * o.x,
        }
    }

    pub fn scaled(self, k: f64) -> FieldVector {
        FieldVector {
            x: k * self.x,
            y: k * self.y,
            z: k * self.z,
        }
    }

    pub fn norm(self) -> f64 {
        self.dot(self).sqrt()
    }

    /// This vector scaled to unit length; `None` for a zero or non-finite
    /// vector.
    pub fn normalised(self) -> Option<FieldVector> {
        let n = self.norm();
        if n > 0.0 && n.is_finite() {
            Some(self.scaled(1.0 / n))
        } else {
            None
        }
    }
}

impl SurfacePoint {
    pub const fn new(x: f64, y: f64) -> SurfacePoint {
        SurfacePoint { x, y }
    }

    /// Euclidean distance in the `(x, y)` plane, metres.
    pub fn distance(self, other: SurfacePoint) -> f64 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

impl CameraPoint {
    pub const fn new(x: f64, y: f64, z: f64) -> CameraPoint {
        CameraPoint { x, y, z }
    }

    /// The undistorted normalised image point `(x/z, y/z)`; `None` unless
    /// the point is in front of the camera (`z > 0`, SPEC §4.3).
    pub fn normalised(self) -> Option<NormalisedPoint> {
        if self.z > 0.0 {
            let n = NormalisedPoint {
                x: self.x / self.z,
                y: self.y / self.z,
            };
            (n.x.is_finite() && n.y.is_finite()).then_some(n)
        } else {
            None
        }
    }
}

impl NormalisedPoint {
    pub const fn new(x: f64, y: f64) -> NormalisedPoint {
        NormalisedPoint { x, y }
    }

    /// Distance from the optical axis, `r = sqrt(x^2 + y^2)` (SPEC §4.6).
    pub fn radius(self) -> f64 {
        self.x.hypot(self.y)
    }
}

impl ImagePoint {
    pub const fn new(u: f64, v: f64) -> ImagePoint {
        ImagePoint { u, v }
    }

    /// Euclidean distance, pixels.
    pub fn distance(self, other: ImagePoint) -> f64 {
        (self.u - other.u).hypot(self.v - other.v)
    }
}

impl ImageSize {
    /// Whether `p` lies on the raster `[0, width] x [0, height]`
    /// (SPEC §4.4).
    pub fn contains(&self, p: ImagePoint) -> bool {
        p.u >= 0.0 && p.v >= 0.0 && p.u <= f64::from(self.width) && p.v <= f64::from(self.height)
    }

    /// The four raster corners `(0,0)`, `(w,0)`, `(0,h)`, `(w,h)`.
    pub fn corners(&self) -> [ImagePoint; 4] {
        let w = f64::from(self.width);
        let h = f64::from(self.height);
        [
            ImagePoint::new(0.0, 0.0),
            ImagePoint::new(w, 0.0),
            ImagePoint::new(0.0, h),
            ImagePoint::new(w, h),
        ]
    }
}

/// A ray in the field frame: every point `origin + t * direction` for
/// `t >= 0`. `direction` has unit length.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldRay {
    pub origin: FieldPoint,
    pub direction: FieldVector,
}

impl FieldRay {
    /// The point at distance `t` metres along the ray.
    pub fn at(&self, t: f64) -> FieldPoint {
        self.origin.offset(self.direction, t)
    }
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

    fn close3(a: [f64; 3], b: [f64; 3]) -> bool {
        a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() < 1e-15)
    }

    #[test]
    fn axis_rotations_are_right_handed() {
        let q = std::f64::consts::FRAC_PI_2;
        assert!(close3(
            Rotation::about_x(q).apply([0.0, 1.0, 0.0]),
            [0.0, 0.0, 1.0]
        ));
        assert!(close3(
            Rotation::about_y(q).apply([0.0, 0.0, 1.0]),
            [1.0, 0.0, 0.0]
        ));
        assert!(close3(
            Rotation::about_z(q).apply([1.0, 0.0, 0.0]),
            [0.0, 1.0, 0.0]
        ));
    }

    #[test]
    fn compose_transpose_and_apply() {
        let a = Rotation::about_x(0.3).compose(&Rotation::about_z(-1.1));
        let v = [0.2, -0.7, 1.3];
        // (A B) v = A (B v).
        let ab = a.compose(&Rotation::about_y(0.4)).apply(v);
        let a_bv = a.apply(Rotation::about_y(0.4).apply(v));
        assert!(close3(ab, a_bv));
        // A^T A = I, and apply_transpose is the inverse.
        assert!(a.transpose().compose(&a).orthonormality_error() < 1e-15);
        assert!(close3(a.apply_transpose(a.apply(v)), v));
        assert!(close3(a.transpose().apply(v), a.apply_transpose(v)));
        assert!(a.orthonormality_error() < 1e-15);
        // Not a rotation: scaled, or a reflection.
        let s = Rotation::from_rows([2.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        assert!(s.orthonormality_error() > 1.0);
        let refl = Rotation::from_rows([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]);
        assert!(refl.orthonormality_error() > 1.0);
    }

    #[test]
    fn vector_and_point_helpers() {
        let a = FieldVector::new(1.0, 0.0, 0.0);
        let b = FieldVector::new(0.0, 1.0, 0.0);
        assert_eq!(a.cross(b), FieldVector::new(0.0, 0.0, 1.0));
        assert_eq!(a.dot(b), 0.0);
        assert_eq!(FieldVector::new(3.0, 4.0, 0.0).norm(), 5.0);
        assert!(FieldVector::default().normalised().is_none());
        assert!(FieldVector::new(f64::NAN, 0.0, 0.0).normalised().is_none());
        let p = FieldPoint::new(1.0, 2.0, 3.0);
        let q = p.offset(FieldVector::new(0.0, 3.0, 4.0), 2.0);
        assert_eq!(q, FieldPoint::new(1.0, 8.0, 11.0));
        assert_eq!(q.minus(p).norm(), 10.0);
        assert_eq!(p.distance(q), 10.0);
        let r = FieldRay {
            origin: p,
            direction: FieldVector::new(0.0, 0.0, 1.0),
        };
        assert_eq!(r.at(2.0), FieldPoint::new(1.0, 2.0, 5.0));
        assert_eq!(
            SurfacePoint::new(0.0, 0.0).distance(SurfacePoint::new(3.0, 4.0)),
            5.0
        );
        assert_eq!(
            ImagePoint::new(0.0, 0.0).distance(ImagePoint::new(3.0, 4.0)),
            5.0
        );
        assert_eq!(NormalisedPoint::new(3.0, 4.0).radius(), 5.0);
    }

    #[test]
    fn camera_point_is_normalised_only_in_front() {
        assert_eq!(
            CameraPoint::new(1.0, -2.0, 4.0).normalised(),
            Some(NormalisedPoint::new(0.25, -0.5))
        );
        assert!(CameraPoint::new(1.0, 1.0, 0.0).normalised().is_none());
        assert!(CameraPoint::new(1.0, 1.0, -1.0).normalised().is_none());
        // Finite inputs whose ratio overflows are not a point.
        assert!(CameraPoint::new(1e10, 1.0, 1e-300).normalised().is_none());
    }

    #[test]
    fn raster_bounds() {
        let s = ImageSize::HD_1080;
        assert!(s.contains(ImagePoint::new(0.0, 0.0)));
        assert!(s.contains(ImagePoint::new(1920.0, 1080.0)));
        assert!(!s.contains(ImagePoint::new(-0.1, 10.0)));
        assert!(!s.contains(ImagePoint::new(10.0, 1080.1)));
        assert_eq!(s.corners()[3], ImagePoint::new(1920.0, 1080.0));
    }
}
