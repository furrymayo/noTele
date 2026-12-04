//! Circular painted bands (SPEC §9.1): arcs and full rings on the surface,
//! shared by [`crate::field::MarkingGeometry::Arc`] and
//! [`crate::scene::Shape::Arc`]. Angles are radians, counter-clockwise seen
//! from above (`+z`), measured like `atan2` in the field (or anchor-local)
//! frame.

use crate::geometry::SurfacePoint;
use std::f64::consts::{FRAC_PI_2, TAU};
use std::fmt;

/// A painted circular band: the centre line is an arc of radius `radius_m`
/// about `centre`, running counter-clockwise from `start_rad` through
/// `sweep_rad`; `width_m` is the full painted width across the band (SPEC
/// §9.1). Invariant, established by [`ArcBand::new`] and preserved by the
/// normalisation there: all fields finite, `width_m > 0`,
/// `radius_m > width_m / 2`, and `0 < sweep_rad <= TAU`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ArcBand {
    /// Centre of the circle on the surface.
    pub centre: SurfacePoint,
    /// Radius of the band's centre line, metres.
    pub radius_m: f64,
    /// Angle of the band's first end, radians.
    pub start_rad: f64,
    /// Sweep from `start_rad` counter-clockwise, radians; never negative in
    /// a constructed band.
    pub sweep_rad: f64,
    /// Full painted width across the centre line, metres.
    pub width_m: f64,
}

/// Why an [`ArcBand`] cannot be built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArcError {
    /// A centre coordinate, radius, angle or width is not finite.
    NotFinite,
    /// The painted width is not `> 0`.
    BadWidth,
    /// The radius is not `> width / 2`, so the inner edge would reach the
    /// centre.
    RadiusTooSmall,
    /// The sweep is zero or larger than a full turn in magnitude.
    BadSweep,
}

impl fmt::Display for ArcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ArcError::NotFinite => write!(f, "arc needs finite centre, radius, angles and width"),
            ArcError::BadWidth => write!(f, "arc band needs a painted width > 0"),
            ArcError::RadiusTooSmall => {
                write!(
                    f,
                    "arc radius must exceed half its width so the inner edge stays off the centre"
                )
            }
            ArcError::BadSweep => {
                write!(
                    f,
                    "arc sweep must be non-zero and no larger than a full turn in magnitude"
                )
            }
        }
    }
}

impl std::error::Error for ArcError {}

/// Which edge of an [`ArcBand`] is meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArcSide {
    /// The edge nearer the centre, at `radius_m - width_m / 2`.
    Inner,
    /// The edge farther from the centre, at `radius_m + width_m / 2`.
    Outer,
}

impl ArcBand {
    /// Validates and builds a band. A negative `sweep_rad` is accepted as
    /// shorthand for a clockwise arc and normalised to the equivalent
    /// counter-clockwise band (`start += sweep`, `sweep = -sweep`);
    /// `start_rad` itself is never wrapped.
    pub fn new(
        centre: SurfacePoint,
        radius_m: f64,
        start_rad: f64,
        sweep_rad: f64,
        width_m: f64,
    ) -> Result<Self, ArcError> {
        if !centre.x.is_finite()
            || !centre.y.is_finite()
            || !radius_m.is_finite()
            || !start_rad.is_finite()
            || !sweep_rad.is_finite()
            || !width_m.is_finite()
        {
            return Err(ArcError::NotFinite);
        }
        if width_m <= 0.0 {
            return Err(ArcError::BadWidth);
        }
        if radius_m <= width_m / 2.0 {
            return Err(ArcError::RadiusTooSmall);
        }
        if sweep_rad == 0.0 || sweep_rad.abs() > TAU {
            return Err(ArcError::BadSweep);
        }
        let (start, sweep) = if sweep_rad < 0.0 {
            (start_rad + sweep_rad, -sweep_rad)
        } else {
            (start_rad, sweep_rad)
        };
        Ok(Self {
            centre,
            radius_m,
            start_rad: start,
            sweep_rad: sweep,
            width_m,
        })
    }

