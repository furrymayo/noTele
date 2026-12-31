//! Surface planes (docs/SPEC.md §4.2, §9.1): bounded, flat, one-sided faces
//! in the field frame, in addition to the ground. A vertical wall, a raised
//! level face and a tilted face are the same type with a different tilt.
//! Nothing here names a sport.
//!
//! Geometry (SPEC §4.2): a horizontal base `a -> b` at height `z0`, a tilt
//! `0 <= tilt <= π/2` from horizontal and an extent `v_min < v_max` up the
//! face. Local coordinates `(u, v)`, metres: `u` along the base from `a`
//! (`0..|b - a|`), `v` up the face. With `e_u = (b - a) / |b - a|` and
//! `l = z x e_u` (horizontal, to the left of `a -> b` seen from above):
//!
//! - `e_v = cos(tilt) l + sin(tilt) z` (the face rises toward the left);
//! - the visible normal is `n = e_u x e_v = cos(tilt) z - sin(tilt) l`;
//! - the point at `(u, v)` is `(a, z0) + u e_u + v e_v`.
//!
//! A face is seen only from the side its normal points to: a camera centre
//! `C` with `n . (C - p) <= 0` for a point `p` of the plane is behind it (or
//! in it), and nothing is drawn on the plane for that frame.

use super::FieldExtent;
use crate::geometry::{FieldPoint, FieldRay, FieldVector, SurfacePoint};
use std::f64::consts::FRAC_PI_2;
use std::fmt;

/// Shortest plane base accepted, metres: a base shorter than this has no
/// usable direction (a located load error).
pub const MIN_PLANE_BASE_M: f64 = 1e-3;

/// The side test's tolerance, metres per metre of distance from the plane's
/// base point (at least 1 m): an eye or ray origin whose signed distance
/// from the face is at most `PLANE_SIDE_EPSILON * max(1, |p - (a, z0)|)`
/// is treated as in the face and refused, never classified by rounding.
pub const PLANE_SIDE_EPSILON: f64 = 1e-9;

/// Longest plane id, characters.
pub const MAX_PLANE_ID_LEN: usize = 32;

/// The id of a surface plane (SPEC §9.1): a non-empty `[a-z0-9_]+` string
/// of at most [`MAX_PLANE_ID_LEN`] characters, unique within a field model.
/// A sport plane and the venue plane that overrides it share the id (SPEC
/// §9.2).
///
/// A validated name, not an interned index: the same id must name the same
/// plane in the sport file, the venue file, the scene snapshot sent to the
/// render process and every error message, and an index would change
/// whenever a venue adds or overrides a plane. It is stored inline (a
/// fixed buffer, not a heap string) so that anchors and surface references
/// stay `Copy`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PlaneId {
    len: u8,
    bytes: [u8; MAX_PLANE_ID_LEN],
}

impl PlaneId {
    /// `None` unless `s` is non-empty `[a-z0-9_]+` of at most
    /// [`MAX_PLANE_ID_LEN`] characters.
    pub fn new(s: &str) -> Option<PlaneId> {
        let ok = !s.is_empty()
            && s.len() <= MAX_PLANE_ID_LEN
            && s.bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_');
        if !ok {
            return None;
        }
        let mut bytes = [0u8; MAX_PLANE_ID_LEN];
        bytes[..s.len()].copy_from_slice(s.as_bytes());
        Some(PlaneId {
            len: s.len() as u8,
            bytes,
        })
    }

    pub fn as_str(&self) -> &str {
        // Only ASCII is ever stored (`new`), so this never falls back.
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or("")
    }
}

impl fmt::Display for PlaneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl fmt::Debug for PlaneId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PlaneId({:?})", self.as_str())
    }
}

/// Which surface a field-anchored graphic or a marking lies on (SPEC
/// §9.1). `Ground` (the default, and the only surface before schema 2) is
/// `z = h(x, y)`; `Plane` is a [`SurfacePlane`] of the field model, by id,
/// whose `(u, v)` are then the item's `(x, y)`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SurfaceRef {
    #[default]
    Ground,
    Plane(PlaneId),
}

impl SurfaceRef {
    pub fn is_ground(&self) -> bool {
        matches!(self, SurfaceRef::Ground)
    }

    /// The plane id, `None` on the ground.
    pub fn plane(&self) -> Option<&PlaneId> {
        match self {
            SurfaceRef::Ground => None,
            SurfaceRef::Plane(id) => Some(id),
        }
    }
}

