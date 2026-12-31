//! T-PLANE (ACCEPTANCE §11.4; card MB-01): graphics on surface planes are
//! where they belong and never on a plane's back side. GPU tests
//! (`-- --include-ignored plane`); Metal on the developer Mac, lavapipe in
//! CI. Invented planes and poses: a wall, a 9 degree ramp and a raised
//! level face, each seen far and long-lens and near and high.

use super::{aim, gpu, graphic};
use crate::draw::{DrawItem, FieldGraphicsRenderer, PlaneSkip};
use crate::image::{ImageStore, ImageTexels, local_to_point, texel_under_pixel};
use crate::testimage::TestImage;
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{
    FieldExtent, FieldModel, PlaneId, Surface, SurfaceModel, SurfacePlane, SurfaceRef,
};
use notele_core::geometry::{FieldPoint, FieldRay, ImagePoint, NormalisedPoint, SurfacePoint};
use notele_core::scene::{Anchor, AreaImage, Graphic, ImageId, Rgb709, Shape};

/// T-PLANE: GPU texel placement against the `f64` ray-plane reference, px.
const TEXEL_LIMIT_PX: f64 = 0.05;

const WHITE: Rgb709 = Rgb709 {
    r: 1.0,
    g: 1.0,
    b: 1.0,
};

fn id(s: &str) -> PlaneId {
    PlaneId::new(s).unwrap()
}

fn planes() -> Vec<SurfacePlane> {
    vec![
        SurfacePlane {
            id: id("wall"),
            base_a: SurfacePoint::new(-14.0, -6.0),
            base_b: SurfacePoint::new(-14.0, 6.0),
            base_z_m: 0.0,
            tilt_rad: std::f64::consts::FRAC_PI_2,
            v_min_m: 0.0,
            v_max_m: 2.0,
        },
        SurfacePlane {
            id: id("ramp"),
            base_a: SurfacePoint::new(20.0, -1.0),
            base_b: SurfacePoint::new(20.0, 1.0),
            base_z_m: 0.0,
            tilt_rad: 9.0_f64.to_radians(),
            v_min_m: 0.0,
            v_max_m: 1.6,
        },
        SurfacePlane {
            id: id("deck"),
            base_a: SurfacePoint::new(17.0, 0.6),
            base_b: SurfacePoint::new(17.0, -0.6),
            base_z_m: 0.25,
            tilt_rad: 0.0,
            v_min_m: 0.0,
            v_max_m: 1.2,
        },
    ]
}

fn field() -> FieldModel {
    FieldModel {
        sport: "planes".into(),
        venue_revision: 1,
        extent: FieldExtent {
            x_min_m: -20.0,
            x_max_m: 30.0,
            y_min_m: -15.0,
            y_max_m: 15.0,
        },
        surface: SurfaceModel::Flat,
        markings: Vec::new(),
        planes: planes(),
        plane_markings: Vec::new(),
    }
}

fn on(plane: &str, origin: (f64, f64), heading: f64) -> Anchor {
    Anchor::Field {
        origin: SurfacePoint::new(origin.0, origin.1),
        heading_rad: heading,
        surface: SurfaceRef::Plane(id(plane)),
    }
}

/// An image area over the local rectangle `rect` = `[x0, x1, y0, y1]`.
fn image_area(anchor: Anchor, rect: [f64; 4]) -> Graphic {
    let mut g = graphic(
        1,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(rect[0], rect[2]),
                SurfacePoint::new(rect[1], rect[2]),
                SurfacePoint::new(rect[1], rect[3]),
                SurfacePoint::new(rect[0], rect[3]),
            ],
            image: Some(AreaImage {
                image: ImageId(3),
                x_min_m: rect[0],
                x_max_m: rect[1],
                y_min_m: rect[2],
                y_max_m: rect[3],
            }),
        },
        1.5,
        WHITE,
    );
    g.anchor = anchor;
    g
}

/// `(name, plane, anchor, rect, camera)`: per plane a far-elevated
/// long-lens pose and a near-high pose, plane-local image rectangles.
fn cases() -> Vec<(&'static str, Anchor, [f64; 4], CameraModel)> {
    vec![
        (
            "wall far",
            on("wall", (6.0, 0.9), 0.0),
            [-2.0, 2.0, -0.6, 0.6],
            aim(
                FieldPoint::new(100.0, 3.0, 8.0),
                FieldPoint::new(-14.0, 0.0, 0.9),
                26_000.0,
                0.0,
            ),
        ),
        (
            "wall near",
            // On the wall over the whole turned rectangle (v 0.02..1.98).
            on("wall", (6.0, 1.0), 0.2),
            [-2.0, 2.0, -0.6, 0.6],
            aim(
                FieldPoint::new(12.0, -6.0, 12.0),
                FieldPoint::new(-14.0, 0.0, 0.9),
                2_400.0,
                -0.05,
            ),
        ),
        (
            "ramp far",
            on("ramp", (1.0, 0.8), 0.0),
            [-0.6, 0.6, -0.5, 0.5],
            aim(
                FieldPoint::new(130.0, 2.0, 10.0),
                FieldPoint::new(19.4, 0.0, 0.12),
                40_000.0,
                0.0,
            ),
        ),
        (
            "ramp near",
            on("ramp", (1.0, 0.8), -0.3),
            [-0.6, 0.6, -0.5, 0.5],
            aim(
                FieldPoint::new(45.0, 6.0, 14.0),
                FieldPoint::new(19.4, 0.0, 0.12),
                4_000.0,
                -0.04,
            ),
        ),
        (
            "deck far",
            on("deck", (0.6, 0.6), 0.0),
            [-0.5, 0.5, -0.5, 0.5],
            aim(
                FieldPoint::new(120.0, -4.0, 11.0),
                FieldPoint::new(17.6, 0.0, 0.25),
                45_000.0,
                0.0,
            ),
        ),
        (
            "deck near",
            // On the deck over the whole turned square (u, v 0.08..1.12).
            on("deck", (0.6, 0.6), 0.4),
            [-0.4, 0.4, -0.4, 0.4],
            aim(
                FieldPoint::new(30.0, -12.0, 16.0),
                FieldPoint::new(17.6, 0.0, 0.25),
                3_000.0,
                0.0,
            ),
        ),
    ]
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_image_texels_match_the_f64_ray_plane_reference() {
    let g = gpu();
    let img = TestImage::generate(1, 128, 128);
    let texels = ImageTexels::from_decoded(&img.decoded());
    let mut store = ImageStore::new();
    store.insert(&g, ImageId(3), &texels).unwrap();
    let f = field();
    for (name, anchor, rect, cam) in cases() {
        let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
        let area = image_area(anchor, rect);
        let fill = area.shape.image().copied().unwrap();
        let item = DrawItem {
            graphic: &area,
            gain: 1.0,
        };
        let (map, st) = r.draw_texel_map(&g, &cam, &f, &item, &store).unwrap();
        assert!(
            st.drawn && st.image_skip.is_none() && st.plane_skip.is_none(),
            "{name}: {st:?}"
        );
        let (mut max_px, mut max_texel, mut n) = (0.0f64, 0.0f64, 0usize);
        for j in 0..map.raster.height {
            for i in 0..map.raster.width {
                let t = map.at(i, j).unwrap();
                if t[3] < 1.0 || t[2] < 0.5 {
                    continue;
                }
                let px = ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
                // GPU texel -> local -> plane point -> f64 projection.
                let s = f64::from(t[0]) / f64::from(img.width);
                let v = f64::from(t[1]) / f64::from(img.height);
                let local = SurfacePoint::new(
                    fill.x_min_m + s * (fill.x_max_m - fill.x_min_m),
                    fill.y_max_m - v * (fill.y_max_m - fill.y_min_m),
                );
                let p = cam
                    .project(local_to_point(&f, &anchor, local).unwrap())
                    .unwrap();
                max_px = max_px.max(((p.u - px.u).powi(2) + (p.v - px.v).powi(2)).sqrt());
                let (rs, rt) =
                    texel_under_pixel(&cam, &f, &anchor, &fill, img.width, img.height, px).unwrap();
                max_texel = max_texel
                    .max(((rs - f64::from(t[0])).powi(2) + (rt - f64::from(t[1])).powi(2)).sqrt());
                n += 1;
            }
        }
        eprintln!("{name}: {n} pixels, max {max_px:.4} px ({max_texel:.4} texels)");
        assert!(n > 2000, "{name}: too few pixels ({n})");
        assert!(
            max_px <= TEXEL_LIMIT_PX,
            "{name}: {max_px} px > {TEXEL_LIMIT_PX}"
        );
    }
}

/// A camera centre behind a plane (or in it) refuses every graphic on it
/// for the frame: nothing drawn, the reason recorded.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_back_side_is_never_drawn() {
    let g = gpu();
    let f = field();
    let behind = [
        (
            "wall",
            aim(
                FieldPoint::new(-40.0, 1.0, 5.0),
                FieldPoint::new(-14.0, 0.0, 1.0),
                3_000.0,
                0.0,
            ),
        ),
        (
            "ramp",
            aim(
                FieldPoint::new(-90.0, 0.0, 0.5),
                FieldPoint::new(19.4, 0.0, 0.1),
                8_000.0,
                0.0,
            ),
        ),
        (
            "deck",
            aim(
                FieldPoint::new(30.0, 0.0, 0.1),
                FieldPoint::new(17.6, 0.0, 0.25),
                4_000.0,
                0.0,
            ),
        ),
    ];
    for (plane, cam) in behind {
        let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
        let shapes = [
            Shape::Stripe {
                a: SurfacePoint::new(0.2, 0.3),
                b: SurfacePoint::new(1.0, 0.3),
                width_m: 0.1,
            },
            Shape::Outline {
                vertices: vec![
                    SurfacePoint::new(0.2, 0.2),
                    SurfacePoint::new(1.0, 0.2),
                    SurfacePoint::new(1.0, 0.9),
                    SurfacePoint::new(0.2, 0.9),
                ],
                width_m: 0.05,
            },
        ];
        for shape in shapes {
            let mut gr = graphic(2, shape, 1.0, WHITE);
            gr.anchor = on(plane, (0.0, 0.0), 0.0);
            let item = DrawItem {
                graphic: &gr,
                gain: 1.0,
            };
            let (layer, stats) = r.draw(&g, &cam, &f, &[item]).unwrap();
            let drawn = layer.rgba.iter().filter(|p| p[3] > 0.0).count();
            assert_eq!(drawn, 0, "{plane}: back side drawn");
            assert_eq!(stats[0].plane_skip, Some(PlaneSkip::BackFace), "{plane}");
            assert!(!stats[0].drawn);
        }
    }
}