    /// True when the band is a full ring.
    pub fn is_full(&self) -> bool {
        self.sweep_rad == TAU
    }

    /// Angle of the band's second end, radians.
    pub fn end_rad(&self) -> f64 {
        self.start_rad + self.sweep_rad
    }

    /// Radius of the inner edge, metres.
    pub fn inner_radius_m(&self) -> f64 {
        self.radius_m - self.width_m / 2.0
    }

    /// Radius of the outer edge, metres.
    pub fn outer_radius_m(&self) -> f64 {
        self.radius_m + self.width_m / 2.0
    }

    /// Whether angle `theta` falls within the band's sweep (closed at both
    /// ends; a full ring contains every angle).
    pub fn contains_angle(&self, theta: f64) -> bool {
        if self.is_full() {
            return true;
        }
        (theta - self.start_rad).rem_euclid(TAU) <= self.sweep_rad
    }

    /// Point on the band's centre line at angle `theta`.
    pub fn centre_point(&self, theta: f64) -> SurfacePoint {
        SurfacePoint::new(
            self.centre.x + self.radius_m * theta.cos(),
            self.centre.y + self.radius_m * theta.sin(),
        )
    }

    /// Point on the inner or outer edge of the band at angle `theta`.
    pub fn edge_point(&self, theta: f64, side: ArcSide) -> SurfacePoint {
        let r = match side {
            ArcSide::Inner => self.inner_radius_m(),
            ArcSide::Outer => self.outer_radius_m(),
        };
        SurfacePoint::new(
            self.centre.x + r * theta.cos(),
            self.centre.y + r * theta.sin(),
        )
    }

    /// Whether surface point `p` lies in the closed band.
    pub fn contains(&self, p: SurfacePoint) -> bool {
        let dx = p.x - self.centre.x;
        let dy = p.y - self.centre.y;
        let r = (dx * dx + dy * dy).sqrt();
        r >= self.inner_radius_m()
            && r <= self.outer_radius_m()
            && self.contains_angle(dy.atan2(dx))
    }

    /// Distance from `p` to the band's centre line: radial error for angles
    /// inside the sweep, otherwise the distance to the nearer end cap.
    pub fn distance_to_centre_line(&self, p: SurfacePoint) -> f64 {
        let dx = p.x - self.centre.x;
        let dy = p.y - self.centre.y;
        if self.contains_angle(dy.atan2(dx)) {
            return ((dx * dx + dy * dy).sqrt() - self.radius_m).abs();
        }
        let a = self.centre_point(self.start_rad);
        let b = self.centre_point(self.end_rad());
        let da = (p.x - a.x) * (p.x - a.x) + (p.y - a.y) * (p.y - a.y);
        let db = (p.x - b.x) * (p.x - b.x) + (p.y - b.y) * (p.y - b.y);
        da.min(db).sqrt()
    }

    /// Axis-aligned bounding box of the whole band: the four end-cap corners
    /// plus, where the sweep reaches one, each axis extreme at the outer
    /// radius.
    pub fn bounds(&self) -> crate::field::FieldExtent {
        let mut xs = Vec::with_capacity(8);
        let mut ys = Vec::with_capacity(8);
        for theta in [self.start_rad, self.end_rad()] {
            for side in [ArcSide::Inner, ArcSide::Outer] {
                let p = self.edge_point(theta, side);
                xs.push(p.x);
                ys.push(p.y);
            }
        }
        for k in 0..4u32 {
            let theta = FRAC_PI_2 * f64::from(k);
            if self.contains_angle(theta) {
                xs.push(self.centre.x + self.outer_radius_m() * theta.cos());
                ys.push(self.centre.y + self.outer_radius_m() * theta.sin());
            }
        }
        // Non-empty by construction (the end caps contribute first).
        let x_min = xs.iter().copied().fold(f64::INFINITY, f64::min);
        let x_max = xs.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let y_min = ys.iter().copied().fold(f64::INFINITY, f64::min);
        let y_max = ys.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        crate::field::FieldExtent {
            x_min_m: x_min,
            x_max_m: x_max,
            y_min_m: y_min,
            y_max_m: y_max,
        }
    }