/// Why a [`SurfacePlane`] is unusable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneError {
    /// A coordinate, height, tilt or extent is not finite.
    NotFinite,
    /// The base is shorter than [`MIN_PLANE_BASE_M`].
    DegenerateBase,
    /// The tilt is outside `0..=π/2`.
    BadTilt,
    /// `v_min >= v_max`.
    BadExtent,
}

impl fmt::Display for PlaneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlaneError::NotFinite => write!(f, "plane values must be finite"),
            PlaneError::DegenerateBase => write!(
                f,
                "plane base is shorter than {MIN_PLANE_BASE_M} m: it has no direction"
            ),
            PlaneError::BadTilt => write!(f, "plane tilt must be within 0..=pi/2 radians"),
            PlaneError::BadExtent => write!(f, "plane v_min must be less than v_max"),
        }
    }
}

impl std::error::Error for PlaneError {}

/// A bounded, flat, one-sided face in the field frame (module docs).
#[derive(Clone, Debug, PartialEq)]
pub struct SurfacePlane {
    pub id: PlaneId,
    /// Start of the horizontal base, field `(x, y)`.
    pub base_a: SurfacePoint,
    /// End of the base, field `(x, y)`.
    pub base_b: SurfacePoint,
    /// Height of the base above the field origin, metres.
    pub base_z_m: f64,
    /// Tilt from horizontal, radians, `0..=π/2`.
    pub tilt_rad: f64,
    /// Extent up the face, metres, `v_min_m < v_max_m`.
    pub v_min_m: f64,
    pub v_max_m: f64,
}

impl SurfacePlane {
    /// Checks the plane's values (module docs; SPEC §4.2).
    pub fn check(&self) -> Result<(), PlaneError> {
        let all = [
            self.base_a.x,
            self.base_a.y,
            self.base_b.x,
            self.base_b.y,
            self.base_z_m,
            self.tilt_rad,
            self.v_min_m,
            self.v_max_m,
        ];
        if !all.iter().all(|v| v.is_finite()) {
            return Err(PlaneError::NotFinite);
        }
        if self.length_m() < MIN_PLANE_BASE_M {
            return Err(PlaneError::DegenerateBase);
        }
        if !(0.0..=FRAC_PI_2).contains(&self.tilt_rad) {
            return Err(PlaneError::BadTilt);
        }
        if self.v_min_m >= self.v_max_m {
            return Err(PlaneError::BadExtent);
        }
        Ok(())
    }

    /// Length of the base `|b - a|`, metres.
    pub fn length_m(&self) -> f64 {
        (self.base_b.x - self.base_a.x).hypot(self.base_b.y - self.base_a.y)
    }

    /// The base start `(a, z0)` in the field frame: plane point `(0, 0)`.
    pub fn origin(&self) -> FieldPoint {
        FieldPoint::new(self.base_a.x, self.base_a.y, self.base_z_m)
    }

    /// `e_u`: the unit vector along the base.
    pub fn e_u(&self) -> FieldVector {
        let len = self.length_m();
        FieldVector::new(
            (self.base_b.x - self.base_a.x) / len,
            (self.base_b.y - self.base_a.y) / len,
            0.0,
        )
    }

    /// `l = z x e_u`: horizontal, to the left of the base seen from above.
    pub fn left(&self) -> FieldVector {
        let u = self.e_u();
        FieldVector::new(-u.y, u.x, 0.0)
    }

    /// `e_v = cos(tilt) l + sin(tilt) z`: up the face.
    pub fn e_v(&self) -> FieldVector {
        let (s, c) = self.tilt_sin_cos();
        let l = self.left();
        FieldVector::new(c * l.x, c * l.y, s)
    }

    /// The visible normal `n = e_u x e_v = cos(tilt) z - sin(tilt) l`.
    pub fn normal(&self) -> FieldVector {
        let (s, c) = self.tilt_sin_cos();
        let l = self.left();
        FieldVector::new(-s * l.x, -s * l.y, c)
    }

    /// The field point at plane coordinates `(u, v)` (`uv.x`, `uv.y`).
    pub fn point(&self, uv: SurfacePoint) -> FieldPoint {
        let (eu, ev) = (self.e_u(), self.e_v());
        self.origin().offset(eu, uv.x).offset(ev, uv.y)
    }

    /// The plane coordinates `(u, v)` of the orthogonal projection of `p`
    /// onto the plane (exact for a point of the plane).
    pub fn coords(&self, p: FieldPoint) -> SurfacePoint {
        let d = p.minus(self.origin());
        SurfacePoint::new(d.dot(self.e_u()), d.dot(self.e_v()))
    }