/// A plane graphic drawn over a surface that carries no such plane (a bare
/// ground model) is refused, never draped on the ground.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_graphic_without_its_plane_is_refused() {
    let g = gpu();
    let (_, anchor, rect, cam) = cases().remove(0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let mut gr = image_area(anchor, rect);
    gr.shape = Shape::Area {
        vertices: vec![
            SurfacePoint::new(-1.0, -0.5),
            SurfacePoint::new(1.0, -0.5),
            SurfacePoint::new(1.0, 0.5),
        ],
        image: None,
    };
    let item = DrawItem {
        graphic: &gr,
        gain: 1.0,
    };
    let (layer, stats) = r.draw(&g, &cam, &SurfaceModel::Flat, &[item]).unwrap();
    assert!(layer.rgba.iter().all(|p| p[3] == 0.0));
    assert_eq!(stats[0].plane_skip, Some(PlaneSkip::NoSuchPlane));
}

/// An outline on the wall: full coverage on the band's centre line, none
/// in its hole or outside it; the hole and the corners are mitred.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_outline_covers_its_band_only() {
    let g = gpu();
    let f = field();
    let cam = aim(
        FieldPoint::new(20.0, 2.0, 3.0),
        FieldPoint::new(-14.0, 0.0, 1.0),
        5_000.0,
        0.0,
    );
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let (x0, x1, y0, y1, w) = (5.0, 7.0, 0.3, 1.5, 0.06);
    let mut gr = graphic(
        3,
        Shape::Outline {
            vertices: vec![
                SurfacePoint::new(x0, y0),
                SurfacePoint::new(x1, y0),
                SurfacePoint::new(x1, y1),
                SurfacePoint::new(x0, y1),
            ],
            width_m: w,
        },
        1.0,
        WHITE,
    );
    gr.anchor = on("wall", (0.0, 0.0), 0.0);
    let item = DrawItem {
        graphic: &gr,
        gain: 1.0,
    };
    let (layer, stats) = r.draw(&g, &cam, &f, &[item]).unwrap();
    assert!(
        stats[0].drawn && stats[0].plane_skip.is_none(),
        "{:?}",
        stats[0]
    );
    let wall = &f.planes[0];
    let alpha = |u: f64, v: f64| {
        let p = cam.project(wall.point(SurfacePoint::new(u, v))).unwrap();
        layer.bilinear_alpha(p).unwrap()
    };
    for k in 0..=20 {
        let t = f64::from(k) / 20.0;
        let (u, v) = (x0 + t * (x1 - x0), y0 + t * (y1 - y0));
        for (pu, pv) in [(u, y0), (u, y1), (x0, v), (x1, v)] {
            assert!(
                alpha(pu, pv) > 0.99,
                "band at ({pu}, {pv}): {}",
                alpha(pu, pv)
            );
        }
    }
    assert_eq!(alpha(6.0, 0.9), 0.0, "the hole");
    assert_eq!(alpha(6.0, 0.3 - 0.2), 0.0, "outside");
    // Mitre: the outer corner point is inside the band.
    assert!(alpha(x0 - 0.4 * w, y0 - 0.4 * w) > 0.5);
}

/// Review B2 (MB-01 round 2): per-pixel back-face refusal for every plane
/// shape. The review's grazing case: a vertical plane, the camera 1 mm in
/// front of it, focal 500 px, 640 x 360, an 8 px edge ramp whose footprint
/// crosses the face's horizon. No painted pixel may have a ray that misses
/// the face's front side (core `f64` reference), for an area, a stripe, an
/// outline and an arc.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_pixels_beyond_the_horizon_are_never_painted() {
    let g = gpu();
    let plane = SurfacePlane {
        id: id("wall"),
        base_a: SurfacePoint::new(0.0, -20.0),
        base_b: SurfacePoint::new(0.0, 20.0),
        base_z_m: 0.0,
        tilt_rad: std::f64::consts::FRAC_PI_2,
        v_min_m: 0.0,
        v_max_m: 2.0,
    };
    let mut f = field();
    f.planes = vec![plane.clone()];
    let mut cam = aim(
        FieldPoint::new(0.001, -10.0, 1.0),
        FieldPoint::new(0.0, 0.0, 1.0),
        500.0,
        0.0,
    );
    cam.raster = notele_core::geometry::ImageSize {
        width: 640,
        height: 360,
    };
    cam.principal_point = ImagePoint::new(320.0, 180.0);
    assert!(plane.faces(cam.centre()));
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let shapes = [
        (
            "area",
            Shape::Area {
                vertices: vec![
                    SurfacePoint::new(11.0, 0.1),
                    SurfacePoint::new(30.0, 0.1),
                    SurfacePoint::new(30.0, 1.9),
                    SurfacePoint::new(11.0, 1.9),
                ],
                image: None,
            },
        ),
        (
            "stripe",
            Shape::Stripe {
                a: SurfacePoint::new(11.0, 1.0),
                b: SurfacePoint::new(30.0, 1.0),
                width_m: 0.4,
            },
        ),
        (
            "outline",
            Shape::Outline {
                vertices: vec![
                    SurfacePoint::new(11.0, 0.3),
                    SurfacePoint::new(30.0, 0.3),
                    SurfacePoint::new(30.0, 1.7),
                    SurfacePoint::new(11.0, 1.7),
                ],
                width_m: 0.2,
            },
        ),
        (
            "arc",
            Shape::Arc {
                centre: SurfacePoint::new(20.0, 1.0),
                radius_m: 0.7,
                start_rad: 0.0,
                sweep_rad: std::f64::consts::TAU,
                width_m: 0.2,
            },
        ),
    ];
    for (name, shape) in shapes {
        let mut gr = graphic(9, shape, 8.0, WHITE);
        gr.anchor = on("wall", (0.0, 0.0), 0.0);
        let (layer, stats) = r
            .draw(
                &g,
                &cam,
                &f,
                &[DrawItem {
                    graphic: &gr,
                    gain: 1.0,
                }],
            )
            .unwrap();
        let (mut painted, mut no_hit) = (0usize, 0usize);
        for j in 0..cam.raster.height {
            for i in 0..cam.raster.width {
                if layer.alpha(i64::from(i), i64::from(j)).unwrap() > 0.0 {
                    painted += 1;
                    let ray = cam
                        .pixel_ray(ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5))
                        .unwrap();
                    if plane.intersect(&ray).is_none() {
                        no_hit += 1;
                    }
                }
            }
        }
        eprintln!(
            "{name}: {painted} painted, {no_hit} with no front-side hit; {:?}",
            stats[0]
        );
        assert!(painted > 0, "{name}: nothing drawn");
        assert_eq!(no_hit, 0, "{name}: painted beyond the horizon");
    }
}

