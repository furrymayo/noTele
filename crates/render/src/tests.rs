//! GPU tests. They need an adapter (Mesa lavapipe in CI, `scripts/ci-local.sh`
//! step 5b), so they are `#[ignore]` in a plain `cargo test` and run with
//! `cargo test -p notele-render -- --include-ignored`.

use crate::agreement::{self, AgreementSettings, GPU_AGREEMENT_LIMIT_PX};
use crate::drape::tests::aim;
use crate::drape::{ShapeError, TESSELLATION_LIMIT_PX};
use crate::draw::{DrawError, DrawItem, FieldGraphicsRenderer, MAX_EDGE_PX};
use crate::gpu::GpuContext;
use crate::synline::{self, SYNLINE_LIMIT_PX, SynlineSettings};
use notele_core::field::{CrownProfile, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize, SurfacePoint};
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};

fn gpu() -> GpuContext {
    let g = GpuContext::new().expect("GPU adapter (lavapipe in CI)");
    eprintln!("adapter: {}", g.describe());
    g
}

fn graphic(id: u32, shape: Shape, edge_px: f32, colour: Rgb709) -> Graphic {
    Graphic {
        id: GraphicId(id),
        anchor: Anchor::Field {
            origin: SurfacePoint::new(0.0, 0.0),
            heading_rad: 0.0,
        },
        plane: Plane::UnderForeground,
        shape,
        style: Style {
            colour,
            opacity: 1.0,
            texture_through: 0.0,
            edge_px,
        },
        taken: true,
        take_fade_frames: 0,
    }
}

const YELLOW: Rgb709 = Rgb709 {
    r: 1.0,
    g: 1.0,
    b: 0.0,
};
const BLUE: Rgb709 = Rgb709 {
    r: 0.0,
    g: 0.0,
    b: 1.0,
};