    /// Signed distance of `p` from the plane along the visible normal.
    pub fn height_above(&self, p: FieldPoint) -> f64 {
        p.minus(self.origin()).dot(self.normal())
    }

    /// The plane's extent in its own coordinates: `u` over `0..|b - a|`,
    /// `v` over `v_min..v_max` (as `x` and `y` of a [`FieldExtent`]).
    pub fn extent(&self) -> FieldExtent {
        FieldExtent {
            x_min_m: 0.0,
            x_max_m: self.length_m(),
            y_min_m: self.v_min_m,
            y_max_m: self.v_max_m,
        }
    }

    /// The visible side faces a camera centred at `eye`: `n . (eye - p)`
    /// above the side tolerance ([`PLANE_SIDE_EPSILON`]). False when the eye
    /// is behind the face, in its plane or within the tolerance of it (SPEC
    /// §11.2 back-face refusal).
    pub fn faces(&self, eye: FieldPoint) -> bool {
        self.height_above(eye) > self.side_epsilon(eye)
    }

    /// `(sin, cos)` of the tilt, exact at the inclusive endpoints: 0 gives
    /// `(0, 1)` and π/2 gives `(1, 0)` (a library `sin_cos(π/2)` leaves a
    /// cosine of about 6e-17, which would tilt a wall's normal).
    pub fn tilt_sin_cos(&self) -> (f64, f64) {
        if self.tilt_rad == 0.0 {
            (0.0, 1.0)
        } else if self.tilt_rad == FRAC_PI_2 {
            (1.0, 0.0)
        } else {
            self.tilt_rad.sin_cos()
        }
    }

    /// The side tolerance at `p`, metres ([`PLANE_SIDE_EPSILON`]).
    pub fn side_epsilon(&self, p: FieldPoint) -> f64 {
        PLANE_SIDE_EPSILON * p.distance(self.origin()).max(1.0)
    }