/// The plane tests' reference inverse where the core's has no root (review
/// R5-B1; test-only, never a production API): bisection of
/// `g(r) = r_d` over the frame's valid radius `[0, valid_radius()]`, where
/// `g' >= MIN_RADIAL_SLOPE > 0` (the conditioned domain), or, when that is
/// unbounded (g increases everywhere), over `[0, h]` doubled until
/// `g(h) >= r_d`; the endpoint signs are checked, not assumed from a
/// candidate (review R5-N1). `None` when `r_d` is beyond the valid radius.
fn robust_undistort(cam: &CameraModel, px: ImagePoint) -> Option<NormalisedPoint> {
    let k = cam.pose.distortion;
    let f = cam.pose.ptz.focal_px;
    let (x, y) = (
        (px.u - cam.principal_point.u) / f,
        (px.v - cam.principal_point.v) / f,
    );
    let rd = x.hypot(y);
    if rd == 0.0 {
        return Some(NormalisedPoint::new(0.0, 0.0));
    }
    let valid = cam.valid_radius();
    let mut hi = if valid.is_finite() { valid } else { 1.0 };
    let mut doublings = 0;
    while !valid.is_finite() && k.distorted_radius(hi) < rd {
        hi *= 2.0;
        doublings += 1;
        assert!(doublings < 128 && hi.is_finite(), "no bracket for rd {rd}");
    }
    let mut lo = 0.0;
    assert!(
        k.distorted_radius(lo) < rd,
        "g(0) = 0 must be below rd {rd}"
    );
    if k.distorted_radius(hi) < rd {
        return None;
    }
    for _ in 0..200 {
        let m = 0.5 * (lo + hi);
        if k.distorted_radius(m) < rd {
            lo = m;
        } else {
            hi = m;
        }
    }
    let r = 0.5 * (lo + hi);
    Some(NormalisedPoint::new(x * r / rd, y * r / rd))
}

/// The ray of `robust_undistort`.
fn robust_pixel_ray(cam: &CameraModel, px: ImagePoint) -> Option<FieldRay> {
    let n = robust_undistort(cam, px)?;
    let dir = cam.rotation().apply_transpose([n.x, n.y, 1.0]);
    Some(FieldRay {
        origin: cam.centre(),
        direction: notele_core::geometry::FieldVector::from_array(dir).normalised()?,
    })
}

/// Painted pixels of `layer`, how many of them have no front-side hit on
/// `plane` (`SurfacePlane::intersect`) through their centre, and how many
/// of the painted ones the core inverse gave no ray for. The reference ray
/// is the core's (`pixel_ray`); where the core has none (its Newton can
/// cycle on strongly distorted pixels, R4-S1, outside MB-01) it is the
/// test-only `robust_pixel_ray`; a pixel neither gives a front-side hit
/// for counts as no hit.
fn painted_without_a_hit(
    layer: &crate::draw::Layer,
    cam: &CameraModel,
    plane: &SurfacePlane,
) -> (usize, usize, usize) {
    let w = layer.raster.width as usize;
    let (mut painted, mut no_hit, mut core_none) = (0usize, 0usize, 0usize);
    for (k, p) in layer.rgba.iter().enumerate() {
        if p[3] > 0.0 {
            painted += 1;
            let centre = ImagePoint::new((k % w) as f64 + 0.5, (k / w) as f64 + 0.5);
            let ray = cam.pixel_ray(centre).or_else(|| {
                core_none += 1;
                robust_pixel_ray(cam, centre)
            });
            if !ray.is_some_and(|ray| plane.intersect(&ray).is_some()) {
                no_hit += 1;
            }
        }
    }
    (painted, no_hit, core_none)
}

/// Every shape of the horizon cases, an image area last, in plane
/// coordinates from `at(ahead, aside)`: `ahead` metres from the eye toward
/// the face's horizon (out to `far`), `aside` across it.
fn horizon_shapes(at: &dyn Fn(f64, f64) -> SurfacePoint, far: f64) -> Vec<(&'static str, Shape)> {
    let rect =
        |a0: f64, a1: f64, s0: f64, s1: f64| vec![at(a0, s0), at(a1, s0), at(a1, s1), at(a0, s1)];
    let (p, q) = (at(1.0, -0.9), at(far, 0.9));
    let (x0, x1, y0, y1) = (p.x.min(q.x), p.x.max(q.x), p.y.min(q.y), p.y.max(q.y));
    vec![
        (
            "area",
            Shape::Area {
                vertices: rect(1.0, far, -0.9, 0.9),
                image: None,
            },
        ),
        (
            "stripe",
            Shape::Stripe {
                a: at(1.0, 0.0),
                b: at(far, 0.0),
                width_m: 0.4,
            },
        ),
        (
            "outline",
            Shape::Outline {
                vertices: rect(1.0, far, -0.7, 0.7),
                width_m: 0.2,
            },
        ),
        (
            "arc",
            Shape::Arc {
                centre: at(10.0, 0.0),
                radius_m: 0.7,
                start_rad: 0.0,
                sweep_rad: std::f64::consts::TAU,
                width_m: 0.2,
            },
        ),
        (
            "image area",
            Shape::Area {
                vertices: vec![
                    SurfacePoint::new(x0, y0),
                    SurfacePoint::new(x1, y0),
                    SurfacePoint::new(x1, y1),
                    SurfacePoint::new(x0, y1),
                ],
                image: Some(AreaImage {
                    image: ImageId(3),
                    x_min_m: x0,
                    x_max_m: x1,
                    y_min_m: y0,
                    y_max_m: y1,
                }),
            },
        ),
    ]
}

