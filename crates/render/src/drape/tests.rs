use super::*;
use notele_core::CameraId;
use notele_core::camera::{CameraMount, CameraPose, MountAttitude, Ptz, RadialDistortion};
use notele_core::conformance::{SplitMix64, random_camera};
use notele_core::field::{CrownProfile, FieldExtent, FieldModel, SurfaceModel, SurveyGrid};
use notele_core::geometry::{ImageSize, NormalisedPoint};
use std::f64::consts::FRAC_PI_2;

/// A level camera at `centre` looking at `target`.
pub(crate) fn aim(centre: FieldPoint, target: FieldPoint, focal_px: f64, k1: f64) -> CameraModel {
    let v = target.minus(centre).to_array();
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let distortion = RadialDistortion { k1, k2: 0.0 };
    CameraModel {
        mount: CameraMount {
            camera: CameraId("test".into()),
            rotation_centre: centre,
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: distortion.conditioned_radius().min(3.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: v[0].atan2(v[1]),
                tilt_rad: (-v[2] / len).asin(),
                focal_px,
            },
            distortion,
        },
    }
}

fn field(x: f64, y: f64) -> Anchor {
    Anchor::Field {
        surface: notele_core::field::SurfaceRef::Ground,
        origin: SurfacePoint::new(x, y),
        heading_rad: 0.0,
    }
}

fn stripe(x: f64, width_m: f64) -> Shape {
    Shape::Stripe {
        a: SurfacePoint::new(x, -30.0),
        b: SurfacePoint::new(x, 30.0),
        width_m,
    }
}

fn venue(surface: SurfaceModel) -> FieldModel {
    FieldModel {
        plane_markings: Vec::new(),
        planes: Vec::new(),
        sport: "test".into(),
        venue_revision: 0,
        extent: FieldExtent {
            x_min_m: -70.0,
            x_max_m: 70.0,
            y_min_m: -40.0,
            y_max_m: 40.0,
        },
        surface,
        markings: Vec::new(),
    }
}

fn grid(rng: &mut SplitMix64) -> SurveyGrid {
    let (nx, ny, sp) = (36u32, 21u32, 4.0);
    let crown = SurfaceModel::Crown(CrownProfile {
        crown_height_m: 0.4,
        half_width_m: 30.0,
    });
    let mut heights_m = Vec::new();
    for j in 0..ny {
        for i in 0..nx {
            let p = SurfacePoint::new(-70.0 + sp * f64::from(i), -40.0 + sp * f64::from(j));
            heights_m.push(crown.height_m(p) + rng.range(-0.03, 0.03));
        }
    }
    SurveyGrid {
        origin: SurfacePoint::new(-70.0, -40.0),
        spacing_x_m: sp,
        spacing_y_m: sp,
        nodes_x: nx,
        nodes_y: ny,
        heights_m,
    }
}

#[test]
fn stripe_outline_is_its_rectangle() {
    let o = outline(&field(10.0, 0.0), &stripe(0.0, 2.0)).unwrap();
    assert_eq!(o.len(), 4);
    let want = [(11.0, -30.0), (11.0, 30.0), (9.0, 30.0), (9.0, -30.0)];
    for (p, w) in o.iter().zip(want) {
        assert!(
            (p.x - w.0).abs() < 1e-12 && (p.y - w.1).abs() < 1e-12,
            "{p:?} vs {w:?}"
        );
    }
    // Counter-clockwise from above.
    let area: f64 = (0..4)
        .map(|i| {
            let (a, b) = (o[i], o[(i + 1) % 4]);
            a.x * b.y - b.x * a.y
        })
        .sum();
    assert!(area > 0.0);
}

#[test]
fn anchor_heading_rotates_about_origin() {
    let anchor = Anchor::Field {
        surface: notele_core::field::SurfaceRef::Ground,
        origin: SurfacePoint::new(5.0, 1.0),
        heading_rad: std::f64::consts::FRAC_PI_2,
    };
    let area = Shape::Area {
        vertices: vec![
            SurfacePoint::new(0.0, 0.0),
            SurfacePoint::new(2.0, 0.0),
            SurfacePoint::new(0.0, 1.0),
        ],
        image: None,
    };
    let o = outline(&anchor, &area).unwrap();
    assert!((o[1].x - 5.0).abs() < 1e-12 && (o[1].y - 3.0).abs() < 1e-12);
    assert!((o[2].x - 4.0).abs() < 1e-12 && (o[2].y - 1.0).abs() < 1e-12);
}

