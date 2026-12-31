//! Unit tests for the surface models and ray intersection (SPEC §4.2, §4.7).

use super::*;
use crate::geometry::FieldVector;

fn ray(o: [f64; 3], d: [f64; 3]) -> FieldRay {
    FieldRay {
        origin: FieldPoint::new(o[0], o[1], o[2]),
        direction: FieldVector::new(d[0], d[1], d[2]).normalised().unwrap(),
    }
}

fn crown(c: f64, w: f64) -> CrownProfile {
    CrownProfile {
        crown_height_m: c,
        half_width_m: w,
    }
}

const EXTENT_T: FieldExtent = FieldExtent {
    x_min_m: -60.0,
    x_max_m: 60.0,
    y_min_m: -30.0,
    y_max_m: 30.0,
};

fn venue(surface: SurfaceModel) -> FieldModel {
    FieldModel {
        sport: "test".into(),
        venue_revision: 1,
        extent: EXTENT_T,
        surface,
        markings: vec![],
        planes: Vec::new(),
        plane_markings: Vec::new(),
    }
}

/// A grid sampling `f` on a regular lattice.
fn grid(
    f: impl Fn(f64, f64) -> f64,
    origin: (f64, f64),
    spacing: f64,
    nx: u32,
    ny: u32,
) -> SurveyGrid {
    let mut heights_m = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            heights_m.push(f(
                origin.0 + spacing * f64::from(i),
                origin.1 + spacing * f64::from(j),
            ));
        }
    }
    SurveyGrid {
        origin: SurfacePoint::new(origin.0, origin.1),
        spacing_x_m: spacing,
        spacing_y_m: spacing,
        nodes_x: nx,
        nodes_y: ny,
        heights_m,
    }
}

#[test]
fn flat_is_zero_everywhere() {
    let s = SurfaceModel::Flat;
    assert_eq!(s.height_m(SurfacePoint::new(123.0, -45.0)), 0.0);
    assert_eq!(s.slope_bound(), 0.0);
    assert_eq!(
        s.point(SurfacePoint::new(1.0, 2.0)),
        FieldPoint::new(1.0, 2.0, 0.0)
    );
}

#[test]
fn crown_formula() {
    let s = SurfaceModel::Crown(crown(0.45, 25.0));
    assert_eq!(s.height_m(SurfacePoint::new(0.0, 0.0)), 0.0);
    assert!((s.height_m(SurfacePoint::new(10.0, 25.0)) + 0.45).abs() < 1e-15);
    assert!((s.height_m(SurfacePoint::new(-40.0, -25.0)) + 0.45).abs() < 1e-15);
    assert!((s.height_m(SurfacePoint::new(3.0, 12.5)) + 0.45 / 4.0).abs() < 1e-15);
    // Constant along x.
    assert_eq!(
        s.height_m(SurfacePoint::new(-50.0, 7.0)),
        s.height_m(SurfacePoint::new(50.0, 7.0))
    );
    // A zero crown is the flat field.
    assert_eq!(
        SurfaceModel::Crown(crown(0.0, 25.0)).height_m(SurfacePoint::new(1.0, 20.0)),
        0.0
    );
}

#[test]
fn grid_is_bilinear_and_clamped_to_its_nodes() {
    // Heights 0, 1 / 2, 3 on a 2 x 2 grid of 10 m.
    let g = SurveyGrid {
        origin: SurfacePoint::new(-5.0, -5.0),
        spacing_x_m: 10.0,
        spacing_y_m: 10.0,
        nodes_x: 2,
        nodes_y: 2,
        heights_m: vec![0.0, 1.0, 2.0, 3.0],
    };
    assert_eq!(g.check(), Ok(()));
    let h = |x, y| g.height(SurfacePoint::new(x, y));
    assert_eq!(h(-5.0, -5.0), 0.0);
    assert_eq!(h(5.0, -5.0), 1.0);
    assert_eq!(h(-5.0, 5.0), 2.0);
    assert_eq!(h(5.0, 5.0), 3.0);
    assert!((h(0.0, 0.0) - 1.5).abs() < 1e-15);
    assert!((h(0.0, -5.0) - 0.5).abs() < 1e-15);
    // Outside: the nearest edge point.
    assert_eq!(h(100.0, 5.0), 3.0);
    assert!((h(0.0, -100.0) - 0.5).abs() < 1e-15);
    assert_eq!(
        g.extent(),
        FieldExtent {
            x_min_m: -5.0,
            x_max_m: 5.0,
            y_min_m: -5.0,
            y_max_m: 5.0
        }
    );
    assert!((g.slope_bound() - (0.1_f64).hypot(0.2)).abs() < 1e-15);
}