/// Review R2-B1 (MB-01 round 3): the ray-side decision is conservative in
/// `f32`. The review's horizon construction: the camera `clearance` in
/// front of a face, 500 px focal, 640 x 360, 8 px edge ramps, the face's
/// horizon put on a column or row of pixel centres (u = 320.5, v = 180.5)
/// and the principal point then moved by a sub-ulp `delta`, so the `f32`
/// ray directions of those pixels round to either side. A vertical wall
/// (the camera looks along it; horizon a column) and a face tilted 36
/// degrees (the camera looks up its slope; horizon a row), each at five
/// base directions; every flat shape and an image area. Two clearances:
/// the review's 1 mm with its 19 m shapes, where the whole face lies within
/// half a pixel of the horizon (only edge ramps are painted; an image area
/// has no pixel whose ray meets its rectangle), and 5 cm with shapes out to
/// 3 990 m, which brings the face's image tens of pixels wide. No painted
/// pixel may lack a front-side core `f64` hit (`SurfacePlane::intersect`,
/// which also caps the range), and each draw keeps at least `FLOOR` painted
/// pixels (the image area at 5 cm only), so the fix cannot pass by painting
/// nothing.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_horizon_subphases_never_paint_without_a_front_hit() {
    const FLOOR: usize = 100;
    let g = gpu();
    let img = TestImage::generate(1, 64, 64);
    let mut store = ImageStore::new();
    store
        .insert(&g, ImageId(3), &ImageTexels::from_decoded(&img.decoded()))
        .unwrap();
    let raster = notele_core::geometry::ImageSize {
        width: 640,
        height: 360,
    };
    let r = FieldGraphicsRenderer::new(&g, raster).unwrap();
    let (mut worst, mut draws) = ((usize::MAX, String::new()), 0usize);
    let mut bad: Vec<String> = Vec::new();
    let mut core_none = 0usize;
    let faces = [("wall", std::f64::consts::FRAC_PI_2), ("tilted", 0.63)];
    for ((face, tilt), (clearance, far)) in faces
        .into_iter()
        .flat_map(|f| [(f, (0.001, 19.0)), (f, (0.05, 3990.0))])
    {
        let wall = face == "wall";
        for base in [0.0f64, 0.3, 0.7, 1.1, 2.2] {
            let length = if wall { far + 21.0 } else { 40.0 };
            let plane = SurfacePlane {
                id: id("wall"),
                base_a: SurfacePoint::new(0.0, 0.0),
                base_b: SurfacePoint::new(length * base.cos(), length * base.sin()),
                base_z_m: 0.0,
                tilt_rad: tilt,
                v_min_m: 0.0,
                v_max_m: if wall { 2.0 } else { far + 5.0 },
            };
            let mut f = field();
            f.planes = vec![plane.clone()];
            // The eye over the face's point (u, v) = (10, 1); it looks along
            // e_u (wall) or up the slope, e_v (tilted).
            let at = move |ahead: f64, aside: f64| {
                if wall {
                    SurfacePoint::new(10.0 + ahead, 1.0 + aside)
                } else {
                    SurfacePoint::new(10.0 + aside, 1.0 + ahead)
                }
            };
            let forward = if wall { plane.e_u() } else { plane.e_v() };
            let eye = plane
                .point(SurfacePoint::new(10.0, 1.0))
                .offset(plane.normal(), clearance);
            let mut base_cam = aim(eye, eye.offset(forward, 10.0), 500.0, 0.0);
            base_cam.raster = raster;
            base_cam.principal_point = ImagePoint::new(320.0, 180.0);
            let vanish = base_cam.project(eye.offset(forward, 1e9)).unwrap();
            if wall {
                base_cam.principal_point.u += 320.5 - vanish.u;
            } else {
                base_cam.principal_point.v += 180.5 - vanish.v;
            }
            assert!(plane.faces(base_cam.centre()));
            for delta in [-1e-4, -1e-6, 0.0, 1e-6, 1e-4] {
                let mut cam = base_cam.clone();
                if wall {
                    cam.principal_point.u += delta;
                } else {
                    cam.principal_point.v += delta;
                }
                for (name, shape) in horizon_shapes(&at, far) {
                    let mut gr = graphic(9, shape, 8.0, WHITE);
                    gr.anchor = on("wall", (0.0, 0.0), 0.0);
                    let (layer, stats) = r
                        .draw_with(
                            &g,
                            &cam,
                            &f,
                            &[DrawItem {
                                graphic: &gr,
                                gain: 1.0,
                            }],
                            &store,
                        )
                        .unwrap();
                    let (painted, no_hit, none) = painted_without_a_hit(&layer, &cam, &plane);
                    core_none += none;
                    let what = format!("{face} {clearance} m base {base} delta {delta} {name}");
                    if no_hit > 0 {
                        bad.push(format!(
                            "{what}: {painted} painted, {no_hit} with no front-side hit"
                        ));
                    }
                    if name != "image area" || clearance > 0.01 {
                        if painted < FLOOR {
                            bad.push(format!("{what}: only {painted} painted; {:?}", stats[0]));
                        }
                        if painted < worst.0 {
                            worst = (painted, what);
                        }
                    }
                    draws += 1;
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} of {draws} draws fail:\n{}",
        bad.len(),
        bad.join("\n")
    );
    eprintln!(
        "horizon subphases: {draws} draws, 0 painted pixels without a front-side hit \
         ({core_none} painted where the core had no ray, robust reference); fewest painted \
         {} ({})",
        worst.0, worst.1
    );
}

/// Review R2-S1 (MB-01 round 3): the shader keeps the core's range policy,
/// a hit at most `MAX_RAY_RANGE_M` (5 km) from the projection centre,
/// judged conservatively. The review's case: a wall, a 1 m area at its
/// middle, focal 56 000 px, the camera head-on at 130 m (the stadium
/// distance; drawn), 4 999 m (drawn), 5 001 m and 6 000 m (nothing painted).
/// Every painted pixel has a core hit.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_hits_keep_the_core_range_policy() {
    let g = gpu();
    let plane = SurfacePlane {
        id: id("wall"),
        base_a: SurfacePoint::new(0.0, -20.0),
        base_b: SurfacePoint::new(0.0, 20.0),
        base_z_m: 0.0,
        tilt_rad: std::f64::consts::FRAC_PI_2,
        v_min_m: 0.0,
        v_max_m: 2.0,
    };
    let mut f = field();
    f.planes = vec![plane.clone()];
    let mut gr = graphic(
        9,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(19.5, 0.5),
                SurfacePoint::new(20.5, 0.5),
                SurfacePoint::new(20.5, 1.5),
                SurfacePoint::new(19.5, 1.5),
            ],
            image: None,
        },
        1.0,
        WHITE,
    );
    gr.anchor = on("wall", (0.0, 0.0), 0.0);
    for (distance, drawn) in [
        (130.0, true),
        (4999.0, true),
        (5001.0, false),
        (6000.0, false),
    ] {
        let mut cam = aim(
            FieldPoint::new(distance, 0.0, 1.0),
            FieldPoint::new(0.0, 0.0, 1.0),
            56_000.0,
            0.0,
        );
        cam.raster = notele_core::geometry::ImageSize {
            width: 192,
            height: 144,
        };
        cam.principal_point = ImagePoint::new(96.0, 72.0);
        assert!(plane.faces(cam.centre()));
        let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
        let (layer, stats) = r
            .draw(
                &g,
                &cam,
                &f,
                &[DrawItem {
                    graphic: &gr,
                    gain: 1.0,
                }],
            )
            .unwrap();
        let (painted, no_hit, core_none) = painted_without_a_hit(&layer, &cam, &plane);
        eprintln!(
            "{distance} m: {painted} painted, {no_hit} without a core hit ({core_none} core \
             none, robust reference); {:?}",
            stats[0]
        );
        assert_eq!(no_hit, 0, "{distance} m: painted without a core hit");
        if drawn {
            assert!(painted >= 100, "{distance} m: only {painted} painted");
        } else {
            assert_eq!(painted, 0, "{distance} m: painted beyond the range");
        }
    }
}

/// The field shader before card MB-01 (`main`'s `field.wgsl` at fd2ff10),
/// kept only as the reference for the ground identity test below.
const PRE_MB01_SHADER: &str = include_str!("field_pre_mb01.wgsl");