    /// Where `ray` meets the plane from its visible side, as plane
    /// coordinates and the field point; `None` when the ray starts behind
    /// the face, in it or within the side tolerance of it, runs parallel to
    /// it (or meets it farther than `MAX_RAY_RANGE_M`) or away from it. The
    /// extent is not checked.
    pub fn intersect(&self, ray: &FieldRay) -> Option<(SurfacePoint, FieldPoint)> {
        let n = self.normal();
        let h = self.height_above(ray.origin);
        let dn = ray.direction.dot(n);
        if !(h > self.side_epsilon(ray.origin) && dn < 0.0) {
            return None;
        }
        // The range policy of every surface hit: at most MAX_RAY_RANGE_M
        // away (5 km; a well-conditioned distant ray is refused too, and so
        // is a ray parallel to the face up to rounding). The shader keeps
        // the same policy, judged conservatively (review R2-S1).
        let t = -h / dn;
        if !(t.is_finite() && t > 0.0 && t <= super::MAX_RAY_RANGE_M) {
            return None;
        }
        let p = ray.at(t);
        Some((self.coords(p), p))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    fn plane(a: (f64, f64), b: (f64, f64), z0: f64, tilt: f64) -> SurfacePlane {
        SurfacePlane {
            id: PlaneId::new("face").unwrap(),
            base_a: SurfacePoint::new(a.0, a.1),
            base_b: SurfacePoint::new(b.0, b.1),
            base_z_m: z0,
            tilt_rad: tilt,
            v_min_m: 0.0,
            v_max_m: 2.0,
        }
    }

    fn close(a: FieldVector, b: [f64; 3]) -> bool {
        (a.x - b[0]).abs() < 1e-12 && (a.y - b[1]).abs() < 1e-12 && (a.z - b[2]).abs() < 1e-12
    }

    /// The frame of every face: orthonormal, right-handed (`e_u x e_v = n`),
    /// `e_v` rising toward the left of the base, `n` the visible side.
    fn assert_frame(p: &SurfacePlane) {
        let (u, v, n) = (p.e_u(), p.e_v(), p.normal());
        for (a, b) in [(u, v), (v, n), (n, u)] {
            assert!(a.dot(b).abs() < 1e-12);
        }
        for a in [u, v, n] {
            assert!((a.norm() - 1.0).abs() < 1e-12);
        }
        let c = u.cross(v);
        assert!(close(c, n.to_array()), "e_u x e_v = n");
        assert!(v.z >= -1e-12, "e_v never points down");
        assert!(v.dot(p.left()) >= -1e-12, "rises toward the left");
    }

    /// A vertical face across `+y` (like a front plane of a small target
    /// standing on the ground): rises straight up, seen from `+x`.
    #[test]
    fn vertical_face_along_plus_y_is_seen_from_plus_x() {
        let p = plane((0.0, -0.2), (0.0, 0.2), 0.0, FRAC_PI_2);
        p.check().unwrap();
        assert_frame(&p);
        assert!(close(p.e_u(), [0.0, 1.0, 0.0]));
        assert!(close(p.e_v(), [0.0, 0.0, 1.0]));
        assert!(close(p.normal(), [1.0, 0.0, 0.0]));
        assert!(p.faces(FieldPoint::new(120.0, 3.0, 8.0)));
        assert!(!p.faces(FieldPoint::new(-5.0, 0.0, 2.0)));
    }

    /// A vertical face far behind it, base also along `+y`, seen from `+x`
    /// (a wall seen by cameras in front of it).
    #[test]
    fn distant_vertical_wall_along_plus_y_is_seen_from_plus_x() {
        let p = plane((-14.0, -6.0), (-14.0, 6.0), 0.0, FRAC_PI_2);
        p.check().unwrap();
        assert_frame(&p);
        assert!(close(p.normal(), [1.0, 0.0, 0.0]));
        let top = p.point(SurfacePoint::new(6.0, 1.5));
        assert!((top.x + 14.0).abs() < 1e-12 && top.y.abs() < 1e-12);
        assert!((top.z - 1.5).abs() < 1e-12);
        assert!(p.faces(FieldPoint::new(100.0, 0.0, 10.0)));
        assert!(!p.faces(FieldPoint::new(-30.0, 0.0, 10.0)));
    }

    /// A raised level face (tilt 0), base along `-y`: rises toward `+x`
    /// (its depth runs along `+x`), seen from above.
    #[test]
    fn raised_level_face_along_minus_y_runs_toward_plus_x_seen_from_above() {
        let p = plane((17.0, 0.4), (17.0, -0.4), 0.25, 0.0);
        p.check().unwrap();
        assert_frame(&p);
        assert!(close(p.e_u(), [0.0, -1.0, 0.0]));
        assert!(close(p.e_v(), [1.0, 0.0, 0.0]));
        assert!(close(p.normal(), [0.0, 0.0, 1.0]));
        let q = p.point(SurfacePoint::new(0.4, 0.5));
        assert!((q.x - 17.5).abs() < 1e-12 && q.y.abs() < 1e-12);
        assert!((q.z - 0.25).abs() < 1e-12, "level at z0");
        assert!(p.faces(FieldPoint::new(0.0, 0.0, 5.0)));
        assert!(!p.faces(FieldPoint::new(0.0, 0.0, 0.1)), "below the face");
    }

    /// A gentle slope (about 4.8 degrees) with its foot along `-y`: rises
    /// toward `+x`, seen from above and from `-x`, not from far `+x` at the
    /// face's height.
    #[test]
    fn gentle_slope_along_minus_y_rises_toward_plus_x() {
        let tilt = (1.0_f64 / 12.0).atan();
        let p = plane((15.0, 0.9), (15.0, -0.9), 0.0, tilt);
        p.check().unwrap();
        assert_frame(&p);
        let (s, c) = tilt.sin_cos();
        assert!(close(p.e_v(), [c, 0.0, s]));
        assert!(close(p.normal(), [-s, 0.0, c]));
        assert!(p.faces(FieldPoint::new(0.0, 0.0, 1.0)), "seen from -x");
        assert!(p.faces(FieldPoint::new(15.5, 0.0, 3.0)), "seen from above");
        assert!(
            !p.faces(FieldPoint::new(200.0, 0.0, 0.5)),
            "not from far +x"
        );
    }

    /// A steeper slope (about 9 degrees) with its foot along `+y`: rises
    /// toward `-x`, seen from above and from `+x`.
    #[test]
    fn steeper_slope_along_plus_y_rises_toward_minus_x() {
        let tilt = 9.0_f64.to_radians();
        let p = plane((20.0, -0.9), (20.0, 0.9), 0.0, tilt);
        p.check().unwrap();
        assert_frame(&p);
        let (s, c) = tilt.sin_cos();
        assert!(close(p.e_v(), [-c, 0.0, s]));
        assert!(close(p.normal(), [s, 0.0, c]));
        assert!(p.faces(FieldPoint::new(130.0, 0.0, 10.0)), "seen from +x");
        assert!(
            !p.faces(FieldPoint::new(-100.0, 0.0, 1.0)),
            "not from far -x"
        );
        let top = p.point(SurfacePoint::new(0.9, 1.0));
        assert!((top.x - (20.0 - c)).abs() < 1e-12 && (top.z - s).abs() < 1e-12);
    }

    /// Tilt exactly 0 and exactly π/2 are accepted and give the level and
    /// vertical frames exactly (no rounding past 1e-15).
    #[test]
    fn tilt_bounds_are_inclusive_and_exact() {
        let level = plane((0.0, 0.0), (1.0, 0.0), 0.3, 0.0);
        level.check().unwrap();
        assert_eq!(level.normal().to_array(), [0.0, 0.0, 1.0]);
        assert_eq!(level.e_v().to_array(), [0.0, 1.0, 0.0]);
        let wall = plane((0.0, 0.0), (1.0, 0.0), 0.0, FRAC_PI_2);
        wall.check().unwrap();
        assert!(close(wall.normal(), [0.0, -1.0, 0.0]));
        assert!(close(wall.e_v(), [0.0, 0.0, 1.0]));
        assert_frame(&wall);
        for bad in [-1e-12, FRAC_PI_2 + 1e-9, f64::NAN] {
            let p = plane((0.0, 0.0), (1.0, 0.0), 0.0, bad);
            assert!(matches!(
                p.check(),
                Err(PlaneError::BadTilt | PlaneError::NotFinite)
            ));
        }
    }

    #[test]
    fn degenerate_base_and_empty_extent_are_refused() {
        let p = plane((1.0, 1.0), (1.0, 1.0 + 1e-4), 0.0, 0.5);
        assert_eq!(p.check(), Err(PlaneError::DegenerateBase));
        let mut q = plane((0.0, 0.0), (1.0, 0.0), 0.0, 0.5);
        q.v_max_m = q.v_min_m;
        assert_eq!(q.check(), Err(PlaneError::BadExtent));
        q.v_max_m = f64::INFINITY;
        assert_eq!(q.check(), Err(PlaneError::NotFinite));
    }

    #[test]
    fn point_and_coords_round_trip_and_extent_is_the_uv_rectangle() {
        let p = plane((3.0, -2.0), (7.0, 1.0), 0.4, 0.3);
        p.check().unwrap();
        let uv = SurfacePoint::new(2.5, 1.25);
        let back = p.coords(p.point(uv));
        assert!((back.x - uv.x).abs() < 1e-12 && (back.y - uv.y).abs() < 1e-12);
        assert!(p.height_above(p.point(uv)).abs() < 1e-12);
        let e = p.extent();
        assert_eq!((e.x_min_m, e.x_max_m), (0.0, 5.0));
        assert_eq!((e.y_min_m, e.y_max_m), (0.0, 2.0));
    }

    #[test]
    fn rays_hit_only_the_visible_side() {
        let p = plane((0.0, -1.0), (0.0, 1.0), 0.0, FRAC_PI_2);
        let eye = FieldPoint::new(10.0, 0.2, 1.0);
        let ray = FieldRay {
            origin: eye,
            direction: FieldVector::new(-1.0, 0.0, 0.0),
        };
        let (uv, f) = p.intersect(&ray).unwrap();
        assert!(f.x.abs() < 1e-12);
        assert!((uv.x - 1.2).abs() < 1e-12 && (uv.y - 1.0).abs() < 1e-12);
        let away = FieldRay {
            origin: eye,
            direction: FieldVector::new(1.0, 0.0, 0.0),
        };
        assert!(p.intersect(&away).is_none());
        let behind = FieldRay {
            origin: FieldPoint::new(-10.0, 0.0, 1.0),
            direction: FieldVector::new(1.0, 0.0, 0.0),
        };
        assert!(p.intersect(&behind).is_none(), "hit from behind");
    }

    #[test]
    fn plane_ids_are_lowercase_slugs() {
        assert!(PlaneId::new("front_face_2").is_some());
        assert_eq!(
            PlaneId::new("face")
                .map(|p| format!("{p:?} {p}"))
                .as_deref(),
            Some("PlaneId(\"face\") face")
        );
        assert!(PlaneId::new(&"a".repeat(MAX_PLANE_ID_LEN)).is_some());
        let long = "a".repeat(MAX_PLANE_ID_LEN + 1);
        for bad in ["", "Face", "a-b", "a b", "é", long.as_str()] {
            assert!(PlaneId::new(bad).is_none(), "{bad}");
        }
        assert_eq!(SurfaceRef::default(), SurfaceRef::Ground);
        let r = SurfaceRef::Plane(PlaneId::new("w").unwrap());
        assert_eq!(
            r.plane().map(|p| p.as_str().to_owned()).as_deref(),
            Some("w")
        );
        assert!(!r.is_ground());
    }

    // ----- round 2 (review S2): the eye in or next to the face -------------

    /// The endpoint tilts are exact: a wall's normal is horizontal and its
    /// rise vertical, a level face's normal vertical, with no trig residue,
    /// for several base directions.
    #[test]
    fn endpoint_tilts_are_exact_for_every_base_direction() {
        for k in 0..12 {
            let t = f64::from(k) * std::f64::consts::FRAC_PI_6 + 0.1;
            let (a, b) = ((1.0, -2.0), (1.0 + 3.0 * t.cos(), -2.0 + 3.0 * t.sin()));
            let wall = plane(a, b, 0.7, FRAC_PI_2);
            assert_eq!(wall.normal().z, 0.0, "wall normal, base {k}");
            assert_eq!(
                wall.e_v().to_array(),
                [0.0, 0.0, 1.0],
                "wall rise, base {k}"
            );
            let level = plane(a, b, 0.7, 0.0);
            assert_eq!(
                level.normal().to_array(),
                [0.0, 0.0, 1.0],
                "level normal, base {k}"
            );
            assert_eq!(level.e_v().z, 0.0, "level rise, base {k}");
        }
    }

    /// An eye in the face (or within the side epsilon of it) is refused, on
    /// walls and level faces at a non-zero base height and for several base
    /// directions; just in front is seen, just behind is not.
    #[test]
    fn an_eye_in_the_face_is_refused_and_a_ray_from_it_never_hits() {
        for k in 0..12 {
            let t = f64::from(k) * std::f64::consts::FRAC_PI_6 + 0.1;
            let (a, b) = ((1.0, -2.0), (1.0 + 3.0 * t.cos(), -2.0 + 3.0 * t.sin()));
            for (tilt, name) in [(FRAC_PI_2, "wall"), (0.0, "level"), (0.3, "slope")] {
                let p = plane(a, b, 0.7, tilt);
                let on = p.point(SurfacePoint::new(1.3, 0.9));
                assert!(!p.faces(on), "{name} {k}: eye in the face");
                let n = p.normal();
                let along = FieldRay {
                    origin: on,
                    direction: p.e_u(),
                };
                assert!(p.intersect(&along).is_none(), "{name} {k}: ray in the face");
                let toward = FieldRay {
                    origin: on,
                    direction: n.scaled(-1.0),
                };
                assert!(p.intersect(&toward).is_none(), "{name} {k}: from the face");
                let behind = on.offset(n, -1e-6);
                assert!(!p.faces(behind), "{name} {k}: just behind");
                let front = on.offset(n, 1e-6);
                assert!(p.faces(front), "{name} {k}: just in front");
                let d = (p.e_u().scaled(1.0)).cross(n);
                let near_parallel = FieldRay {
                    origin: on.offset(n, 0.5),
                    direction: FieldVector::new(
                        d.x - 1e-3 * n.x,
                        d.y - 1e-3 * n.y,
                        d.z - 1e-3 * n.z,
                    )
                    .normalised()
                    .unwrap(),
                };
                let (_, hit) = p
                    .intersect(&near_parallel)
                    .expect("near-parallel from the front");
                assert!(
                    p.height_above(hit).abs() < 1e-9,
                    "{name} {k}: hit on the face"
                );
                let parallel = FieldRay {
                    origin: on.offset(n, 0.5),
                    direction: d.normalised().unwrap(),
                };
                assert!(
                    p.intersect(&parallel).is_none(),
                    "{name} {k}: exactly parallel"
                );
            }
        }
    }

    /// The review's case: base (0,0) -> (1,0), z0 = 0, tilt = pi/2, eye at
    /// (0.5, 0, 1), a ray along +y.
    #[test]
    fn the_review_eye_in_a_wall_is_refused() {
        let p = plane((0.0, 0.0), (1.0, 0.0), 0.0, FRAC_PI_2);
        let eye = FieldPoint::new(0.5, 0.0, 1.0);
        assert!(!p.faces(eye));
        let ray = FieldRay {
            origin: eye,
            direction: FieldVector::new(0.0, 1.0, 0.0),
        };
        assert!(p.intersect(&ray).is_none());
    }
}
