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
    FieldExtent, FieldModel, PlaneId, SurfaceModel, SurfacePlane, SurfaceRef,
};
use notele_core::geometry::{FieldPoint, ImagePoint, SurfacePoint};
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
            on("wall", (6.0, 0.9), 0.2),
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
            on("deck", (0.6, 0.6), 0.4),
            [-0.5, 0.5, -0.5, 0.5],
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