/// A camera straight above the origin looking down: field x maps to image
/// u and field y to image -v, at `focal / height` px per metre.
fn overhead(focal_px: f64) -> notele_core::camera::CameraModel {
    let mut c = aim(
        FieldPoint::new(0.0, -1e-9, 100.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        focal_px,
        0.0,
    );
    // Exactly down, pan 0: right = +x, image down = -y.
    c.pose.ptz.pan_rad = 0.0;
    c.pose.ptz.tilt_rad = std::f64::consts::FRAC_PI_2;
    c
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_agreement_within_limit() {
    let g = gpu();
    let m = agreement::measure(&g, AgreementSettings::quick(1)).unwrap();
    eprintln!(
        "agreement max {:e} rms {:e} px over {}; chord max {:e} px",
        m.agreement_px.max,
        m.agreement_px.rms(),
        m.agreement_px.count,
        m.chord_max_px
    );
    assert!(m.agreement_px.count > 10_000);
    assert_eq!(m.non_finite, 0);
    assert!(m.agreement_px.max <= GPU_AGREEMENT_LIMIT_PX);
    assert!(m.chord_max_px <= TESSELLATION_LIMIT_PX);
    assert_eq!(m.tessellation_shortfalls, 0);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn synline_analytic_within_limit() {
    let g = gpu();
    let m = synline::measure(&g, SynlineSettings { seed: 1, poses: 12 }).unwrap();
    eprintln!(
        "synline centre max {:e} rms {:e} px, edge max {:e} px, {} samples, {} poses ({} skipped)",
        m.centre_px.max,
        m.centre_px.rms(),
        m.edge_px.max,
        m.centre_px.count,
        m.poses_measured,
        m.poses_skipped
    );
    assert!(m.centre_px.count > 200);
    assert_eq!(m.missing_crossings, 0);
    assert!(m.centre_px.max <= SYNLINE_LIMIT_PX);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn synline_overhead_stripe_has_exact_edges() {
    // 10 px per metre; a 2 m stripe along y at x = 0.33 m is 20 px wide,
    // its edges at u = 960 + 3.3 -+ 10.
    let g = gpu();
    let cam = overhead(1000.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let gr = graphic(
        1,
        Shape::Stripe {
            a: SurfacePoint::new(0.33, -20.0),
            b: SurfacePoint::new(0.33, 20.0),
            width_m: 2.0,
        },
        4.0,
        YELLOW,
    );
    let (layer, stats) = r
        .draw(
            &g,
            &cam,
            &SurfaceModel::Flat,
            &[DrawItem {
                graphic: &gr,
                gain: 1.0,
            }],
        )
        .unwrap();
    assert!(stats[0].drawn);
    for j in [360, 540, 720] {
        let row = |u: f64| {
            layer
                .bilinear_alpha(ImagePoint::new(u, f64::from(j) + 0.5))
                .unwrap()
        };
        // Coverage is 0.5 + d / 4 inside the ramp, 1 well inside, 0 outside.
        for (u, want) in [
            (963.3, 1.0),
            (953.3, 0.5),
            (973.3, 0.5),
            (952.3, 0.25),
            (974.3, 0.25),
            (954.3, 0.75),
            (940.0, 0.0),
        ] {
            assert!(
                (row(u) - want).abs() < 2e-3,
                "row {j} u {u}: {} vs {want}",
                row(u)
            );
        }
    }
    // Premultiplied colour.
    let p = layer.rgba[(540 * 1920 + 963) as usize];
    assert!((p[0] - 1.0).abs() < 1e-3 && (p[1] - 1.0).abs() < 1e-3 && p[2].abs() < 1e-3);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_area_fills_inside_and_composites_over() {
    let g = gpu();
    let cam = overhead(1000.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    // A concave "L" area and a stripe over it.
    let area = graphic(
        1,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(-20.0, -10.0),
                SurfacePoint::new(20.0, -10.0),
                SurfacePoint::new(20.0, 0.0),
                SurfacePoint::new(0.0, 0.0),
                SurfacePoint::new(0.0, 10.0),
                SurfacePoint::new(-20.0, 10.0),
            ],
        },
        2.0,
        BLUE,
    );
    let line = graphic(
        2,
        Shape::Stripe {
            a: SurfacePoint::new(-10.0, -20.0),
            b: SurfacePoint::new(-10.0, 20.0),
            width_m: 1.0,
        },
        2.0,
        YELLOW,
    );
    let items = [
        DrawItem {
            graphic: &area,
            gain: 0.5,
        },
        DrawItem {
            graphic: &line,
            gain: 1.0,
        },
    ];
    let (layer, _) = r.draw(&g, &cam, &SurfaceModel::Flat, &items).unwrap();
    let at = |x: f64, y: f64| {
        // overhead: u = 960 + 10 x, v = 540 - 10 y
        let (i, j) = ((960.0 + 10.0 * x) as usize, (540.0 - 10.0 * y) as usize);
        layer.rgba[j * 1920 + i]
    };
    let inside = at(-15.0, -5.0);
    assert!((inside[3] - 0.5).abs() < 1e-3 && (inside[2] - 0.5).abs() < 1e-3);
    // The notch of the L is outside.
    assert_eq!(at(10.0, 5.0)[3], 0.0);
    // The stripe is opaque over the area.
    let over = at(-10.0, -5.0);
    assert!((over[3] - 1.0).abs() < 1e-3 && (over[0] - 1.0).abs() < 1e-3 && over[2].abs() < 1e-3);
    assert_eq!(at(30.0, 30.0)[3], 0.0);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_crowned_tight_shot_stays_within_limit() {
    // One fixed hard case: long lens, strong barrel, crowned field.
    let g = gpu();
    let mut rng = notele_core::conformance::SplitMix64::new(5);
    let mut m = synline::SynlineMeasurement::default();
    let cam = aim(
        FieldPoint::new(12.0, -70.0, 30.0),
        FieldPoint::new(10.0, 5.0, 0.0),
        25_000.0,
        -0.25,
    );
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let crown = SurfaceModel::Crown(CrownProfile {
        crown_height_m: 0.45,
        half_width_m: 26.0,
    });
    assert!(synline::measure_one(&g, &r, &cam, &crown, &mut rng, &mut m).unwrap());
    eprintln!(
        "tight: centre max {:e} px, {} samples",
        m.centre_px.max, m.centre_px.count
    );
    assert!(m.centre_px.max <= SYNLINE_LIMIT_PX);
    assert_eq!(m.missing_crossings, 0);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_bad_item_draws_nothing() {
    let g = gpu();
    let cam = overhead(1000.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let good = graphic(
        1,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(0.0, 0.0),
                SurfacePoint::new(1.0, 0.0),
                SurfacePoint::new(0.0, 1.0),
            ],
        },
        1.0,
        BLUE,
    );
    let mut bad = good.clone();
    bad.id = GraphicId(9);
    bad.style.edge_px = MAX_EDGE_PX + 1.0;
    let e = r.draw(
        &g,
        &cam,
        &SurfaceModel::Flat,
        &[
            DrawItem {
                graphic: &good,
                gain: 1.0,
            },
            DrawItem {
                graphic: &bad,
                gain: 1.0,
            },
        ],
    );
    assert_eq!(
        e.err(),
        Some(DrawError::Style {
            graphic: GraphicId(9)
        })
    );
    let mut screen = good.clone();
    screen.anchor = Anchor::Screen {
        origin: notele_core::scene::ScreenPoint { x: 0.5, y: 0.5 },
    };
    let e = r.draw(
        &g,
        &cam,
        &SurfaceModel::Flat,
        &[DrawItem {
            graphic: &screen,
            gain: 1.0,
        }],
    );
    assert_eq!(
        e.err(),
        Some(DrawError::Shape {
            graphic: GraphicId(1),
            error: ShapeError::AnchorNotDrawn
        })
    );
    let mut other = cam.clone();
    other.raster = ImageSize {
        width: 1280,
        height: 720,
    };
    assert!(matches!(
        r.draw(&g, &other, &SurfaceModel::Flat, &[]),
        Err(DrawError::RasterMismatch { .. })
    ));
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_empty_frame_is_transparent() {
    let g = gpu();
    let cam = overhead(1000.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let off = graphic(
        1,
        Shape::Stripe {
            a: SurfacePoint::new(500.0, -1.0),
            b: SurfacePoint::new(500.0, 1.0),
            width_m: 1.0,
        },
        2.0,
        BLUE,
    );
    let (layer, stats) = r
        .draw(
            &g,
            &cam,
            &SurfaceModel::Flat,
            &[DrawItem {
                graphic: &off,
                gain: 1.0,
            }],
        )
        .unwrap();
    assert!(!stats[0].drawn);
    assert!(layer.rgba.iter().all(|p| *p == [0.0; 4]));
}