/// Ground drawing is unchanged by the plane work (reviews B2, R2-N2):
/// ground items keep their uniforms and shader path. FNV-1a 64 of the
/// layer bytes of a fixed ground scene (stripe, area, arc, outline, image
/// area; flat and crowned surface), judged twice:
/// - on every adapter, against the same scene drawn on the same adapter by
///   the pre-MB-01 shader (`PRE_MB01_SHADER`, with today's CPU side, whose
///   ground uniforms are unchanged): byte-identical. A negative control
///   (today's shader with its edge ramp moved by 0.001) must differ, so the
///   comparison can see a change;
/// - where a hash is recorded for the adapter (the developer Mac's Metal
///   adapter only), against that hash: the pre-MB-01 frames, so a change
///   to the reference shader file or to the CPU side shows too. On any
///   other adapter that comparison is not made, and the test says so in a
///   "not verified" line instead of a success line (GPUs round
///   differently; no hash is recorded for an adapter that was not
///   measured).
///
/// Round 3 found that the round-1 shader (one function choosing the plane
/// or the ground hit for image fills) had moved one crowned image-fill
/// pixel by one half-float step on Metal; the round-2 test, whose hashes
/// were recorded at eb95bbb, could not see it. Plane items now have their
/// own cover entry points and the ground ones are the pre-MB-01 code.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_ground_frames_are_bit_identical_to_the_pre_plane_shader() {
    use crate::gpu::{GpuContext, SHADER_SOURCE};
    use notele_core::field::CrownProfile;
    let g = gpu();
    // The renderer builds the plane cover pipelines too; the old shader has
    // no plane entry points, so stand-ins are appended (ground items never
    // use them; its own entry points stay verbatim).
    let old = GpuContext::with_shader_source(&format!(
        "{PRE_MB01_SHADER}
@fragment
fn fs_cover_plane_inside(@builtin(position) pos: vec4<f32>) -> CoverOut {{
    return shade(pos.xy, coverage(pos.xy, true));
}}
@fragment
fn fs_cover_plane_outside(@builtin(position) pos: vec4<f32>) -> CoverOut {{
    return shade(pos.xy, coverage(pos.xy, false));
}}
@fragment
fn fs_cover_plane_texel(@builtin(position) pos: vec4<f32>) -> @location(0) vec4<f32> {{
    let tex = texel_under_pixel(pos.xy);
    return vec4<f32>(tex.x, tex.y, tex.z, coverage(pos.xy, true));
}}
"
    ))
    .unwrap();
    let ramp = "clamp(0.5 + sd / e, 0.0, 1.0)";
    assert_eq!(SHADER_SOURCE.matches(ramp).count(), 1);
    let moved = GpuContext::with_shader_source(
        &SHADER_SOURCE.replace(ramp, "clamp(0.501 + sd / e, 0.0, 1.0)"),
    )
    .unwrap();
    let img = TestImage::generate(1, 128, 128);
    let ground = Anchor::Field {
        origin: SurfacePoint::new(1.0, 2.0),
        heading_rad: 0.3,
        surface: SurfaceRef::Ground,
    };
    let mut items = vec![
        graphic(
            1,
            Shape::Stripe {
                a: SurfacePoint::new(-8.0, -4.0),
                b: SurfacePoint::new(8.0, -4.0),
                width_m: 0.1,
            },
            1.0,
            WHITE,
        ),
        graphic(
            2,
            Shape::Arc {
                centre: SurfacePoint::new(-3.0, 3.0),
                radius_m: 2.0,
                start_rad: -1.0,
                sweep_rad: 4.0,
                width_m: 0.15,
            },
            1.5,
            WHITE,
        ),
        graphic(
            3,
            Shape::Outline {
                vertices: vec![
                    SurfacePoint::new(3.0, -2.0),
                    SurfacePoint::new(6.0, -2.0),
                    SurfacePoint::new(6.0, 1.0),
                ],
                width_m: 0.12,
            },
            1.0,
            WHITE,
        ),
    ];
    let mut area = image_area(ground, [-1.5, 1.5, -1.0, 1.0]);
    area.id = notele_core::scene::GraphicId(4);
    items.push(area);
    let surfaces = [
        ("flat", SurfaceModel::Flat),
        (
            "crown",
            SurfaceModel::Crown(CrownProfile {
                crown_height_m: 0.2,
                half_width_m: 20.0,
            }),
        ),
    ];
    let cam = aim(
        FieldPoint::new(-2.0, -30.0, 12.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        1800.0,
        -0.04,
    );
    let frame = |ctx: &GpuContext, surface: &SurfaceModel| -> u64 {
        let mut store = ImageStore::new();
        store
            .insert(ctx, ImageId(3), &ImageTexels::from_decoded(&img.decoded()))
            .unwrap();
        let r = FieldGraphicsRenderer::new(ctx, cam.raster).unwrap();
        let draw: Vec<DrawItem<'_>> = items
            .iter()
            .map(|gr| DrawItem {
                graphic: gr,
                gain: 1.0,
            })
            .collect();
        let (layer, _) = r.draw_with(ctx, &cam, surface, &draw, &store).unwrap();
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for p in layer.rgba.iter().chain(
            layer
                .aux
                .iter()
                .map(|a| [a[0], a[1], 0.0, 0.0])
                .collect::<Vec<_>>()
                .iter(),
        ) {
            for c in p {
                for b in c.to_le_bytes() {
                    h ^= u64::from(b);
                    h = h.wrapping_mul(0x0000_0100_0000_01b3);
                }
            }
        }
        h
    };
    let adapter = g.describe();
    for (name, surface) in surfaces {
        let (now, before, control) = (
            frame(&g, &surface),
            frame(&old, &surface),
            frame(&moved, &surface),
        );
        eprintln!("ground frame {name} on {adapter}: {now:#018x}");
        assert_eq!(
            now, before,
            "{name}: the ground frame differs from the pre-MB-01 shader's on {adapter}"
        );
        assert_ne!(now, control, "{name}: the negative control was not seen");
        eprintln!(
            "ground frame {name}: byte-identical to the pre-MB-01 shader on this adapter \
             (negative control differs)"
        );
        match GROUND_FRAMES
            .iter()
            .find(|(a, s, _)| adapter.starts_with(a) && *s == name)
        {
            Some((_, _, want)) => {
                assert_eq!(
                    now, *want,
                    "{name}: the ground frame differs from the recorded one"
                );
                eprintln!("ground frame {name}: equal to the recorded pre-MB-01 hash");
            }
            None => eprintln!(
                "ground frame {name}: NOT VERIFIED against a recorded hash on {adapter}: none \
                 is recorded for this adapter (the same-adapter comparison above did run)"
            ),
        }
    }
}

/// `(adapter prefix, surface, digest)`: the pre-MB-01 shader's frames,
/// measured by this test on the developer Mac (round 3). The flat frame
/// equals eb95bbb's; eb95bbb's crowned frame (0x245aa8e8f772cb5d) had the
/// one-pixel round-1 change.
const GROUND_FRAMES: [(&str, &str, u64); 2] = [
    ("Apple M4 Max (Metal", "flat", 0xbcdd_72ef_4701_4d68),
    ("Apple M4 Max (Metal", "crown", 0xedb8_2d71_d2cb_c29d),
];

/// Review B3 (MB-01 round 2): the renderer never draws a plane graphic
/// that leaves the plane it is drawn on (for example a graphic checked
/// against a sport's nominal plane, drawn on a venue's smaller override):
/// refused for the frame, nothing painted.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_a_plane_graphic_off_the_drawn_plane_is_refused() {
    let g = gpu();
    let (_, anchor, rect, cam) = cases().remove(0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let mut f = field();
    // The wall's override: 1.2 m high instead of 2 m; the area reaches 1.5.
    f.planes[0].v_max_m = 1.2;
    let mut gr = image_area(anchor, rect);
    gr.shape = Shape::Area {
        vertices: vec![
            SurfacePoint::new(-1.0, -0.5),
            SurfacePoint::new(1.0, -0.5),
            SurfacePoint::new(1.0, 0.6),
        ],
        image: None,
    };
    let (layer, stats) = r
        .draw(
            &g,
            &cam,
            &f,
            &[DrawItem {
                graphic: &gr,
                gain: 1.0,
            }],
        )
        .unwrap();
    assert!(
        stats[0].plane_skip.is_some() && !stats[0].drawn,
        "{:?}",
        stats[0]
    );
    assert!(layer.rgba.iter().all(|p| p[3] == 0.0));
}

/// A wall along +x, `(0, 0)` to `(40, 0)`, 0..2 m, its visible side -y.
fn distortion_wall() -> SurfacePlane {
    SurfacePlane {
        id: id("wall"),
        base_a: SurfacePoint::new(0.0, 0.0),
        base_b: SurfacePoint::new(40.0, 0.0),
        base_z_m: 0.0,
        tilt_rad: std::f64::consts::FRAC_PI_2,
        v_min_m: 0.0,
        v_max_m: 2.0,
    }
}

/// A camera at `eye` looking along field `dir` (horizontal), with radial
/// distortion `(k1, k2)`, focal `focal`, `raster` and its centre as the
/// principal point, and `max_valid_radius`; and the one-sample lens profile
/// it comes from.
fn lens_camera(
    eye: FieldPoint,
    dir: (f64, f64),
    focal: f64,
    k: (f64, f64),
    raster: notele_core::geometry::ImageSize,
    max_valid_radius: f64,
) -> (CameraModel, notele_core::camera::LensProfile) {
    use notele_core::camera::{LensProfile, LensSample, RadialDistortion};
    let distortion = RadialDistortion { k1: k.0, k2: k.1 };
    let mut cam = aim(
        eye,
        FieldPoint::new(eye.x + dir.0, eye.y + dir.1, eye.z),
        focal,
        0.0,
    );
    cam.raster = raster;
    cam.principal_point = ImagePoint::new(
        0.5 * f64::from(raster.width),
        0.5 * f64::from(raster.height),
    );
    cam.pose.distortion = distortion;
    cam.max_valid_radius = max_valid_radius;
    let profile = LensProfile {
        raster,
        principal_point: cam.principal_point,
        samples: vec![LensSample {
            focal_px: focal,
            distortion,
        }],
        focal_range_px: (focal, focal),
        max_valid_radius,
    };
    (cam, profile)
}

