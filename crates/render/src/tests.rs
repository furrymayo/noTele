//! GPU tests. They need an adapter (Mesa lavapipe in CI, `scripts/ci-local.sh`
//! step 5b), so they are `#[ignore]` in a plain `cargo test` and run with
//! `cargo test -p notele-render -- --include-ignored`.

use crate::agreement::{self, AgreementSettings, GPU_AGREEMENT_LIMIT_PX};
use crate::drape::tests::aim;
use crate::drape::{ShapeError, TESSELLATION_LIMIT_PX};
use crate::draw::{DrawError, DrawItem, FieldGraphicsRenderer, MAX_EDGE_PX};
use crate::gpu::GpuContext;
use crate::synline::{self, SYNLINE_LIMIT_PX, SynlineSettings};
use notele_core::camera::Projection;
use notele_core::field::{CrownProfile, Surface, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize, SurfacePoint};
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};

pub(crate) fn gpu() -> GpuContext {
    let g = GpuContext::new().expect("GPU adapter (lavapipe in CI)");
    eprintln!("adapter: {}", g.describe());
    g
}

pub(crate) fn graphic(id: u32, shape: Shape, edge_px: f32, colour: Rgb709) -> Graphic {
    Graphic {
        wrong_limit_m: None,
        id: GraphicId(id),
        anchor: Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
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

pub(crate) const YELLOW: Rgb709 = Rgb709 {
    r: 1.0,
    g: 1.0,
    b: 0.0,
};
pub(crate) const BLUE: Rgb709 = Rgb709 {
    r: 0.0,
    g: 0.0,
    b: 1.0,
};

/// A camera straight above the origin looking down: field x maps to image
/// u and field y to image -v, at `focal / height` px per metre.
pub(crate) fn overhead(focal_px: f64) -> notele_core::camera::CameraModel {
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
            image: None,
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
            image: None,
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

// ---- arcs (card M2-08) -------------------------------------------------------

fn arc_graphic(id: u32, radius_m: f64, start_rad: f64, sweep_rad: f64, width_m: f64) -> Graphic {
    graphic(
        id,
        Shape::Arc {
            centre: SurfacePoint::new(0.0, 0.0),
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        },
        4.0,
        YELLOW,
    )
}

/// Coverage-weighted position of the edge where the drawn alpha goes from
/// 1 (at `r_in`) to 0 (at `r_out`) along the radial line at `theta` from
/// the overhead image centre: `r_in + integral of alpha`. For an edge the
/// other way round (0 at `r_in`, 1 at `r_out`) it is `r_out - integral`.
fn radial_edge(layer: &crate::draw::Layer, theta: f64, r_in: f64, r_out: f64, rising: bool) -> f64 {
    const STEP: f64 = 0.02;
    let n = ((r_out - r_in) / STEP).round() as u32;
    let mut sum = 0.0;
    for k in 0..=n {
        let r = r_in + (r_out - r_in) * f64::from(k) / f64::from(n);
        let p = ImagePoint::new(960.0 + r * theta.cos(), 540.0 - r * theta.sin());
        let a = layer.bilinear_alpha(p).unwrap();
        let w = if k == 0 || k == n { 0.5 } else { 1.0 };
        sum += w * a;
    }
    let integral = sum * (r_out - r_in) / f64::from(n);
    if rising {
        r_out - integral
    } else {
        r_in + integral
    }
}

/// The `f64` projected radius, px, of the band's edge at `theta` under the
/// overhead camera.
fn projected_radius(
    cam: &notele_core::camera::CameraModel,
    band: &notele_core::field::ArcBand,
    theta: f64,
    side: notele_core::field::ArcSide,
) -> f64 {
    let p = cam
        .project(SurfaceModel::Flat.point(band.edge_point(theta, side)))
        .unwrap();
    let c = cam.project(SurfaceModel::Flat.point(band.centre)).unwrap();
    p.distance(c)
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_rings_match_the_analytic_band() {
    use notele_core::field::ArcSide;
    use std::f64::consts::{FRAC_PI_2, PI, TAU};
    // 10 px per metre: a 2 m band on a 20 m radius is 20 px wide, its edges
    // at 190 and 210 px from the image centre.
    let g = gpu();
    let cam = overhead(1000.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let mut worst_edge = 0.0_f64;
    for (name, start, sweep, thetas) in [
        (
            "full ring",
            0.3,
            TAU,
            vec![0.0, 0.7, FRAC_PI_2, 2.0, PI, -2.5, -FRAC_PI_2, -0.4],
        ),
        ("half ring", -FRAC_PI_2, PI, vec![-1.2, -0.5, 0.0, 0.6, 1.3]),
    ] {
        let gr = arc_graphic(1, 20.0, start, sweep, 2.0);
        let band = crate::drape::placed_arc(&gr.anchor, &gr.shape)
            .unwrap()
            .unwrap();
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
        assert!(stats[0].drawn, "{name}");
        assert_eq!(
            (stats[0].drape.depth_capped, stats[0].drape.unprojectable),
            (0, 0)
        );
        assert!(stats[0].drape.chord_max_px <= TESSELLATION_LIMIT_PX);
        let at = |rad_px: f64, theta: f64| {
            layer
                .bilinear_alpha(ImagePoint::new(
                    960.0 + rad_px * theta.cos(),
                    540.0 - rad_px * theta.sin(),
                ))
                .unwrap()
        };
        // Nothing at the centre or in the hole, nothing outside.
        assert_eq!(layer.alpha(960, 540), Some(0.0));
        for theta in &thetas {
            assert!(at(100.0, *theta) < 1e-3, "{name}: hole at {theta}");
            assert!(at(170.0, *theta) < 1e-3, "{name}: outside inner at {theta}");
            assert!(at(230.0, *theta) < 1e-3, "{name}: outside outer at {theta}");
            // Alpha 1 well inside the band (the ramp is 4 px wide).
            for rad in [194.0, 200.0, 206.0] {
                assert!(
                    (at(rad, *theta) - 1.0).abs() < 2e-3,
                    "{name}: inside at {theta}, {rad} px: {}",
                    at(rad, *theta)
                );
            }
            // Coverage-weighted edge positions along the radial section
            // against the f64 projected edges.
            let outer = radial_edge(&layer, *theta, 205.0, 215.0, false);
            let inner = radial_edge(&layer, *theta, 185.0, 195.0, true);
            let want_outer = projected_radius(&cam, &band, *theta, ArcSide::Outer);
            let want_inner = projected_radius(&cam, &band, *theta, ArcSide::Inner);
            let e = (outer - want_outer).abs().max((inner - want_inner).abs());
            worst_edge = worst_edge.max(e);
            assert!(
                e <= 0.1,
                "{name}: edges at {theta}: {outer} vs {want_outer}, {inner} vs {want_inner}"
            );
        }
        if sweep < TAU {
            // The unpainted half and the two end caps (at x = 0, so a cap
            // lies along the image column through the centre).
            for theta in [2.0, PI, -2.2] {
                assert!(at(200.0, theta) < 1e-3, "{name}: unpainted side at {theta}");
            }
            for y_px in [200.0, -200.0] {
                let a = |x_px: f64| {
                    layer
                        .bilinear_alpha(ImagePoint::new(960.0 + x_px, 540.0 - y_px))
                        .unwrap()
                };
                assert!((a(3.0) - 1.0).abs() < 2e-3, "{name}: 3 px inside the cap");
                assert!(a(-3.0) < 1e-3, "{name}: 3 px beyond the cap");
                assert!(
                    (a(0.0) - 0.5).abs() < 2e-2,
                    "{name}: on the cap: {}",
                    a(0.0)
                );
            }
        }
    }
    eprintln!("ring edges: worst coverage-weighted edge error {worst_edge:.4} px (limit 0.1)");
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_arc_agreement_within_limit() {
    let g = gpu();
    let s = AgreementSettings {
        arcs: true,
        ..AgreementSettings::quick(1)
    };
    let m = agreement::measure(&g, s).unwrap();
    let a = &m.arcs;
    eprintln!(
        "arcs: {} measured ({} out of view); agreement max {:e} rms {:e} px over {}; chord max outer {:e} inner {:e} centre {:e} caps {:e} px (n {} {} {} {}); frame worst {:e} px; shortfalls {} non-finite {}",
        a.arcs_measured,
        a.arcs_out_of_view,
        a.agreement_px.max,
        a.agreement_px.rms(),
        a.agreement_px.count,
        a.chord.arc_outer.max,
        a.chord.arc_inner.max,
        a.chord_centre_px.max,
        a.chord.straight.max,
        a.chord.arc_outer.count,
        a.chord.arc_inner.count,
        a.chord_centre_px.count,
        a.chord.straight.count,
        a.chord_frame_max_px,
        a.shortfalls,
        a.non_finite
    );
    // The stripe and point numbers are the same with and without arcs.
    let plain = agreement::measure(&g, AgreementSettings::quick(1)).unwrap();
    assert_eq!(plain.agreement_px, m.agreement_px);
    assert_eq!(plain.chord_max_px, m.chord_max_px);
    assert_eq!(plain.chord_samples, m.chord_samples);
    assert!(a.arcs_measured > 100);
    assert!(a.agreement_px.count > 1000);
    assert_eq!(a.non_finite, 0);
    assert_eq!(a.shortfalls, 0);
    assert!(a.agreement_px.max <= GPU_AGREEMENT_LIMIT_PX);
    for (name, e) in [
        ("outer", &a.chord.arc_outer),
        ("inner", &a.chord.arc_inner),
        ("centre", &a.chord_centre_px),
        ("caps", &a.chord.straight),
    ] {
        assert!(e.count > 1000, "{name}: {} samples", e.count);
        assert!(e.max <= TESSELLATION_LIMIT_PX, "{name}: {}", e.max);
    }
    assert!(a.chord_frame_max_px <= TESSELLATION_LIMIT_PX);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_ring_crossing_a_stripe_composites_as_a_union() {
    let g = gpu();
    let cam = overhead(1000.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let ring = arc_graphic(1, 20.0, 0.0, std::f64::consts::TAU, 2.0);
    let mut line = graphic(
        2,
        Shape::Stripe {
            a: SurfacePoint::new(20.0, -40.0),
            b: SurfacePoint::new(20.0, 40.0),
            width_m: 2.0,
        },
        4.0,
        BLUE,
    );
    line.style.opacity = 0.5;
    let items = [
        DrawItem {
            graphic: &ring,
            gain: 0.5,
        },
        DrawItem {
            graphic: &line,
            gain: 1.0,
        },
    ];
    let (layer, stats) = r.draw(&g, &cam, &SurfaceModel::Flat, &items).unwrap();
    assert!(stats[0].drawn && stats[1].drawn);
    let at = |x: f64, y: f64| {
        layer
            .bilinear_alpha(ImagePoint::new(960.0 + 10.0 * x, 540.0 - 10.0 * y))
            .unwrap()
    };
    // Ring only, stripe only, both ("over" of two half-opaque graphics).
    assert!((at(-20.0, 0.0) - 0.5).abs() < 2e-3, "{}", at(-20.0, 0.0));
    assert!((at(20.0, 10.0) - 0.5).abs() < 2e-3, "{}", at(20.0, 10.0));
    assert!((at(20.0, 0.0) - 0.75).abs() < 2e-3, "{}", at(20.0, 0.0));
    assert!((at(20.0, 0.6) - 0.75).abs() < 2e-3, "{}", at(20.0, 0.6));
    assert_eq!(at(0.0, 0.0), 0.0);
    // Premultiplied colour where both are drawn: blue over yellow.
    let p = layer.rgba[(540 * 1920 + 960 + 200) as usize];
    assert!((p[0] - 0.25).abs() < 2e-3 && (p[1] - 0.25).abs() < 2e-3 && (p[2] - 0.5).abs() < 2e-3);
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_oblique_ring_paints_exactly_the_band() {
    // A real broadcast-like pose: membership of every 8th pixel, away from
    // the edge ramps, must agree with the analytic band.
    let g = gpu();
    let cam = aim(
        FieldPoint::new(5.0, -40.0, 15.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        2500.0,
        -0.15,
    );
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let crown = SurfaceModel::Crown(CrownProfile {
        crown_height_m: 0.4,
        half_width_m: 30.0,
    });
    let mut gr = arc_graphic(1, 8.0, 0.0, std::f64::consts::TAU, 0.5);
    gr.style.edge_px = 2.0;
    let band = crate::drape::placed_arc(&gr.anchor, &gr.shape)
        .unwrap()
        .unwrap();
    let (layer, stats) = r
        .draw(
            &g,
            &cam,
            &crown,
            &[DrawItem {
                graphic: &gr,
                gain: 1.0,
            }],
        )
        .unwrap();
    assert!(stats[0].drawn);
    assert!(stats[0].drape.chord_max_px <= TESSELLATION_LIMIT_PX);
    let (mut inside, mut outside, mut wrong) = (0u32, 0u32, 0u32);
    for j in (4..1080i32).step_by(8) {
        for i in (4..1920i32).step_by(8) {
            let p = ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
            let Some(f) = cam.pixel_ray(p).and_then(|ray| crown.intersect(&ray)) else {
                continue;
            };
            let s = f.surface_point();
            let rad = s.distance(band.centre);
            // Skip the ramps: within 0.15 m of either edge.
            if (rad - band.inner_radius_m()).abs() < 0.15
                || (rad - band.outer_radius_m()).abs() < 0.15
            {
                continue;
            }
            let a = layer.alpha(i64::from(i), i64::from(j)).unwrap();
            if band.contains(s) {
                inside += 1;
                if a < 0.9 {
                    wrong += 1;
                }
            } else {
                outside += 1;
                if a > 0.1 {
                    wrong += 1;
                }
            }
        }
    }
    eprintln!("oblique ring: {inside} pixels inside, {outside} outside, {wrong} wrong");
    assert!(inside > 100 && outside > 10_000);
    assert_eq!(wrong, 0);
}

// ---- the GPU colour keyer (card M2-04, D-027) ------------------------------

mod ground_inverse_tests;
mod image_tests;
mod plane_tests;

mod keyer_tests {
    use super::gpu;
    use crate::keyer::{ColourKeyer, Frame, Matte};
    use notele_core::conformance::SplitMix64;
    use notele_core::geometry::ImageSize;
    use notele_core::time::FrameId;
    use notele_matte::frame::{FrameView, PlanarFrame, V210Frame, pack_v210};
    use notele_matte::lut::{LUT_NODES, Lut, node_index};
    use notele_matte::reference::{key_frame, recount};
    use notele_matte::{KeyerPreset, MatteContext, MatteStage, PaletteEntry, YCbCr10};
    use std::path::Path;

    /// GPU bake against the CPU bake, max node difference (D-027 item 2).
    const BAKE_LIMIT: f32 = 1e-5;
    /// GPU matte against the CPU reference, max per pixel, of full scale
    /// (D-027 item 3).
    const AGREEMENT_LIMIT: f64 = 1e-3;

    fn entry(label: &str, c: [u16; 3], inner: [f32; 3]) -> PaletteEntry {
        let outer = [
            inner[0] + 24.0f32.max(0.5 * inner[0]),
            inner[1] + 24.0f32.max(0.5 * inner[1]),
            inner[2] + 24.0f32.max(0.5 * inner[2]),
        ];
        PaletteEntry {
            label: label.into(),
            group: String::new(),
            centre: YCbCr10 {
                y: c[0],
                cb: c[1],
                cr: c[2],
            },
            inner,
            outer,
        }
    }

    /// A code-built preset with the shape of a real one: several turf and
    /// paint clusters to include, two uniform colours to exclude.
    fn synthetic_preset() -> KeyerPreset {
        KeyerPreset {
            name: "test".into(),
            revision: 7,
            camera: "synth".into(),
            lighting: "day".into(),
            include: vec![
                entry("turf lit", [420, 440, 470], [40.0, 12.0, 10.0]),
                entry("turf shadow", [250, 450, 480], [36.0, 10.0, 9.0]),
                entry("paint", [900, 512, 512], [40.0, 8.0, 8.0]),
                entry("logo blue", [230, 700, 440], [30.0, 24.0, 20.0]),
                entry("logo yellow", [760, 300, 560], [30.0, 24.0, 20.0]),
                entry("end fill", [200, 560, 700], [30.0, 24.0, 24.0]),
            ],
            exclude: vec![
                entry("jersey red", [300, 400, 800], [30.0, 24.0, 24.0]),
                entry("skin", [600, 440, 620], [40.0, 16.0, 16.0]),
            ],
            blend: Vec::new(),
        }
    }

    /// A small preset with two groups and one blend (D-027 l), for the bake
    /// comparison; lavapipe bakes on the CPU, so it stays small.
    fn blend_preset() -> KeyerPreset {
        let mut p = synthetic_preset();
        p.include.truncate(3);
        p.include[0].group = "turf".into();
        p.include[1].group = "turf".into();
        p.include[2].group = "paint".into();
        p.exclude.truncate(1);
        p.blend = vec![
            ("turf".into(), "paint".into()),
            ("turf".into(), "turf".into()),
        ];
        p.revision = 9;
        p
    }

    fn committed_preset() -> Option<KeyerPreset> {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/keyer/syn-p1.toml");
        notele_matte::preset::load_file(&path).ok()
    }

    /// A test picture: 64 x 64 blocks of the preset's colours (both lists)
    /// with Gaussian code noise, diagonal gradients through colour space in
    /// one band, and 1 % single-pixel speckles of a far colour.
    fn test_picture(p: &KeyerPreset, w: u32, h: u32, seed: u64) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
        let mut rng = SplitMix64::new(seed);
        let (wu, hu) = (w as usize, h as usize);
        let centres: Vec<[f64; 3]> = p
            .include
            .iter()
            .chain(&p.exclude)
            .map(|e| e.centre.codes())
            .collect();
        let gauss = |rng: &mut SplitMix64| {
            let u1 = rng.unit().max(1e-12);
            let u2 = rng.unit();
            (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
        };
        let mut rgb = vec![[0.0f64; 3]; wu * hu];
        for y in 0..hu {
            for x in 0..wu {
                let block = (y / 64) * 97 + (x / 64) * 31;
                let base = if y / 64 == 3 {
                    // A gradient band sweeping through the taper zones.
                    let t = x as f64 / wu as f64;
                    [
                        64.0 + 876.0 * t,
                        512.0 + 300.0 * (t - 0.5),
                        512.0 - 200.0 * (t - 0.5),
                    ]
                } else {
                    centres[block % centres.len()]
                };
                let sigma = if y / 64 == 1 { 12.0 } else { 3.0 };
                let mut c = [
                    base[0] + sigma * gauss(&mut rng),
                    base[1] + sigma * gauss(&mut rng),
                    base[2] + sigma * gauss(&mut rng),
                ];
                if rng.unit() < 0.01 {
                    c = [
                        rng.range(4.0, 1019.0),
                        rng.range(4.0, 1019.0),
                        rng.range(4.0, 1019.0),
                    ];
                }
                rgb[y * wu + x] = c;
            }
        }
        let q = |v: f64| v.round().clamp(4.0, 1019.0) as u16;
        let y: Vec<u16> = rgb.iter().map(|c| q(c[0])).collect();
        let mut cb = Vec::with_capacity(wu / 2 * hu);
        let mut cr = Vec::with_capacity(wu / 2 * hu);
        for row in 0..hu {
            for k in 0..wu / 2 {
                let c = rgb[row * wu + 2 * k];
                cb.push(q(c[1]));
                cr.push(q(c[2]));
            }
        }
        (y, cb, cr)
    }

    fn ctx(revision: u64) -> MatteContext<'static> {
        MatteContext {
            frame: FrameId(1),
            camera: None,
            preset_revision: revision,
        }
    }

    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn keyer_lut_bake_matches_cpu() {
        let g = gpu();
        let small = ImageSize {
            width: 64,
            height: 64,
        };
        let mut k = ColourKeyer::new(&g, small).unwrap();
        // Small presets: every node against the CPU bake.
        for (name, p) in [("synthetic", synthetic_preset()), ("blend", blend_preset())] {
            k.set_preset(&p).unwrap();
            assert_eq!(k.baked_revision(), Some(p.revision));
            let gpu_lut = Lut::from_nodes(k.read_lut(&g).unwrap()).unwrap();
            let cpu_lut = Lut::bake(&p);
            let d = gpu_lut.max_abs_diff(&cpu_lut);
            eprintln!(
                "keyer bake [{name}]: {} include {} exclude {} blend pairs: max |gpu - cpu| {d:.3e} over {} nodes, bake {:.1} ms (rough)",
                p.include.len(),
                p.exclude.len(),
                notele_matte::palette::blend_pairs(&p).len(),
                cpu_lut.nodes.len(),
                k.last_bake_ms().unwrap_or(0.0)
            );
            assert!(d.is_finite() && d <= BAKE_LIMIT, "{name}: {d}");
            // Something non-trivial was baked.
            assert!(cpu_lut.nodes.contains(&1.0) && cpu_lut.nodes.contains(&0.0));
        }
        // The committed preset (hundreds of blend pairs): every 97th node
        // against the CPU score, so a debug or lavapipe run stays short.
        let Some(p) = committed_preset() else {
            eprintln!("committed preset not present; not baked");
            return;
        };
        k.set_preset(&p).unwrap();
        let gpu_lut = k.read_lut(&g).unwrap();
        let pairs = notele_matte::palette::blend_pairs(&p);
        let mut d = 0.0f32;
        let mut n = 0u64;
        for iy in 0..LUT_NODES {
            for icb in 0..LUT_NODES {
                for icr in 0..LUT_NODES {
                    let i = node_index(iy, icb, icr);
                    if !i.is_multiple_of(97) {
                        continue;
                    }
                    let c = [iy as f64 * 8.0, icb as f64 * 8.0, icr as f64 * 8.0];
                    let cpu = notele_matte::palette::key_score_with_pairs(c, &p, &pairs) as f32;
                    d = d.max((gpu_lut[i] - cpu).abs());
                    n += 1;
                }
            }
        }
        eprintln!(
            "keyer bake [committed data/keyer/syn-p1.toml]: {} include {} exclude {} blend pairs: max |gpu - cpu| {d:.3e} over {n} sampled nodes (every 97th), bake {:.1} ms (rough, {})",
            p.include.len(),
            p.exclude.len(),
            pairs.len(),
            k.last_bake_ms().unwrap_or(0.0),
            g.describe()
        );
        assert!(d.is_finite() && d <= BAKE_LIMIT, "committed: {d}");
    }

    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn a_rewritten_frame_keys_exactly_as_a_fresh_upload() {
        // The render process rewrites one frame buffer per frame (M4-04):
        // after a rewrite the keyer must see exactly the new picture.
        let g = gpu();
        let raster = ImageSize {
            width: 192,
            height: 144,
        };
        let p = synthetic_preset();
        let mut k = ColourKeyer::new(&g, raster).unwrap();
        k.set_preset(&p).unwrap();
        let pic = |seed| test_picture(&p, raster.width, raster.height, seed);
        let ((y1, cb1, cr1), (y2, cb2, cr2)) = (pic(3), pic(4));
        let view = |y, cb, cr| {
            FrameView::Planar16(PlanarFrame {
                width: raster.width,
                height: raster.height,
                y,
                cb,
                cr,
            })
        };
        let (a, b) = (view(&y1, &cb1, &cr1), view(&y2, &cb2, &cr2));
        let key = |f: &Frame, k: &mut ColourKeyer| {
            let mut m = Matte::new(&g, raster).unwrap();
            k.compute(f, &ctx(p.revision), &mut m).unwrap();
            m.read_back(&g).unwrap()
        };
        let fresh_b = key(&Frame::upload(&g, &b, None).unwrap(), &mut k);
        let mut f = Frame::upload(&g, &a, None).unwrap();
        let first_a = key(&f, &mut k);
        assert_ne!(first_a, fresh_b, "the two pictures must key differently");
        let mut scratch = Vec::new();
        assert!(f.rewrite(&g, &b, &mut scratch).unwrap());
        assert_eq!(key(&f, &mut k), fresh_b);
        // A frame of another raster does not fit and is left alone.
        let small = ImageSize {
            width: 96,
            height: 72,
        };
        let (ys, cbs, crs) = test_picture(&p, small.width, small.height, 5);
        let other = FrameView::Planar16(PlanarFrame {
            width: small.width,
            height: small.height,
            y: &ys,
            cb: &cbs,
            cr: &crs,
        });
        assert!(!f.rewrite(&g, &other, &mut scratch).unwrap());
        assert_eq!(key(&f, &mut k), fresh_b);
    }

    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn keyer_layouts_agree_and_match_cpu_reference() {
        let g = gpu();
        let raster = ImageSize::HD_1080;
        let p = synthetic_preset();
        let mut k = ColourKeyer::new(&g, raster).unwrap();
        k.set_preset(&p).unwrap();
        let (y, cb, cr) = test_picture(&p, raster.width, raster.height, 11);
        let planar = PlanarFrame {
            width: raster.width,
            height: raster.height,
            y: &y,
            cb: &cb,
            cr: &cr,
        };
        let v210 = pack_v210(&planar);
        let views = [
            FrameView::Planar16(planar),
            FrameView::V210(V210Frame {
                width: raster.width,
                height: raster.height,
                bytes: &v210,
            }),
        ];
        let mut mattes = Vec::new();
        let mut ms = Vec::new();
        for v in &views {
            let f = Frame::upload(&g, v, None).unwrap();
            let mut m = Matte::new(&g, raster).unwrap();
            let stats = k.compute(&f, &ctx(p.revision), &mut m).unwrap();
            assert!(stats.paintable_in_graphics > 0.0 && stats.paintable_in_graphics < 1.0);
            mattes.push(m.read_back(&g).unwrap());
            ms.push(k.last_submission_ms().unwrap_or(0.0));
        }
        assert_eq!(mattes[0].len(), (raster.width * raster.height) as usize);
        assert!(mattes[0] == mattes[1], "Planar16 and V210 mattes differ");
        let reference = key_frame(&views[0], &Lut::bake(&p));
        let mut worst = 0.0f64;
        let mut differing = 0u64;
        for (a, b) in mattes[0].iter().zip(&reference) {
            let d = (f64::from(*a) - f64::from(*b)).abs() / 65535.0;
            if d > 0.0 {
                differing += 1;
            }
            worst = worst.max(d);
        }
        let paintable = reference.iter().filter(|v| **v >= 58982).count();
        let foreground = reference.iter().filter(|v| **v <= 6553).count();
        eprintln!(
            "keyer vs cpu reference (1080p): max |gpu - cpu| {worst:.3e} of full scale, {differing} pixels differ at all; reference paintable {paintable} foreground {foreground} of {}; keyer submission {:.2} ms planar, {:.2} ms v210 (rough, {})",
            reference.len(),
            ms[0],
            ms[1],
            g.describe()
        );
        assert!(worst <= AGREEMENT_LIMIT, "{worst}");
        assert!(paintable > 100_000 && foreground > 100_000);
    }

    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn keyer_stats_match_cpu_recount() {
        let g = gpu();
        let raster = ImageSize {
            width: 960,
            height: 542,
        };
        let p = synthetic_preset();
        let mut k = ColourKeyer::new(&g, raster).unwrap();
        k.set_preset(&p).unwrap();
        let (y, cb, cr) = test_picture(&p, raster.width, raster.height, 5);
        let planar = PlanarFrame {
            width: raster.width,
            height: raster.height,
            y: &y,
            cb: &cb,
            cr: &cr,
        };
        let view = FrameView::Planar16(planar);
        // A footprint: a disc plus a random sprinkle.
        let mut rng = SplitMix64::new(3);
        let n = (raster.width * raster.height) as usize;
        let mask: Vec<u8> = (0..n)
            .map(|i| {
                let (x, yy) = (
                    (i % raster.width as usize) as f64,
                    (i / raster.width as usize) as f64,
                );
                let inside = (x - 480.0).hypot(yy - 271.0) < 200.0;
                u8::from(inside || rng.unit() < 0.05)
            })
            .collect();
        for fp in [Some(mask.as_slice()), None] {
            let f = Frame::upload(&g, &view, fp).unwrap();
            let mut m = Matte::new(&g, raster).unwrap();
            let stats = k.compute(&f, &ctx(p.revision), &mut m).unwrap();
            let matte = m.read_back(&g).unwrap();
            let cpu = recount(&matte, fp);
            let gpu_counts = k.last_counts();
            eprintln!(
                "keyer stats ({}): gpu {gpu_counts:?} cpu {cpu:?} -> {stats:?}",
                if fp.is_some() {
                    "footprint"
                } else {
                    "whole frame"
                }
            );
            assert_eq!(gpu_counts, cpu);
            assert_eq!(stats, cpu.stats());
            if fp.is_none() {
                assert_eq!(gpu_counts.footprint, n as u64);
            } else {
                assert_eq!(
                    gpu_counts.footprint,
                    mask.iter().filter(|m| **m != 0).count() as u64
                );
            }
            assert!(gpu_counts.uncertain > 0 && gpu_counts.paintable > 0);
        }
    }

    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn keyer_refuses_unbaked_revisions_and_other_rasters() {
        let g = gpu();
        let raster = ImageSize {
            width: 64,
            height: 32,
        };
        let p = synthetic_preset();
        let mut k = ColourKeyer::new(&g, raster).unwrap();
        let (y, cb, cr) = test_picture(&p, 64, 32, 1);
        let view = FrameView::Planar16(PlanarFrame {
            width: 64,
            height: 32,
            y: &y,
            cb: &cb,
            cr: &cr,
        });
        let f = Frame::upload(&g, &view, None).unwrap();
        let mut m = Matte::new(&g, raster).unwrap();
        assert!(k.compute(&f, &ctx(p.revision), &mut m).is_err());
        k.set_preset(&p).unwrap();
        assert!(k.compute(&f, &ctx(p.revision + 1), &mut m).is_err());
        assert!(k.compute(&f, &ctx(p.revision), &mut m).is_ok());
        let mut other = Matte::new(
            &g,
            ImageSize {
                width: 64,
                height: 30,
            },
        )
        .unwrap();
        assert!(k.compute(&f, &ctx(p.revision), &mut other).is_err());
        let mut bad = p.clone();
        bad.include[0].outer[0] = 0.5;
        assert!(k.set_preset(&bad).is_err());
        assert!(Frame::upload(&g, &view, Some(&[1u8; 3])).is_err());
        assert!(
            ColourKeyer::new(
                &g,
                ImageSize {
                    width: 7,
                    height: 2
                }
            )
            .is_err()
        );
        assert_eq!(k.name(), "colour-keyer");
    }
}