#[test]
fn bad_shapes_are_errors() {
    let screen = Anchor::Screen {
        origin: notele_core::scene::ScreenPoint { x: 0.0, y: 0.0 },
    };
    assert_eq!(
        outline(&screen, &stripe(0.0, 1.0)),
        Err(ShapeError::AnchorNotDrawn)
    );
    assert_eq!(
        outline(&field(0.0, 0.0), &stripe(0.0, 0.0)),
        Err(ShapeError::BadWidth)
    );
    assert_eq!(
        outline(&field(0.0, 0.0), &stripe(0.0, f64::NAN)),
        Err(ShapeError::NotFinite)
    );
    let zero = Shape::Stripe {
        a: SurfacePoint::new(1.0, 1.0),
        b: SurfacePoint::new(1.0, 1.0),
        width_m: 1.0,
    };
    assert_eq!(
        outline(&field(0.0, 0.0), &zero),
        Err(ShapeError::ZeroLengthStripe)
    );
    let two = Shape::Area {
        vertices: vec![SurfacePoint::new(0.0, 0.0), SurfacePoint::new(1.0, 0.0)],
        image: None,
    };
    assert_eq!(
        outline(&field(0.0, 0.0), &two),
        Err(ShapeError::TooFewVertices)
    );
}

#[test]
fn view_region_contains_the_raster_with_margin() {
    let cam = aim(
        FieldPoint::new(0.0, -60.0, 20.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        2000.0,
        -0.1,
    );
    let r = ViewRegion::for_frame(&cam).unwrap();
    assert_eq!(r.margin_px, 64.0);
    let inside_hull = |n: NormalisedPoint| {
        (0..r.hull.len())
            .all(|i| cross(r.hull[i], r.hull[(i + 1) % r.hull.len()], [n.x, n.y]) >= 0.0)
    };
    for c in cam.raster.corners() {
        assert!(inside_hull(cam.undistort(c).unwrap()));
    }
    // A lens valid only well inside the raster has no region.
    let mut narrow = cam.clone();
    narrow.max_valid_radius = 0.1;
    assert!(ViewRegion::for_frame(&narrow).is_none());
}

#[test]
fn stripe_in_view_is_all_outline_and_within_tolerance() {
    let cam = aim(
        FieldPoint::new(0.0, -12.0, 4.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        1200.0,
        -0.12,
    );
    let r = ViewRegion::for_frame(&cam).unwrap();
    let across = Shape::Stripe {
        a: SurfacePoint::new(-5.0, -4.0),
        b: SurfacePoint::new(5.0, -4.0),
        width_m: 0.5,
    };
    let xy = outline(&field(0.0, 0.0), &across).unwrap();
    let d = drape(&cam, &SurfaceModel::Flat, &r, &xy).unwrap();
    assert!(!d.is_empty());
    assert!(d.kinds.iter().all(|k| *k == EdgeKind::Outline));
    assert!(d.curves.iter().all(|c| *c == EdgeCurve::Line));
    assert_eq!((d.stats.depth_capped, d.stats.unprojectable), (0, 0));
    assert!(d.stats.chord_max_px > 0.0 && d.stats.chord_max_px <= TESSELLATION_TOLERANCE_PX);
    let (worst, skipped) = chord_error(&cam, &SurfaceModel::Flat, &d, 15);
    assert_eq!(skipped, 0);
    assert!(worst <= TESSELLATION_LIMIT_PX, "chord error {worst}");
    // Distortion bends the long edges, so they were refined beyond the
    // metre pre-subdivision.
    assert!(d.rel.len() > 2 * 10 + 2, "{} vertices", d.rel.len());
}

#[test]
fn clipped_edges_stay_off_the_raster() {
    // Tight zoom: the stripe runs far beyond the raster at both ends.
    let cam = aim(
        FieldPoint::new(0.0, -60.0, 20.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        20_000.0,
        -0.2,
    );
    let r = ViewRegion::for_frame(&cam).unwrap();
    let xy = outline(&field(0.0, 0.0), &stripe(0.0, 0.5)).unwrap();
    let d = drape(&cam, &SurfaceModel::Flat, &r, &xy).unwrap();
    assert!(d.kinds.contains(&EdgeKind::Clip));
    let (w, h) = (1920.0, 1080.0);
    let off = |p: ImagePoint, m: f64| p.u <= -m || p.v <= -m || p.u >= w + m || p.v >= h + m;
    let n = d.rel.len();
    for i in 0..n {
        if d.kinds[i] == EdgeKind::Clip {
            let (a, b) = (d.image[i], d.image[(i + 1) % n]);
            assert!(
                off(a, r.margin_px - 1.0) && off(b, r.margin_px - 1.0),
                "{a:?} {b:?}"
            );
        }
    }
}

#[test]
fn stripe_through_the_camera_position_is_clipped_at_the_near_plane() {
    // The stripe passes under the camera, half of it behind.
    let cam = aim(
        FieldPoint::new(0.0, 0.0, 10.0),
        FieldPoint::new(0.0, 30.0, 0.0),
        1500.0,
        0.0,
    );
    let r = ViewRegion::for_frame(&cam).unwrap();
    let xy = outline(&field(0.0, 0.0), &stripe(0.0, 1.0)).unwrap();
    let d = drape(&cam, &SurfaceModel::Flat, &r, &xy).unwrap();
    assert!(!d.is_empty());
    assert!(d.kinds.contains(&EdgeKind::Clip));
    for (rel, img) in d.rel.iter().zip(&d.image) {
        let c = cam.rotation().apply(*rel);
        assert!(c[2] > NEAR_M * 0.999);
        assert!(img.u.is_finite() && img.v.is_finite());
    }
}

#[test]
fn area_around_the_whole_view_becomes_the_view_region() {
    let cam = aim(
        FieldPoint::new(0.0, -60.0, 20.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        8000.0,
        -0.1,
    );
    let r = ViewRegion::for_frame(&cam).unwrap();
    let big = Shape::Area {
        vertices: vec![
            SurfacePoint::new(-50.0, -20.0),
            SurfacePoint::new(50.0, -20.0),
            SurfacePoint::new(50.0, 30.0),
            SurfacePoint::new(-50.0, 30.0),
        ],
        image: None,
    };
    let xy = outline(&field(0.0, 0.0), &big).unwrap();
    let d = drape(&cam, &SurfaceModel::Flat, &r, &xy).unwrap();
    assert!(!d.is_empty());
    assert!(d.kinds.iter().all(|k| *k == EdgeKind::Clip));
}

#[test]
fn graphic_out_of_view_is_empty() {
    let cam = aim(
        FieldPoint::new(0.0, -60.0, 20.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        8000.0,
        0.0,
    );
    let r = ViewRegion::for_frame(&cam).unwrap();
    let xy = outline(&field(40.0, 0.0), &stripe(0.0, 1.0)).unwrap();
    assert!(
        drape(&cam, &SurfaceModel::Flat, &r, &xy)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn tessellation_meets_spec_bound_over_random_poses_and_surfaces() {
    let mut rng = SplitMix64::new(11);
    let mut worst = 0.0_f64;
    let mut outlines = 0;
    for i in 0..300 {
        let cam = random_camera(&mut rng);
        let surface: Box<dyn Surface> = match i % 3 {
            0 => Box::new(SurfaceModel::Flat),
            1 => Box::new(SurfaceModel::Crown(CrownProfile {
                crown_height_m: rng.range(0.0, 0.6),
                half_width_m: rng.range(24.0, 35.0),
            })),
            _ => Box::new(venue(SurfaceModel::Grid(grid(&mut rng)))),
        };
        let Some(r) = ViewRegion::for_frame(&cam) else {
            continue;
        };
        let Some(c) = cam
            .pixel_ray(ImagePoint::new(960.0, 540.0))
            .and_then(|ray| surface.intersect(&ray))
        else {
            continue;
        };
        for shape in [
            stripe(0.0, rng.range(0.1, 1.0)),
            Shape::Area {
                vertices: vec![
                    SurfacePoint::new(-6.0, -4.0),
                    SurfacePoint::new(7.0, -3.0),
                    SurfacePoint::new(0.0, 8.0),
                ],
                image: None,
            },
        ] {
            let xy = outline(&field(c.x, c.y), &shape).unwrap();
            let d = drape(&cam, surface.as_ref(), &r, &xy).unwrap();
            if d.is_empty() {
                continue;
            }
            outlines += 1;
            assert_eq!(
                (d.stats.depth_capped, d.stats.unprojectable),
                (0, 0),
                "pose {i}"
            );
            assert!(
                d.stats.chord_max_px <= TESSELLATION_TOLERANCE_PX,
                "pose {i}"
            );
            let (e, _) = chord_error(&cam, surface.as_ref(), &d, 7);
            worst = worst.max(e);
        }
    }
    assert!(outlines > 300, "{outlines} outlines");
    assert!(worst <= TESSELLATION_LIMIT_PX, "chord error {worst} px");
}

// ---- arcs (card M2-08) -------------------------------------------------------

fn arc(centre: (f64, f64), radius_m: f64, start_rad: f64, sweep_rad: f64, width_m: f64) -> Shape {
    Shape::Arc {
        centre: SurfacePoint::new(centre.0, centre.1),
        radius_m,
        start_rad,
        sweep_rad,
        width_m,
    }
}

/// The pre-subdivision count of one arc edge (shape_outline's rule).
fn expected_pieces(sweep: f64, r: f64) -> usize {
    let step = (PI / 16.0).min((8.0 * ARC_PRESUBDIVIDE_SAGITTA_M / r).sqrt());
    (sweep * r / PRESUBDIVIDE_M)
        .ceil()
        .max((sweep / step).ceil())
        .max(1.0) as usize
}

fn signed_area(xy: &[SurfacePoint]) -> f64 {
    let n = xy.len();
    0.5 * (0..n)
        .map(|i| {
            let (a, b) = (xy[i], xy[(i + 1) % n]);
            a.x * b.y - b.x * a.y
        })
        .sum::<f64>()
}

/// Every vertex that ends an arc edge lies on that edge's circle.
fn assert_arc_vertices_on_circles(xy: &[SurfacePoint], curves: &[EdgeCurve], tol: f64) {
    let n = xy.len();
    for i in 0..n {
        if let EdgeCurve::Arc { centre, radius_m } = curves[i] {
            for p in [xy[i], xy[(i + 1) % n]] {
                let r = p.distance(centre);
                assert!(
                    (r - radius_m).abs() <= tol,
                    "vertex {p:?}: r {r} vs {radius_m}"
                );
            }
        }
    }
}

#[test]
fn partial_arc_outline_is_an_annular_sector() {
    let (r, w, start, sweep) = (6.0, 0.4, 0.3, 2.0);
    let o = shape_outline(&field(0.0, 0.0), &arc((1.0, -2.0), r, start, sweep, w)).unwrap();
    let (r_out, r_in) = (r + w / 2.0, r - w / 2.0);
    let (n_out, n_in) = (expected_pieces(sweep, r_out), expected_pieces(sweep, r_in));
    assert_eq!(o.xy.len(), n_out + n_in + 2);
    assert_eq!(o.curves.len(), o.xy.len());
    assert_eq!(o.kinds.len(), o.xy.len());
    assert!(o.kinds.iter().all(|k| *k == EdgeKind::Outline));
    let c = SurfacePoint::new(1.0, -2.0);
    let is_arc = |e: &EdgeCurve, want: f64| matches!(e, EdgeCurve::Arc { centre, radius_m } if *centre == c && *radius_m == want);
    assert!(o.curves[..n_out].iter().all(|e| is_arc(e, r_out)));
    assert_eq!(o.curves[n_out], EdgeCurve::Line);
    assert!(
        o.curves[n_out + 1..n_out + 1 + n_in]
            .iter()
            .all(|e| is_arc(e, r_in))
    );
    assert_eq!(o.curves[n_out + 1 + n_in], EdgeCurve::Line);
    assert_arc_vertices_on_circles(&o.xy, &o.curves, 1e-9);
    // Counter-clockwise, with the area of the sector.
    let area = signed_area(&o.xy);
    let want = 0.5 * sweep * (r_out * r_out - r_in * r_in);
    assert!(
        area > 0.0 && (area - want).abs() < 1e-3 * want,
        "{area} vs {want}"
    );
    // Ends: outer at start, outer at end, then inner at end, inner at start.
    let at =
        |rad: f64, theta: f64| SurfacePoint::new(c.x + rad * theta.cos(), c.y + rad * theta.sin());
    let close = |p: SurfacePoint, q: SurfacePoint| p.distance(q) < 1e-12;
    assert!(close(o.xy[0], at(r_out, start)));
    assert!(close(o.xy[n_out], at(r_out, start + sweep)));
    assert!(close(o.xy[n_out + 1], at(r_in, start + sweep)));
    assert!(close(o.xy[n_out + 1 + n_in], at(r_in, start)));
    // The polygon view refuses it.
    assert_eq!(
        outline(&field(0.0, 0.0), &arc((1.0, -2.0), r, start, sweep, w)),
        Err(ShapeError::Curved)
    );
}

#[test]
fn full_ring_outline_is_a_keyhole_with_two_seams() {
    let (r, w, start) = (3.0, 0.1, 0.0);
    let o = shape_outline(&field(0.0, 0.0), &arc((0.0, 0.0), r, start, TAU, w)).unwrap();
    let (r_out, r_in) = (r + w / 2.0, r - w / 2.0);
    let (n_out, n_in) = (expected_pieces(TAU, r_out), expected_pieces(TAU, r_in));
    assert_eq!(o.xy.len(), n_out + n_in + 2);
    let seams: Vec<usize> = (0..o.kinds.len())
        .filter(|i| o.kinds[*i] == EdgeKind::Seam)
        .collect();
    assert_eq!(seams, vec![n_out, n_out + 1 + n_in]);
    assert!(o.kinds.iter().filter(|k| **k == EdgeKind::Outline).count() == n_out + n_in);
    // The outer loop closes on itself and the two seams coincide.
    assert!(o.xy[0].distance(o.xy[n_out]) < 1e-12);
    assert!(o.xy[n_out + 1].distance(o.xy[n_out + 1 + n_in]) < 1e-12);
    assert_arc_vertices_on_circles(&o.xy, &o.curves, 1e-9);
    let area = signed_area(&o.xy);
    let want = PI * (r_out * r_out - r_in * r_in);
    assert!(
        area > 0.0 && (area - want).abs() < 1e-3 * want,
        "{area} vs {want}"
    );
    // A negative full sweep is the same ring.
    let neg = shape_outline(&field(0.0, 0.0), &arc((0.0, 0.0), r, start, -TAU, w)).unwrap();
    assert_eq!(neg.xy.len(), o.xy.len());
    assert_eq!(neg.kinds, o.kinds);
}

#[test]
fn negative_sweep_gives_the_same_outline() {
    let a = shape_outline(&field(2.0, 1.0), &arc((0.5, 0.0), 4.0, 1.0, -2.0, 0.3)).unwrap();
    let b = shape_outline(&field(2.0, 1.0), &arc((0.5, 0.0), 4.0, -1.0, 2.0, 0.3)).unwrap();
    assert_eq!(a, b);
}

#[test]
fn arc_through_a_rotated_anchor_lands_where_the_maths_says() {
    let anchor = Anchor::Field {
        surface: notele_core::field::SurfaceRef::Ground,
        origin: SurfacePoint::new(5.0, 1.0),
        heading_rad: std::f64::consts::FRAC_PI_2,
    };
    let shape = arc((2.0, 0.0), 1.0, 0.0, std::f64::consts::FRAC_PI_2, 0.2);
    let band = placed_arc(&anchor, &shape).unwrap().unwrap();
    assert!(band.centre.distance(SurfacePoint::new(5.0, 3.0)) < 1e-12);
    assert!((band.start_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-12);
    let o = shape_outline(&anchor, &shape).unwrap();
    // First outer vertex: local (2 + 1.1, 0) -> field (5, 3 + 1.1).
    assert!(o.xy[0].distance(SurfacePoint::new(5.0, 4.1)).abs() < 1e-12);
    // Last outer vertex at the end angle π: local (2 - 0, 1.1) -> (5 - 1.1, 3).
    let n_out = expected_pieces(std::f64::consts::FRAC_PI_2, 1.1);
    assert!(o.xy[n_out].distance(SurfacePoint::new(3.9, 3.0)).abs() < 1e-12);
    assert!(matches!(
        o.curves[0],
        EdgeCurve::Arc { centre, radius_m } if centre.distance(SurfacePoint::new(5.0, 3.0)) < 1e-12 && radius_m == 1.1
    ));
    assert_eq!(placed_arc(&anchor, &stripe(0.0, 1.0)), Ok(None));
}

#[test]
fn bad_arcs_are_errors() {
    let f = field(0.0, 0.0);
    assert_eq!(
        shape_outline(&f, &arc((0.0, 0.0), 2.0, 0.0, 1.0, 0.0)),
        Err(ShapeError::BadWidth)
    );
    assert_eq!(
        shape_outline(&f, &arc((0.0, 0.0), 0.4, 0.0, 1.0, 1.0)),
        Err(ShapeError::RadiusTooSmall)
    );
    assert_eq!(
        shape_outline(&f, &arc((0.0, 0.0), 2.0, 0.0, 0.0, 0.2)),
        Err(ShapeError::BadSweep)
    );
    assert_eq!(
        shape_outline(&f, &arc((0.0, 0.0), 2.0, 0.0, 7.0, 0.2)),
        Err(ShapeError::BadSweep)
    );
    assert_eq!(
        shape_outline(&f, &arc((f64::NAN, 0.0), 2.0, 0.0, 1.0, 0.2)),
        Err(ShapeError::NotFinite)
    );
    assert_eq!(
        shape_outline(&f, &arc((0.0, 0.0), f64::INFINITY, 0.0, 1.0, 0.2)),
        Err(ShapeError::NotFinite)
    );
    let screen = Anchor::Screen {
        origin: notele_core::scene::ScreenPoint { x: 0.0, y: 0.0 },
    };
    assert_eq!(
        shape_outline(&screen, &arc((0.0, 0.0), 2.0, 0.0, 1.0, 0.2)),
        Err(ShapeError::AnchorNotDrawn)
    );
}

/// A close, strongly barrel-distorted camera over the origin (the
/// strongest `k1` of the conformance generator; the focal length keeps the
/// raster corners inside the lens's conditioned radius).
fn distorted() -> CameraModel {
    aim(
        FieldPoint::new(0.0, -10.0, 4.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        1600.0,
        -0.25,
    )
}

#[test]
fn arc_refinement_meets_the_chord_bound_on_a_distorted_pose() {
    let cam = distorted();
    let r = ViewRegion::for_frame(&cam).unwrap();
    let crown = SurfaceModel::Crown(CrownProfile {
        crown_height_m: 0.5,
        half_width_m: 26.0,
    });
    let surfaces: [&dyn Surface; 2] = [&SurfaceModel::Flat, &crown];
    let mut outer_samples = 0;
    let mut inner_samples = 0;
    for surface in surfaces {
        for shape in [
            arc((0.0, 0.0), 1.0, 0.0, TAU, 0.1),
            arc((0.0, 0.0), 3.0, 0.5, -TAU, 0.3),
            arc((0.0, 2.0), 8.0, -2.0, 4.5, 0.5),
            arc((-1.0, 0.0), 2.0, -FRAC_PI_2, PI, 0.15),
        ] {
            let o = shape_outline(&field(0.0, 0.0), &shape).unwrap();
            let d = drape_outline(&cam, surface, &r, &o).unwrap();
            assert!(!d.is_empty());
            assert_eq!((d.stats.depth_capped, d.stats.unprojectable), (0, 0));
            assert!(d.stats.chord_max_px <= TESSELLATION_TOLERANCE_PX);
            assert_arc_vertices_on_circles(&d.xy, &d.curves, 1e-9);
            let e = chord_error_by_curve(&cam, surface, &d, 15);
            assert_eq!(e.skipped, 0);
            assert!(
                e.arc_outer.max <= TESSELLATION_LIMIT_PX,
                "outer {}",
                e.arc_outer.max
            );
            assert!(
                e.arc_inner.max <= TESSELLATION_LIMIT_PX,
                "inner {}",
                e.arc_inner.max
            );
            assert!(
                e.straight.max <= TESSELLATION_LIMIT_PX,
                "caps {}",
                e.straight.max
            );
            assert!(e.arc_outer.count > 0 && e.arc_inner.count > 0);
            outer_samples += e.arc_outer.count;
            inner_samples += e.arc_inner.count;
            // The distortion bends the circles beyond the pre-subdivision.
            assert!(
                d.rel.len() > o.xy.len(),
                "{} vs {}",
                d.rel.len(),
                o.xy.len()
            );
        }
    }
    assert!(outer_samples > 1000 && inner_samples > 1000);
}

#[test]
fn clipped_arc_vertices_lie_on_their_circle() {
    // A tight shot into the middle of a 10 m ring: the clip cuts both
    // circles and the cut vertices are put back on them.
    let cam = aim(
        FieldPoint::new(0.0, -60.0, 20.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        20_000.0,
        -0.2,
    );
    let r = ViewRegion::for_frame(&cam).unwrap();
    let o = shape_outline(&field(0.0, 9.9), &arc((0.0, 0.0), 10.0, 0.0, TAU, 0.6)).unwrap();
    let d = drape_outline(&cam, &SurfaceModel::Flat, &r, &o).unwrap();
    assert!(!d.is_empty());
    assert!(d.kinds.contains(&EdgeKind::Clip));
    assert!(
        !d.kinds.contains(&EdgeKind::Seam),
        "the seam is far off the picture"
    );
    let n = d.rel.len();
    let mut cut = 0;
    for i in 0..n {
        let (next, prev) = (d.kinds[i], d.kinds[(i + n - 1) % n]);
        if next != prev {
            cut += 1;
        }
    }
    assert!(cut >= 4, "{cut} cut vertices");
    assert_arc_vertices_on_circles(&d.xy, &d.curves, 1e-9);
    assert_eq!((d.stats.depth_capped, d.stats.unprojectable), (0, 0));
    let e = chord_error_by_curve(&cam, &SurfaceModel::Flat, &d, 9);
    assert!(e.max_px() <= TESSELLATION_LIMIT_PX, "{}", e.max_px());
}

#[test]
fn centre_line_tessellation_meets_the_chord_bound() {
    let cam = distorted();
    let r = ViewRegion::for_frame(&cam).unwrap();
    let crown = SurfaceModel::Crown(CrownProfile {
        crown_height_m: 0.5,
        half_width_m: 26.0,
    });
    let c = SurfacePoint::new(0.5, 1.0);
    for radius in [1.5, 4.0, 9.0] {
        let curve = EdgeCurve::Arc {
            centre: c,
            radius_m: radius,
        };
        let at =
            |theta: f64| SurfacePoint::new(c.x + radius * theta.cos(), c.y + radius * theta.sin());
        let mut pieces = 0;
        for k in 0..4 {
            let (t0, t1) = (f64::from(k) * FRAC_PI_2, f64::from(k + 1) * FRAC_PI_2);
            let (runs, stats) = tessellate_curve(&cam, &crown, &r, &curve, at(t0), at(t1));
            assert_eq!((stats.depth_capped, stats.unprojectable), (0, 0));
            assert!(stats.chord_max_px <= TESSELLATION_TOLERANCE_PX);
            for run in &runs {
                assert_eq!(run.xy.len(), run.image.len());
                assert!(run.xy.len() >= 2);
                for p in &run.xy {
                    assert!((p.distance(c) - radius).abs() < 1e-9);
                }
                pieces += run.xy.len() - 1;
            }
            let mut e = ErrorStats::default();
            let skipped = chord_error_runs(&cam, &crown, &curve, &runs, 15, &mut e);
            assert_eq!(skipped, 0);
            assert!(e.count > 0);
            assert!(e.max <= TESSELLATION_LIMIT_PX, "radius {radius}: {}", e.max);
        }
        assert!(pieces > 50, "radius {radius}: {pieces} pieces");
    }
    // A straight curve: one run, the metre pre-subdivision refined.
    let line = EdgeCurve::Line;
    let (runs, stats) = tessellate_curve(
        &cam,
        &SurfaceModel::Flat,
        &r,
        &line,
        SurfacePoint::new(-4.0, -2.0),
        SurfacePoint::new(4.0, 3.0),
    );
    assert_eq!(runs.len(), 1);
    assert!(runs[0].xy.len() > 10);
    assert_eq!((stats.depth_capped, stats.unprojectable), (0, 0));
    let mut e = ErrorStats::default();
    chord_error_runs(&cam, &SurfaceModel::Flat, &line, &runs, 15, &mut e);
    assert!(e.count > 0 && e.max <= TESSELLATION_LIMIT_PX);
    // Entirely out of view: no runs.
    let (runs, _) = tessellate_curve(
        &cam,
        &SurfaceModel::Flat,
        &r,
        &line,
        SurfacePoint::new(400.0, -2.0),
        SurfacePoint::new(400.0, 3.0),
    );
    assert!(runs.is_empty());
}

#[test]
fn hull_is_counter_clockwise_and_convex() {
    let pts = vec![
        [0.0, 0.0],
        [1.0, 0.0],
        [1.0, 1.0],
        [0.0, 1.0],
        [0.5, 0.5],
        [0.5, 0.0],
    ];
    let h = convex_hull(pts);
    assert_eq!(h.len(), 4);
    for i in 0..4 {
        assert!(cross(h[i], h[(i + 1) % 4], h[(i + 2) % 4]) > 0.0);
    }
}