/// Review R3-B1 (MB-01 round 4): the plane path's inverse lens is
/// certified. The review's two distorted grazing cases, both accepted by
/// `LensProfile::check`: the eye 1 mm in front of a wall at
/// `(10, -0.001, 1)` m looking along `(1, -1.5, 0)`, focal 20 px, k2 = 1;
/// and along `(1, -3, 0)`, focal 8 px, k2 = 0.1; 640 x 360, valid radius
/// 20, 8 px ramps; and each again from 5 cm. The round-3 shader's eight Newton steps had not
/// converged there and painted outward rays. Every shape and an image
/// area: no painted pixel without a front-side core hit, and at least
/// `floor` painted pixels per draw (1 000 for an area, 100 for a band; the
/// image area at 5 cm only), so refusing everything cannot pass.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_distorted_grazing_never_paints_without_a_front_hit() {
    let g = gpu();
    let img = TestImage::generate(1, 64, 64);
    let mut store = ImageStore::new();
    store
        .insert(&g, ImageId(3), &ImageTexels::from_decoded(&img.decoded()))
        .unwrap();
    let raster = notele_core::geometry::ImageSize {
        width: 640,
        height: 360,
    };
    let r = FieldGraphicsRenderer::new(&g, raster).unwrap();
    let plane = distortion_wall();
    let mut f = field();
    f.planes = vec![plane.clone()];
    let at = |ahead: f64, aside: f64| SurfacePoint::new(10.0 + ahead, 1.0 + aside);
    let mut bad: Vec<String> = Vec::new();
    for ((a, k2, focal), clearance) in [(1.5, 1.0, 20.0), (3.0, 0.1, 8.0)]
        .into_iter()
        .flat_map(|c| [(c, 0.001), (c, 0.05)])
    {
        let (cam, profile) = lens_camera(
            FieldPoint::new(10.0, -clearance, 1.0),
            (1.0, -a),
            focal,
            (0.0, k2),
            raster,
            20.0,
        );
        assert_eq!(profile.check(), Ok(()));
        assert!(plane.faces(cam.centre()));
        for (name, shape) in horizon_shapes(&at, 20.0) {
            let mut gr = graphic(9, shape, 8.0, WHITE);
            gr.anchor = on("wall", (0.0, 0.0), 0.0);
            let (layer, stats) = r
                .draw_with(
                    &g,
                    &cam,
                    &f,
                    &[DrawItem {
                        graphic: &gr,
                        gain: 1.0,
                    }],
                    &store,
                )
                .unwrap();
            let (painted, no_hit, core_none) = painted_without_a_hit(&layer, &cam, &plane);
            // At 1 mm the whole face lies within a pixel of its horizon:
            // only edge ramps are painted and no pixel's ray meets the
            // image's rectangle, so the image area's floor is at 5 cm.
            let floor = match name {
                "image area" if clearance < 0.01 => 0,
                "area" | "image area" => 1000,
                _ => 100,
            };
            let what = format!("focal {focal} k2 {k2} {clearance} m {name}");
            eprintln!(
                "{what}: {painted} painted, {no_hit} without a hit ({core_none} core none, \
                 robust reference)"
            );
            if no_hit > 0 || painted < floor {
                bad.push(format!(
                    "{what}: {painted} painted (floor {floor}), {no_hit} with no front-side \
                     hit; {:?}",
                    stats[0]
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// Review R3-B1 (MB-01 round 4): a sweep over lens profiles that
/// `LensProfile::check` accepts (k1 in {-0.2, 0, 0.3} with k2 in
/// {0, 0.05, 1}, and since round 5 (review R4-S1) k1 = 3 with k2 = -1 and
/// k1 = -3; focal 8, 60, 500 and 56 000 px, valid radius the conditioned
/// radius up to 20; a profile the check refuses is skipped and counted),
/// each seen grazing (the eye 1 mm in front of the wall, its horizon 30 px
/// left of the centre) and from 6 m off it; a flat area. No painted pixel
/// without a front-side core hit. Then, through a test copy of the shader
/// whose plane texel target writes the certificate and the shader's
/// undistorted point: every certified pixel's point is within its
/// certified bound of the core's f64 inverse (review R4: the bound against
/// the actual error, not only its size).
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_accepted_lens_sweep_agrees_with_the_core() {
    use notele_core::camera::RadialDistortion;
    let g = gpu();
    let raster = notele_core::geometry::ImageSize {
        width: 192,
        height: 108,
    };
    let r = FieldGraphicsRenderer::new(&g, raster).unwrap();
    let plane = distortion_wall();
    let mut f = field();
    f.planes = vec![plane.clone()];
    let mut area = graphic(
        9,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(11.0, 0.1),
                SurfacePoint::new(39.0, 0.1),
                SurfacePoint::new(39.0, 1.9),
                SurfacePoint::new(11.0, 1.9),
            ],
            image: None,
        },
        2.0,
        WHITE,
    );
    area.anchor = on("wall", (0.0, 0.0), 0.0);
    let (mut cases, mut refused, mut painted_total, mut no_hit_total) = (Vec::new(), 0, 0, 0);
    let mut core_none_total = 0usize;
    let mut bad: Vec<String> = Vec::new();
    let grid = [-0.2, 0.0, 0.3]
        .into_iter()
        .flat_map(|k1| [0.0, 0.05, 1.0].map(|k2| (k1, k2)))
        .chain([(3.0, -1.0), (-3.0, 0.0)]);
    for (k1, k2) in grid {
        {
            let k = RadialDistortion { k1, k2 };
            let valid = k.conditioned_radius().min(20.0);
            for focal in [8.0, 60.0, 500.0, 56_000.0] {
                // The horizon (the wall's +x vanishing point) 30 px left of
                // the centre: the view direction turned by g^-1(30 / f).
                let Some(a) = k.undistort_radius(30.0 / focal, valid) else {
                    refused += 1;
                    continue;
                };
                for (pose, eye, dir) in [
                    ("grazing", FieldPoint::new(10.0, -0.001, 1.0), (1.0, -a)),
                    ("off", FieldPoint::new(14.0, -6.0, 1.2), (0.6, 1.0)),
                ] {
                    let (cam, profile) = lens_camera(eye, dir, focal, (k1, k2), raster, valid);
                    if profile.check().is_err() {
                        refused += 1;
                        continue;
                    }
                    let (layer, _) = r
                        .draw(
                            &g,
                            &cam,
                            &f,
                            &[DrawItem {
                                graphic: &area,
                                gain: 1.0,
                            }],
                        )
                        .unwrap();
                    let (painted, no_hit, none) = painted_without_a_hit(&layer, &cam, &plane);
                    core_none_total += none;
                    painted_total += painted;
                    no_hit_total += no_hit;
                    if no_hit > 0 {
                        bad.push(format!(
                            "k1 {k1} k2 {k2} focal {focal} {pose}: {painted} painted, \
                             {no_hit} with no front-side hit"
                        ));
                    }
                    cases.push(cam);
                }
            }
        }
    }
    eprintln!(
        "lens sweep: {} accepted draws ({refused} profiles refused by the check), \
         {painted_total} painted, {no_hit_total} without a front-side hit \
         ({core_none_total} painted where the core had no ray, robust reference)",
        cases.len()
    );
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    assert!(cases.len() >= 40 && painted_total > 20_000);
    // The certificate: the plane texel target of a test copy of the shader
    // writes (certified coordinate error bound, the shader's undistorted
    // point x and y, 1 + certified + 2 hit). Every certified pixel's point
    // is within its bound of the core's f64 inverse.
    use crate::gpu::{GpuContext, SHADER_SOURCE};
    let texel = "let tex = plane_texel_of_hit(plane_local_under_pixel(frame, pos.xy));\n    \
         return vec4<f32>(tex.x, tex.y, tex.z, coverage(pos.xy, true));";
    assert_eq!(SHADER_SOURCE.matches(texel).count(), 1);
    let cert = GpuContext::with_shader_source(&SHADER_SOURCE.replace(
        texel,
        "let ray = plane_ray(frame, pos.xy);\n    \
         let hit = plane_local_under_pixel(frame, pos.xy).z;\n    \
         return vec4<f32>(ray.err_n, ray.n.x, ray.n.y, \
         1.0 + select(0.0, 1.0, ray.certified) + 2.0 * hit);",
    ))
    .unwrap();
    let rc = FieldGraphicsRenderer::new(&cert, raster).unwrap();
    let (mut worst_err, mut worst_ratio, mut certified, mut uncertified) =
        (0.0f64, 0.0f64, 0usize, 0usize);
    let mut reference_none = 0usize;
    let mut bad: Vec<String> = Vec::new();
    for cam in &cases {
        let (map, _) = rc
            .draw_texel_map(
                &cert,
                cam,
                &f,
                &DrawItem {
                    graphic: &area,
                    gain: 1.0,
                },
                &ImageStore::new(),
            )
            .unwrap();
        let w = raster.width as usize;
        for (k, px) in map.texels.iter().enumerate() {
            // Written pixels (inside the area) carry a flag of at least 1.
            if px[3] < 0.5 {
                continue;
            }
            if px[3] < 1.5 {
                uncertified += 1;
                continue;
            }
            certified += 1;
            let centre = ImagePoint::new((k % w) as f64 + 0.5, (k / w) as f64 + 0.5);
            let err = f64::from(px[0]);
            let Some(core) = cam.undistort(centre).or_else(|| {
                reference_none += 1;
                robust_undistort(cam, centre)
            }) else {
                bad.push(format!("{centre:?}: certified, but no reference inverse"));
                continue;
            };
            let actual = (f64::from(px[1]) - core.x).hypot(f64::from(px[2]) - core.y);
            if actual > err {
                bad.push(format!(
                    "{centre:?}: error {actual:.3e} over its bound {err:.3e}"
                ));
            }
            worst_err = worst_err.max(err);
            worst_ratio = worst_ratio.max(actual / err);
        }
    }
    eprintln!(
        "lens sweep certificate: {certified} certified pixels inside the area, {uncertified} \
         refused as uncertified; largest coordinate error bound {worst_err:.3e}, largest \
         actual error / bound {worst_ratio:.3} ({reference_none} against the robust \
         reference where the core had none)"
    );
    assert!(
        bad.is_empty(),
        "{} of {certified}:\n{}",
        bad.len(),
        bad[..bad.len().min(10)].join("\n")
    );
    assert!(certified > 20_000);
}

/// Review R3-B1 (MB-01 round 4): the plane path's lens bounds
/// (`plane_lens`): the bracket covers the raster, the slope bound is the
/// exact minimum over it (its end at the conditioned radius, or the
/// quadratic's vertex inside), and a lens with no finite valid radius or a
/// raster beyond the bound is refused, so no plane item is drawn on it.
#[test]
fn the_plane_lens_bounds_cover_the_raster_and_refuse_what_they_cannot_certify() {
    use crate::draw::plane_lens;
    use notele_core::camera::RadialDistortion;
    let mut cam = cases().remove(0).3;
    cam.pose.distortion = RadialDistortion { k1: 0.0, k2: 0.0 };
    cam.max_valid_radius = 3.0;
    let [r_hi, slope] = plane_lens(&cam).unwrap();
    let corner = cam
        .raster
        .corners()
        .iter()
        .map(|c| (c.u - cam.principal_point.u).hypot(c.v - cam.principal_point.v))
        .fold(0.0, f64::max)
        / cam.pose.ptz.focal_px;
    assert!(f64::from(r_hi) >= corner && f64::from(r_hi) <= 3.0);
    assert!(slope <= 1.0 && slope > 0.999_99);
    // k1 < 0 at a short focal: the bracket is the conditioned radius,
    // where the slope is MIN_RADIAL_SLOPE.
    cam.pose.distortion = RadialDistortion { k1: -0.2, k2: 0.0 };
    cam.pose.ptz.focal_px = 50.0;
    cam.max_valid_radius = 20.0;
    let [r_hi, slope] = plane_lens(&cam).unwrap();
    assert!((f64::from(r_hi) - cam.valid_radius()).abs() < 1e-6);
    // (The endpoint is the f32 at or below the valid radius, where the
    // slope is just above 0.1; the bound is below the exact slope there.)
    let hi = f64::from(r_hi);
    let exact = 1.0 - 0.6 * hi * hi;
    assert!(f64::from(slope) <= exact && (f64::from(slope) - 0.1).abs() < 1e-5);
    // g' = 1 - 0.9 q + q^2: its minimum 0.7975 at q = 0.45.
    cam.pose.distortion = RadialDistortion { k1: -0.3, k2: 0.2 };
    let [_, slope] = plane_lens(&cam).unwrap();
    assert!((f64::from(slope) - 0.7975).abs() < 1e-6, "{slope}");
    // Refused: no finite valid radius; a raster beyond 1e6 normalised units.
    cam.pose.distortion = RadialDistortion { k1: 0.0, k2: 0.0 };
    cam.max_valid_radius = f64::INFINITY;
    assert_eq!(plane_lens(&cam), None);
    cam.max_valid_radius = 3.0;
    cam.pose.ptz.focal_px = 1e-4;
    assert_eq!(plane_lens(&cam), None);
}

/// A plane item on a frame whose lens cannot be certified is refused
/// (`PlaneSkip::LensUncertified`) and nothing is painted (review R3-B1).
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_a_plane_item_on_an_uncertified_lens_is_refused() {
    let g = gpu();
    let (_, anchor, rect, mut cam) = cases().remove(0);
    cam.max_valid_radius = f64::INFINITY;
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let mut gr = image_area(anchor, rect);
    if let Shape::Area { image, .. } = &mut gr.shape {
        *image = None;
    }
    let (layer, stats) = r
        .draw(
            &g,
            &cam,
            &field(),
            &[DrawItem {
                graphic: &gr,
                gain: 1.0,
            }],
        )
        .unwrap();
    assert_eq!(
        stats[0].plane_skip,
        Some(PlaneSkip::LensUncertified),
        "{:?}",
        stats[0]
    );
    assert!(!stats[0].drawn && layer.rgba.iter().all(|p| p[3] == 0.0));
}

/// Review R4-B1 (MB-01 round 5): the uploaded bracket is the analysed one.
/// The endpoint the shader receives is an `f32`; it must not exceed the
/// frame's valid radius, and the uploaded slope minimum must be at most
/// the exact slope at that endpoint (and at the quadratic's vertex inside
/// it). The review's case: 192 x 108, k1 = 3, k2 = -1, valid radius the
/// conditioned radius, the focal length putting the farthest corner at
/// 1 - 2e-5 of it (the round-4 upload rounded the endpoint up, past the
/// valid radius, where the slope is below the uploaded minimum); and
/// near-cap profiles of a seeded sweep (corner at 1 - 1e-4 down to exactly
/// the valid radius).
#[test]
fn the_uploaded_lens_bracket_is_the_analysed_one() {
    use crate::draw::plane_lens;
    use notele_core::camera::RadialDistortion;
    let raster = notele_core::geometry::ImageSize {
        width: 192,
        height: 108,
    };
    let check = |k: RadialDistortion, valid: f64, margin: f64| -> Option<(f64, f64)> {
        let rd = k.distorted_radius(valid * (1.0 - margin));
        let focal = 96.0f64.hypot(54.0) / rd;
        let (cam, profile) = lens_camera(
            FieldPoint::new(20.0, -6.0, 10.0),
            (0.0, 1.0),
            focal,
            (k.k1, k.k2),
            raster,
            valid,
        );
        if profile.check().is_err() || crate::drape::ViewRegion::for_frame(&cam).is_none() {
            return None;
        }
        let [hi, min] = plane_lens(&cam)?;
        let (hi, min) = (f64::from(hi), f64::from(min));
        let slope = |q: f64| 1.0 + q * (3.0 * k.k1 + 5.0 * k.k2 * q);
        let mut exact = slope(0.0).min(slope(hi * hi));
        if k.k2 != 0.0 {
            let vertex = -3.0 * k.k1 / (10.0 * k.k2);
            if vertex > 0.0 && vertex < hi * hi {
                exact = exact.min(slope(vertex));
            }
        }
        assert!(
            hi <= cam.valid_radius(),
            "k {k:?} margin {margin}: uploaded endpoint {hi:.17e} beyond the valid radius {:.17e}",
            cam.valid_radius()
        );
        assert!(
            min <= exact,
            "k {k:?} margin {margin}: uploaded minimum {min:.17e} above the exact slope \
             minimum {exact:.17e} over [0, {hi:.17e}]"
        );
        Some((hi, min))
    };
    let review = RadialDistortion { k1: 3.0, k2: -1.0 };
    let (hi, min) = check(review, review.conditioned_radius(), 2e-5).unwrap();
    eprintln!("review case: endpoint {hi:.17e}, minimum {min:.17e}");
    // Near-cap profiles: seeded k1 in [-3, 3], k2 in [-1, 1].
    let mut seed = 0x6e6f_5465_6c65_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    let mut checked = 0;
    for _ in 0..400 {
        let k = RadialDistortion {
            k1: -3.0 + 6.0 * next(),
            k2: -1.0 + 2.0 * next(),
        };
        let valid = k.conditioned_radius().min(20.0);
        for margin in [1e-4, 2e-5, 1e-7, 1e-9, 0.0] {
            if check(k, valid, margin).is_some() {
                checked += 1;
            }
        }
    }
    eprintln!("near-cap profiles: {checked} uploaded brackets checked");
    assert!(checked >= 500, "{checked}");
}

/// Review R4-S1 (MB-01 round 5): the renderer and the core agree where the
/// core's inverse converges on its last update. The review's case: k1 = 3,
/// k2 = -1 at the conditioned radius, focal 60 px, 192 x 108, principal
/// point (96.1250001, 54.4999999), a wall 0..20 m seen from (20, -6, 10),
/// an area over most of it with a 2 px ramp; `main`'s core returned no ray
/// for four painted pixels (its Newton converges on the last update, or
/// cycles). Since card t_6f038794 (D-077) the core inverts every one of
/// them (its bisection fallback), (28.5, 17.5) among them, and its ray
/// agrees with the test-only robust inverse; every painted pixel has a
/// front-side hit under the core ray, and none needs the robust one.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_plane_paints_only_where_the_core_inverts() {
    let g = gpu();
    let raster = notele_core::geometry::ImageSize {
        width: 192,
        height: 108,
    };
    let k = notele_core::camera::RadialDistortion { k1: 3.0, k2: -1.0 };
    let (mut cam, profile) = lens_camera(
        FieldPoint::new(20.0, -6.0, 10.0),
        (0.0, 1.0),
        60.0,
        (3.0, -1.0),
        raster,
        k.conditioned_radius().min(20.0),
    );
    cam.principal_point = ImagePoint::new(96.125_000_1, 54.499_999_9);
    let profile = notele_core::camera::LensProfile {
        principal_point: cam.principal_point,
        ..profile
    };
    assert_eq!(profile.check(), Ok(()));
    let mut plane = distortion_wall();
    plane.v_max_m = 20.0;
    let mut f = field();
    f.planes = vec![plane.clone()];
    let mut gr = graphic(
        9,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(1.0, 0.1),
                SurfacePoint::new(39.0, 0.1),
                SurfacePoint::new(39.0, 19.9),
                SurfacePoint::new(1.0, 19.9),
            ],
            image: None,
        },
        2.0,
        WHITE,
    );
    gr.anchor = on("wall", (0.0, 0.0), 0.0);
    let r = FieldGraphicsRenderer::new(&g, raster).unwrap();
    let (layer, _) = r
        .draw(
            &g,
            &cam,
            &f,
            &[DrawItem {
                graphic: &gr,
                gain: 1.0,
            }],
        )
        .unwrap();
    let (painted, no_hit, core_none) = painted_without_a_hit(&layer, &cam, &plane);
    eprintln!(
        "core parity: {painted} painted, {no_hit} without a front-side hit; {core_none} \
         where the core had no ray (robust reference: all hits)"
    );
    // `main`'s core had no root at (28.5, 17.5); this one does (card
    // t_6f038794), the robust reference's to 1e-9, and it is a hit.
    let px = ImagePoint::new(28.5, 17.5);
    let core = cam.pixel_ray(px).expect("the core inverts the R4-S1 pixel");
    let robust = robust_pixel_ray(&cam, px).unwrap();
    let gap = core
        .direction
        .to_array()
        .iter()
        .zip(robust.direction.to_array())
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f64::max);
    assert!(gap <= 1e-9, "{gap}");
    assert!(plane.intersect(&core).is_some());
    assert_eq!(core_none, 0, "the core has a ray for every painted pixel");
    assert_eq!(no_hit, 0, "{painted} painted");
    assert!(painted > 15_000);
}