    /// Arc length of the centre line, metres.
    pub fn length_m(&self) -> f64 {
        self.radius_m * self.sweep_rad
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::SurfacePoint;
    use std::f64::consts::{FRAC_PI_2, PI, TAU};

    fn pt(x: f64, y: f64) -> SurfacePoint {
        SurfacePoint::new(x, y)
    }

    const C: SurfacePoint = SurfacePoint { x: 0.0, y: 0.0 };

    #[test]
    fn full_ring_membership_and_bounds() {
        let band = ArcBand::new(pt(1.0, -2.0), 5.0, 0.3, TAU, 0.4).expect("valid");
        assert!(band.is_full());
        assert_eq!(band.end_rad(), 0.3 + TAU);
        let c = band.centre;
        // On the centre line along all four axes.
        for theta in [0.0, FRAC_PI_2, PI, -FRAC_PI_2] {
            assert!(band.contains(band.centre_point(theta)), "axis {theta}");
        }
        assert!(!band.contains(c), "centre is not painted");
        assert!(!band.contains(pt(c.x + band.outer_radius_m() + 0.1, c.y)));
        // A point in the hole (inside the inner edge) is not painted.
        assert!(!band.contains(pt(c.x - (band.inner_radius_m() - 0.1), c.y)));
        let b = band.bounds();
        let r = band.outer_radius_m();
        assert_eq!(b.x_min_m, c.x - r);
        assert_eq!(b.x_max_m, c.x + r);
        assert_eq!(b.y_min_m, c.y - r);
        assert_eq!(b.y_max_m, c.y + r);
    }

    #[test]
    fn half_circle_upper() {
        // start -PI/2, sweep PI: the right half (through angle 0).
        let band = ArcBand::new(C, 4.0, -FRAC_PI_2, PI, 0.2).expect("valid");
        assert!(!band.is_full());
        assert!(band.contains(pt(4.0, 0.0)));
        assert!(!band.contains(pt(-4.0, 0.0)));
    }

    #[test]
    fn negative_sweep_is_normalised() {
        let a = ArcBand::new(C, 3.0, 1.0, -2.0, 0.5).expect("valid");
        assert_eq!(a.start_rad, -1.0);
        assert_eq!(a.sweep_rad, 2.0);
        let b = ArcBand::new(C, 3.0, -1.0, 2.0, 0.5).expect("valid");
        assert_eq!(a, b);
        // Agreement over a grid.
        for i in 0..41 {
            for j in 0..41 {
                let p = pt(-6.0 + 0.3 * f64::from(i), -6.0 + 0.3 * f64::from(j));
                assert_eq!(a.contains(p), b.contains(p), "grid point {p:?}");
            }
        }
    }

    /// Membership in a straight stripe from `a` to `b` of full width `w`:
    /// distance from the segment's centre line at most `w / 2`.
    fn in_stripe(a: SurfacePoint, b: SurfacePoint, w: f64, p: SurfacePoint) -> bool {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let t = (((p.x - a.x) * dx + (p.y - a.y) * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
        let (cx, cy) = (a.x + t * dx, a.y + t * dy);
        ((p.x - cx).powi(2) + (p.y - cy).powi(2)).sqrt() <= w / 2.0
    }

    #[test]
    fn quarter_arc_crosses_a_stripe() {
        // Quarter ring of radius 5 in the first quadrant, width 0.2, crossed
        // by a vertical stripe on x = 3 (width 0.2). They meet at (3, 4).
        let band = ArcBand::new(C, 5.0, 0.0, FRAC_PI_2, 0.2).expect("valid");
        let (sa, sb, sw) = (pt(3.0, -10.0), pt(3.0, 10.0), 0.2);
        let stripe = |p| in_stripe(sa, sb, sw, p);

        // Inside both: the crossing point.
        let cross = pt(3.0, 4.0);
        assert!(band.contains(cross) && stripe(cross));
        // Inside both, just off both centre lines but within both half widths.
        let near = pt(3.06, 4.0 - 0.06);
        assert!(band.contains(near) && stripe(near));
        // On the arc, outside the stripe.
        let theta: f64 = 0.5;
        let on_arc = pt(5.0 * theta.cos(), 5.0 * theta.sin());
        assert!(band.contains(on_arc) && !stripe(on_arc));
        // On the stripe, off the arc (radius 3, band spans 4.9..5.1).
        let on_stripe = pt(3.0, 0.0);
        assert!(stripe(on_stripe) && !band.contains(on_stripe));
        // On the stripe, past the arc's end (y < 0 is outside the sweep).
        let below = pt(3.0, -4.0);
        assert!(stripe(below) && !band.contains(below));
        // Outside both.
        let out = pt(3.3, 4.6);
        assert!(!band.contains(out) && !stripe(out));
    }

    #[test]
    fn contains_angle_wraps_across_pi() {
        let band = ArcBand::new(C, 2.0, 3.0, 1.0, 0.2).expect("valid");
        assert!(band.contains_angle(-3.0));
        assert!(band.contains_angle(3.5 - TAU));
        assert!(!band.contains_angle(2.9));
    }

    #[test]
    fn bounds_of_small_arc_avoid_axis_extremes() {
        let band = ArcBand::new(C, 6.0, 0.2, 0.3, 0.4).expect("valid");
        let mut xs = Vec::new();
        let mut ys = Vec::new();
        for theta in [band.start_rad, band.end_rad()] {
            for side in [ArcSide::Inner, ArcSide::Outer] {
                let p = band.edge_point(theta, side);
                xs.push(p.x);
                ys.push(p.y);
            }
        }
        let b = band.bounds();
        assert_eq!(b.x_min_m, xs.iter().copied().fold(f64::INFINITY, f64::min));
        assert_eq!(
            b.x_max_m,
            xs.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        );
        assert_eq!(b.y_min_m, ys.iter().copied().fold(f64::INFINITY, f64::min));
        assert_eq!(
            b.y_max_m,
            ys.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        );
    }

    #[test]
    fn distance_to_centre_line_inside_and_beyond_end() {
        let band = ArcBand::new(C, 5.0, 0.0, FRAC_PI_2, 0.2).expect("valid");
        // Inside the sweep: radial error |‖p−c‖ − radius|.
        let p = pt(5.3, 0.1);
        let want = p.x.hypot(p.y) - band.radius_m;
        assert!((band.distance_to_centre_line(p) - want).abs() < 1e-9);
        // Beyond the end at angle PI/2 (atan2 > PI/2): distance to that end cap.
        let end = band.centre_point(FRAC_PI_2);
        let p = pt(end.x - 0.5, end.y);
        assert!((band.distance_to_centre_line(p) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn every_rejection_case() {
        assert_eq!(
            ArcBand::new(pt(f64::NAN, 0.0), 5.0, 0.0, 1.0, 0.2),
            Err(ArcError::NotFinite)
        );
        assert_eq!(ArcBand::new(C, 5.0, 0.0, 1.0, 0.0), Err(ArcError::BadWidth));
        assert_eq!(
            ArcBand::new(C, 1.0, 0.0, 1.0, 2.0),
            Err(ArcError::RadiusTooSmall)
        );
        assert_eq!(ArcBand::new(C, 5.0, 0.0, 0.0, 0.2), Err(ArcError::BadSweep));
        assert_eq!(ArcBand::new(C, 5.0, 0.0, 7.0, 0.2), Err(ArcError::BadSweep));
    }
}