#[test]
fn grid_reproduces_a_plane_exactly() {
    let plane = |x: f64, y: f64| 0.01 * x - 0.02 * y + 0.1;
    let g = grid(plane, (-60.0, -30.0), 5.0, 25, 13);
    for (x, y) in [(0.0, 0.0), (12.3, -7.7), (-59.0, 29.0), (33.3, 1.1)] {
        let h = g.height(SurfacePoint::new(x, y));
        assert!((h - plane(x, y)).abs() < 1e-14, "{x} {y}");
    }
    assert!((g.slope_bound() - 0.01_f64.hypot(0.02)).abs() < 1e-14);
}

#[test]
fn malformed_models_are_reported_and_never_panic() {
    let mut g = grid(|_, _| 0.0, (0.0, 0.0), 1.0, 3, 3);
    g.heights_m.pop();
    assert_eq!(
        g.check(),
        Err(SurfaceError::BadGridLength {
            expected: 9,
            found: 8
        })
    );
    assert!(g.height(SurfacePoint::new(0.5, 0.5)).is_nan());
    let s = SurfaceModel::Grid(g);
    assert!(
        s.intersect(&ray([0.0, 0.0, 10.0], [0.0, 0.0, -1.0]))
            .is_none()
    );

    let mut g = grid(|_, _| 0.0, (0.0, 0.0), 1.0, 3, 3);
    g.nodes_x = 1;
    assert_eq!(g.check(), Err(SurfaceError::BadGridShape));
    let mut g = grid(|_, _| 0.0, (0.0, 0.0), 1.0, 3, 3);
    g.spacing_y_m = 0.0;
    assert_eq!(g.check(), Err(SurfaceError::BadGridShape));
    let mut g = grid(|_, _| 0.0, (0.0, 0.0), 1.0, 3, 3);
    g.heights_m[4] = f64::NAN;
    assert_eq!(g.check(), Err(SurfaceError::BadGridHeight(4)));
    assert_eq!(g.slope_bound(), f64::INFINITY);

    let bad = SurfaceModel::Crown(crown(-0.1, 25.0));
    assert_eq!(bad.check(), Err(SurfaceError::BadCrown));
    assert!(bad.height_m(SurfacePoint::new(0.0, 1.0)).is_nan());
    assert!(
        bad.intersect(&ray([0.0, -50.0, 10.0], [0.0, 1.0, -0.2]))
            .is_none()
    );
    assert_eq!(
        SurfaceModel::Crown(crown(0.0, 0.0)).check(),
        Err(SurfaceError::BadCrown)
    );

    let mut v = venue(SurfaceModel::Flat);
    v.extent.x_max_m = v.extent.x_min_m;
    assert_eq!(v.extent.check(), Err(SurfaceError::BadExtent));
    assert!(v.height_m(SurfacePoint::new(0.0, 0.0)).is_nan());
    assert!(
        v.intersect(&ray([0.0, 0.0, 10.0], [0.0, 0.0, -1.0]))
            .is_none()
    );
    assert!(!SurfaceError::BadExtent.to_string().is_empty());
}

#[test]
fn flat_intersection_is_exact() {
    let s = SurfaceModel::Flat;
    let p = s
        .intersect(&ray([0.0, -50.0, 10.0], [0.0, 50.0, -10.0]))
        .unwrap();
    assert!(p.distance(FieldPoint::new(0.0, 0.0, 0.0)) < 1e-12);
    // Parallel, upward, and from below.
    assert!(
        s.intersect(&ray([0.0, 0.0, 10.0], [1.0, 0.0, 0.0]))
            .is_none()
    );
    assert!(
        s.intersect(&ray([0.0, 0.0, 10.0], [0.0, 0.1, 1.0]))
            .is_none()
    );
    assert!(
        s.intersect(&ray([0.0, 0.0, -1.0], [0.0, 0.0, -1.0]))
            .is_none()
    );
    // Too far away.
    assert!(
        s.intersect(&ray([0.0, 0.0, 1.0], [1.0, 0.0, -1e-5]))
            .is_none()
    );
    // On the surface already.
    let p = s
        .intersect(&ray([3.0, 4.0, 0.0], [0.0, 0.0, -1.0]))
        .unwrap();
    assert_eq!(p, FieldPoint::new(3.0, 4.0, 0.0));
}