/// Review R5-B1 (MB-01 round 6), revisited by card t_6f038794 (D-077). The
/// review's ground scene: k1 = 0, k2 = 1, focal 1 px, valid radius 100,
/// 192 x 108, looking straight down from 10 m at a 200 m image area.
/// `main` refused that frame (`NoViewRegion`: its core inverse left the
/// view's border unsolved); round 5's broader core inverse admitted it, and
/// the ground shader's uncertified eight-step Newton then sampled the
/// image up to 110 m off. Since t_6f038794 the core inverts the border
/// (the frame is admitted) and the ground image item is refused as
/// `LensUncertified` (its inverse cannot be certified within 0.02 px).
/// Required: either no drawing, or every painted pixel's texel within
/// 0.05 px of the core reference. A control on a mild lens (focal 60 px,
/// k2 = 0.05) draws with accurate texels.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_ground_images_on_the_review_lenses_draw_accurate_texels_or_nothing() {
    use crate::draw::{DrawError, ImageSkip};
    use crate::image::local_under_pixel;
    use notele_core::camera::RadialDistortion;
    let g = gpu();
    let img = TestImage::generate(1, 64, 64);
    let mut store = ImageStore::new();
    store
        .insert(&g, ImageId(3), &ImageTexels::from_decoded(&img.decoded()))
        .unwrap();
    let raster = notele_core::geometry::ImageSize {
        width: 192,
        height: 108,
    };
    let r = FieldGraphicsRenderer::new(&g, raster).unwrap();
    let ground = Anchor::Field {
        origin: SurfacePoint::new(0.0, 0.0),
        heading_rad: 0.0,
        surface: SurfaceRef::Ground,
    };
    let mut gr = image_area(ground, [-100.0, 100.0, -100.0, 100.0]);
    gr.style.edge_px = 2.0;
    for (name, k, focal, valid, must_draw) in [
        (
            "review R5-B1",
            RadialDistortion { k1: 0.0, k2: 1.0 },
            1.0,
            100.0,
            false,
        ),
        (
            "mild control",
            RadialDistortion { k1: 0.0, k2: 0.05 },
            60.0,
            3.0,
            true,
        ),
    ] {
        let mut cam = aim(
            FieldPoint::new(0.0, 0.0, 10.0),
            FieldPoint::new(0.0, 0.0, 0.0),
            focal,
            0.0,
        );
        cam.raster = raster;
        cam.principal_point = ImagePoint::new(96.0, 54.0);
        cam.pose.distortion = k;
        cam.max_valid_radius = valid;
        let item = DrawItem {
            graphic: &gr,
            gain: 1.0,
        };
        let layer = match r.draw_with(&g, &cam, &SurfaceModel::Flat, &[item], &store) {
            Err(DrawError::NoViewRegion) => {
                assert!(!must_draw, "{name}: refused");
                eprintln!("{name}: refused (NoViewRegion)");
                continue;
            }
            Ok((_, st)) if st[0].image_skip == Some(ImageSkip::LensUncertified) => {
                assert!(!must_draw, "{name}: refused");
                eprintln!("{name}: image item refused (LensUncertified)");
                continue;
            }
            other => other.unwrap().0,
        };
        let (map, _) = r
            .draw_texel_map(&g, &cam, &SurfaceModel::Flat, &item, &store)
            .unwrap();
        let w = raster.width as usize;
        let (mut accurate, mut wrong) = (0usize, 0usize);
        for (i, p) in map.texels.iter().enumerate() {
            if p[3] <= 0.0 || p[2] < 0.5 || layer.rgba[i][3] <= 0.0 {
                continue;
            }
            let px = ImagePoint::new((i % w) as f64 + 0.5, (i / w) as f64 + 0.5);
            let local = SurfacePoint::new(
                -100.0 + 200.0 * f64::from(p[0]) / 64.0,
                100.0 - 200.0 * f64::from(p[1]) / 64.0,
            );
            let at = cam.project(SurfaceModel::Flat.point(local));
            let core = local_under_pixel(&cam, &SurfaceModel::Flat, &ground, px);
            if core.is_some() && at.is_some_and(|q| q.distance(px) <= TEXEL_LIMIT_PX) {
                accurate += 1;
            } else {
                wrong += 1;
            }
        }
        eprintln!("{name}: drawn, {accurate} painted texels accurate, {wrong} not");
        assert_eq!(wrong, 0, "{name}: painted texels off their core reference");
        if must_draw {
            assert!(accurate > 5_000, "{name}: {accurate}");
        }
    }
}

/// Review R5-N2 (MB-01 round 6): `f32_at_or_below` rounds toward negative
/// infinity and refuses what no `f32` at or below can represent faithfully:
/// a value above `f32::MAX`, an infinity or a NaN.
#[test]
fn f32_at_or_below_rounds_down_and_refuses_beyond_the_f32_range() {
    use crate::draw::f32_at_or_below;
    let max = f64::from(f32::MAX);
    assert_eq!(f32_at_or_below(max), Some(f32::MAX));
    assert_eq!(f32_at_or_below(max * (1.0 + f64::EPSILON)), None);
    assert_eq!(f32_at_or_below(2.0 * max), None);
    assert_eq!(f32_at_or_below(f64::INFINITY), None);
    assert_eq!(f32_at_or_below(f64::NAN), None);
    assert_eq!(f32_at_or_below(1.0), Some(1.0));
    assert_eq!(f32_at_or_below(0.0), Some(0.0));
    for x in [0.1, 1.376_585_426_737_701_6, 0.099_999_9, 1e-30, -0.1] {
        let y = f32_at_or_below(x).unwrap();
        assert!(f64::from(y) <= x && f64::from(y.next_up()) > x, "{x}: {y}");
    }
}
