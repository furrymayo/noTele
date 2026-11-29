use super::*;
use notele_core::CameraId;
use notele_core::camera::{CameraMount, CameraPose, MountAttitude, Ptz, RadialDistortion};
use notele_core::conformance::{SplitMix64, random_camera};
use notele_core::field::{CrownProfile, FieldExtent, FieldModel, SurfaceModel, SurveyGrid};
use notele_core::geometry::{ImageSize, NormalisedPoint};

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
        origin: SurfacePoint::new(5.0, 1.0),
        heading_rad: std::f64::consts::FRAC_PI_2,
    };
    let area = Shape::Area {
        vertices: vec![
            SurfacePoint::new(0.0, 0.0),
            SurfacePoint::new(2.0, 0.0),
            SurfacePoint::new(0.0, 1.0),
        ],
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
    assert_eq!(d.stats, DrapeStats::default());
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
            },
        ] {
            let xy = outline(&field(c.x, c.y), &shape).unwrap();
            let d = drape(&cam, surface.as_ref(), &r, &xy).unwrap();
            if d.is_empty() {
                continue;
            }
            outlines += 1;
            assert_eq!(d.stats, DrapeStats::default(), "pose {i}");
            let (e, _) = chord_error(&cam, surface.as_ref(), &d, 7);
            worst = worst.max(e);
        }
    }
    assert!(outlines > 300, "{outlines} outlines");
    assert!(worst <= TESSELLATION_LIMIT_PX, "chord error {worst} px");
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