#[test]
fn crown_closed_form_lies_on_the_surface_and_is_the_first_hit() {
    let s = SurfaceModel::Crown(crown(0.5, 25.0));
    for (o, d) in [
        ([0.0, -60.0, 15.0], [0.1, 1.0, -0.25]),
        ([10.0, -40.0, 5.0], [0.0, 1.0, -0.15]),
        ([0.0, 0.0, 20.0], [0.0, 0.0, -1.0]),
        ([-5.0, 50.0, 12.0], [0.2, -1.0, -0.3]),
    ] {
        let r = ray(o, d);
        let p = s.intersect(&r).unwrap();
        assert!((p.z - s.height_m(p.surface_point())).abs() < 1e-15);
        // On the ray.
        let t = p.minus(r.origin).dot(r.direction);
        assert!(r.at(t).distance(p) < 1e-9);
        // Nothing earlier: the ray is above the surface before the hit.
        for k in 1..100 {
            let q = r.at(t * f64::from(k) / 100.0);
            assert!(q.z >= s.height_m(q.surface_point()) - 1e-12);
        }
    }
}

#[test]
fn march_agrees_with_the_closed_forms() {
    // Inside the extent a venue crown equals the bare crown, and the venue
    // uses the generic march.
    let c = crown(0.45, 25.0);
    let bare = SurfaceModel::Crown(c);
    let v = venue(SurfaceModel::Crown(c));
    // Grids of a plane: the march against the plane's closed form.
    let plane = |x: f64, y: f64| 0.005 * x + 0.01 * y - 0.05;
    let gv = venue(SurfaceModel::Grid(grid(plane, (-60.0, -30.0), 5.0, 25, 13)));
    for (o, d) in [
        ([0.0, -60.0, 15.0], [0.1, 1.0, -0.25]),
        ([10.0, -45.0, 6.0], [-0.2, 1.0, -0.15]),
        ([-30.0, -50.0, 30.0], [0.3, 1.0, -0.6]),
    ] {
        let r = ray(o, d);
        let a = bare.intersect(&r).unwrap();
        let b = v.intersect(&r).unwrap();
        assert!(EXTENT_T.contains(a.surface_point()));
        assert!(a.distance(b) < 1e-9, "{a:?} {b:?}");

        let g = gv.intersect(&r).unwrap();
        // Plane: o.z + t d.z = a x + b y + c, solved directly.
        let (dd, oo) = (r.direction, r.origin);
        let t = (0.005 * oo.x + 0.01 * oo.y - 0.05 - oo.z) / (dd.z - 0.005 * dd.x - 0.01 * dd.y);
        assert!(g.distance(r.at(t)) < 1e-9, "{g:?}");
    }
}

#[test]
fn venue_surface_is_clamped_outside_the_extent() {
    let c = crown(0.5, 25.0);
    let v = venue(SurfaceModel::Crown(c));
    let edge = SurfaceModel::Crown(c).height_m(SurfacePoint::new(0.0, 30.0));
    assert_eq!(v.height_m(SurfacePoint::new(0.0, 45.0)), edge);
    assert_eq!(v.height_m(SurfacePoint::new(200.0, -45.0)), edge);
    assert!((v.slope_bound() - 2.0 * 0.5 * 30.0 / 625.0).abs() < 1e-15);
    // A ray coming down outside the extent lands on the clamped plateau.
    let p = v
        .intersect(&ray([0.0, -80.0, 5.0], [0.0, 0.2, -1.0]))
        .unwrap();
    assert!(!EXTENT_T.contains(p.surface_point()));
    assert!((p.z - edge).abs() < 1e-12);
    // The bare crown keeps falling there.
    let q = SurfaceModel::Crown(c)
        .intersect(&ray([0.0, -80.0, 5.0], [0.0, 0.2, -1.0]))
        .unwrap();
    assert!(q.z < edge);
}

#[test]
fn extent_helpers() {
    assert_eq!(EXTENT_T.check(), Ok(()));
    assert_eq!(
        EXTENT_T.clamp(SurfacePoint::new(100.0, -100.0)),
        SurfacePoint::new(60.0, -30.0)
    );
    assert!(EXTENT_T.contains(SurfacePoint::new(0.0, 0.0)));
    assert!(!EXTENT_T.contains(SurfacePoint::new(0.0, 31.0)));
    let bad = FieldExtent {
        x_min_m: f64::NAN,
        ..EXTENT_T
    };
    assert_eq!(bad.check(), Err(SurfaceError::BadExtent));
}

#[test]
fn first_root_picks_the_smallest_non_negative() {
    assert_eq!(first_root(0.0, -2.0, 4.0), Some(2.0));
    assert_eq!(first_root(0.0, 2.0, 4.0), None);
    // (t - 1)(t - 3) = t^2 - 4t + 3.
    assert!((first_root(1.0, -4.0, 3.0).unwrap() - 1.0).abs() < 1e-15);
    assert_eq!(first_root(1.0, 0.0, 1.0), None);
    assert_eq!(first_root(1.0, -4.0, 0.0), Some(0.0));
    assert_eq!(first_root(1.0, -4.0, -1.0), None);
    assert_eq!(first_root(f64::NAN, 1.0, 1.0), None);
}
