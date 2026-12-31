//! T-LOGO (ACCEPTANCE §10.4): the image is where it belongs, in the right
//! colour. GPU tests (`-- --include-ignored image`); the Mac's Metal device
//! is the developer evidence class, lavapipe in CI.

use super::{aim, gpu, graphic, overhead};
use crate::compositor::gpu::LayerBuilder;
use crate::compositor::reference::{LayerInputs, build_reference, ycbcr_codes};
use crate::compositor::{mix_planar16, mix_reference};
use crate::draw::{DrawItem, FieldGraphicsRenderer, ImageSkip};
use crate::image::{ImageStore, ImageTexels, local_to_field, texel_under_pixel};
use crate::keyer::Frame;
use crate::testimage::TestImage;
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{CrownProfile, Surface, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, SurfacePoint};
use notele_core::scene::{Anchor, AreaImage, Graphic, ImageId, Rgb709, Shape};
use notele_matte::frame::{FrameView, PlanarFrame};

/// T-LOGO (a): texel placement against the `f64` reference, px.
const TEXEL_LIMIT_PX: f64 = 0.05;
/// T-LOGO (b): fiducial centroids against their projections, px.
const FIDUCIAL_LIMIT_PX: f64 = 0.1;

/// An NCAA-style logo box (10 x 10 ft, +x half, +y side) in metres.
const BOX: [f64; 4] = [2.5908, 5.6388, 4.1910, 7.2390];

fn image_area(id: u32, anchor: Anchor, rect: [f64; 4], image: ImageId) -> Graphic {
    let mut g = graphic(
        id,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(rect[0], rect[2]),
                SurfacePoint::new(rect[1], rect[2]),
                SurfacePoint::new(rect[1], rect[3]),
                SurfacePoint::new(rect[0], rect[3]),
            ],
            image: Some(AreaImage {
                image,
                x_min_m: rect[0],
                x_max_m: rect[1],
                y_min_m: rect[2],
                y_max_m: rect[3],
            }),
        },
        2.0,
        Rgb709 {
            r: 1.0,
            g: 0.0,
            b: 1.0,
        },
    );
    g.anchor = anchor;
    g
}

/// SYN-BB-style court cameras: a broadcast position on the -y side, two
/// focal lengths, one with barrel distortion; one crowned surface.
fn court_poses() -> Vec<(&'static str, CameraModel, SurfaceModel)> {
    let crown = SurfaceModel::Crown(CrownProfile {
        crown_height_m: 0.05,
        half_width_m: 8.0,
    });
    vec![
        (
            "wide flat",
            aim(
                FieldPoint::new(0.0, -22.0, 9.0),
                FieldPoint::new(4.0, 5.5, 0.0),
                2600.0,
                0.0,
            ),
            SurfaceModel::Flat,
        ),
        (
            "tight barrel",
            aim(
                FieldPoint::new(-3.0, -24.0, 10.0),
                FieldPoint::new(4.1, 5.7, 0.0),
                7000.0,
                -0.12,
            ),
            SurfaceModel::Flat,
        ),
        (
            "wide crowned",
            aim(
                FieldPoint::new(6.0, -20.0, 8.0),
                FieldPoint::new(4.0, 5.5, 0.0),
                3000.0,
                -0.05,
            ),
            crown,
        ),
        ("overhead", overhead(4000.0), SurfaceModel::Flat),
    ]
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_image_texel_map_matches_f64_reference() {
    let g = gpu();
    let img = TestImage::generate(1, 128, 128);
    let texels = ImageTexels::from_decoded(&img.decoded());
    let mut store = ImageStore::new();
    store.insert(&g, ImageId(7), &texels).unwrap();
    let anchors = [
        Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(0.0, 0.0),
            heading_rad: 0.0,
        },
        Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(0.8, -0.4),
            heading_rad: 0.35,
        },
    ];
    let mut worst = 0.0f64;
    for (name, cam, surface) in court_poses() {
        let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
        for (k, anchor) in anchors.iter().enumerate() {
            let area = image_area(1, *anchor, BOX, ImageId(7));
            let fill = area.shape.image().copied().unwrap();
            let item = DrawItem {
                graphic: &area,
                gain: 1.0,
            };
            let (map, st) = r.draw_texel_map(&g, &cam, &surface, &item, &store).unwrap();
            assert!(st.drawn && st.image_skip.is_none(), "{name}: {st:?}");
            let (mut max_px, mut max_texel, mut n, mut misses) = (0.0f64, 0.0f64, 0usize, 0usize);
            for j in 0..map.raster.height {
                for i in 0..map.raster.width {
                    let t = map.at(i, j).unwrap();
                    if t[3] <= 0.0 {
                        continue;
                    }
                    let px = ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
                    if t[2] < 0.5 {
                        // Only pixels on the polygon's edge may fall outside
                        // the (identical) fill rectangle by f32 rounding.
                        if t[3] >= 1.0 {
                            misses += 1;
                        }
                        continue;
                    }
                    // GPU texel -> local -> field -> f64 projection -> pixel.
                    let s = f64::from(t[0]) / f64::from(img.width);
                    let v = f64::from(t[1]) / f64::from(img.height);
                    let local = SurfacePoint::new(
                        fill.x_min_m + s * (fill.x_max_m - fill.x_min_m),
                        fill.y_max_m - v * (fill.y_max_m - fill.y_min_m),
                    );
                    let field = local_to_field(anchor, local).unwrap();
                    let p = cam.project(surface.point(field)).unwrap();
                    let d = ((p.u - px.u).powi(2) + (p.v - px.v).powi(2)).sqrt();
                    max_px = max_px.max(d);
                    // And the f64 reference in texels.
                    let (rs, rt) =
                        texel_under_pixel(&cam, &surface, anchor, &fill, img.width, img.height, px)
                            .unwrap();
                    let dt =
                        ((rs - f64::from(t[0])).powi(2) + (rt - f64::from(t[1])).powi(2)).sqrt();
                    max_texel = max_texel.max(dt);
                    n += 1;
                }
            }
            eprintln!(
                "{name} anchor {k}: {n} pixels, texel placement max {max_px:.4} px ({max_texel:.4} texels), {misses} interior misses"
            );
            assert!(n > 2000, "{name}: too few pixels ({n})");
            assert_eq!(misses, 0, "{name}: interior pixels outside the fill");
            assert!(
                max_px <= TEXEL_LIMIT_PX,
                "{name} anchor {k}: {max_px} px > {TEXEL_LIMIT_PX}"
            );
            worst = worst.max(max_px);
        }
    }
    eprintln!(
        "T-LOGO (a) worst {worst:.4} px over {} poses",
        court_poses().len()
    );
}

/// Overhead at `focal` px over 100 m: `focal / 100` px per metre; the box
/// is `BOX` so a 128-texel image is `(BOX width) * px_per_m / 128` px per
/// texel.
fn overhead_scale(focal: f64) -> f64 {
    focal / 100.0
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_image_fiducials_and_edges_land_within_limit() {
    // (b) fiducial centroids in the drawn output against their f64
    // projections; (c) area edges against the analytic polygon.
    let g = gpu();
    let img = TestImage::generate(2, 128, 128);
    let texels = ImageTexels::from_decoded(&img.decoded());
    let mut store = ImageStore::new();
    store.insert(&g, ImageId(1), &texels).unwrap();
    // 4 px per texel: 128 texels over 3.048 m = 512 px -> 168 px/m -> focal 16800.
    let cam = overhead(16_800.0);
    let ppm = overhead_scale(16_800.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let anchor = Anchor::Field {
        surface: notele_core::field::SurfaceRef::Ground,
        origin: SurfacePoint::new(-4.1, -5.7),
        heading_rad: 0.0,
    };
    let area = image_area(1, anchor, BOX, ImageId(1));
    let fill = area.shape.image().copied().unwrap();
    let item = DrawItem {
        graphic: &area,
        gain: 1.0,
    };
    let (layer, st) = r
        .draw_with(&g, &cam, &SurfaceModel::Flat, &[item], &store)
        .unwrap();
    assert!(st[0].drawn && st[0].image_skip.is_none(), "{:?}", st[0]);
    let w = cam.raster.width as usize;
    let at = |i: i64, j: i64| layer.rgba[j as usize * w + i as usize];
    let fid_lum = |p: [f32; 4]| f64::from(p[0] + p[1] + p[2]) / 3.0;
    // The fiducial colour against the local background: a dark cross on a
    // light image or the reverse. Measure |lum - background| centroids.
    let mut worst = 0.0f64;
    for (c, _colour) in &img.fiducials {
        let local = SurfacePoint::new(
            fill.x_min_m + c[0] / f64::from(img.width) * (fill.x_max_m - fill.x_min_m),
            fill.y_max_m - c[1] / f64::from(img.height) * (fill.y_max_m - fill.y_min_m),
        );
        let field = local_to_field(&anchor, local).unwrap();
        let p = cam.project(FieldPoint::new(field.x, field.y, 0.0)).unwrap();
        // Window of +-9 px around the projection; background from the ring
        // 10..12 px out, which the 3-texel arms (12 px) do not reach.
        let (ci, cj) = (p.u.floor() as i64, p.v.floor() as i64);
        let mut bg = 0.0;
        let mut nb = 0.0;
        for dj in -12..=12i64 {
            for di in -12..=12i64 {
                if di.abs().max(dj.abs()) >= 10 {
                    bg += fid_lum(at(ci + di, cj + dj));
                    nb += 1.0;
                }
            }
        }
        bg /= nb;
        let (mut su, mut sv, mut sw) = (0.0, 0.0, 0.0);
        for dj in -9..=9i64 {
            for di in -9..=9i64 {
                let wgt = (fid_lum(at(ci + di, cj + dj)) - bg).abs();
                su += wgt * (f64::from((ci + di) as i32) + 0.5);
                sv += wgt * (f64::from((cj + dj) as i32) + 0.5);
                sw += wgt;
            }
        }
        assert!(sw > 0.0);
        let (u, v) = (su / sw, sv / sw);
        let d = ((u - p.u).powi(2) + (v - p.v).powi(2)).sqrt();
        eprintln!(
            "fiducial ({:.1}, {:.1}) texel: projected ({:.3}, {:.3}), centroid ({:.3}, {:.3}), {d:.4} px",
            c[0], c[1], p.u, p.v, u, v
        );
        worst = worst.max(d);
    }
    assert!(
        worst <= FIDUCIAL_LIMIT_PX,
        "fiducial centroid error {worst} px > {FIDUCIAL_LIMIT_PX}"
    );
    // (c) The area's four edges: alpha crosses 0.5 at the analytic edge.
    // Along a row through the middle, the left and right edges; along a
    // column, the top and bottom.
    let field_left = local_to_field(&anchor, SurfacePoint::new(fill.x_min_m, 5.7)).unwrap();
    let field_right = local_to_field(&anchor, SurfacePoint::new(fill.x_max_m, 5.7)).unwrap();
    let field_top = local_to_field(&anchor, SurfacePoint::new(4.1, fill.y_max_m)).unwrap();
    let field_bottom = local_to_field(&anchor, SurfacePoint::new(4.1, fill.y_min_m)).unwrap();
    let proj = |f: SurfacePoint| cam.project(FieldPoint::new(f.x, f.y, 0.0)).unwrap();
    let (pl, pr, pt, pb) = (
        proj(field_left),
        proj(field_right),
        proj(field_top),
        proj(field_bottom),
    );
    let row = pl.v.floor() as i64;
    let col = pt.u.floor() as i64;
    // Alpha ramp over the 2 px edge: the crossing is where alpha = 0.5.
    let crossing = |samples: &[(f64, f64)]| -> f64 {
        for k in 1..samples.len() {
            let (x0, a0) = samples[k - 1];
            let (x1, a1) = samples[k];
            if (a0 - 0.5) * (a1 - 0.5) <= 0.0 && a0 != a1 {
                return x0 + (0.5 - a0) / (a1 - a0) * (x1 - x0);
            }
        }
        f64::NAN
    };
    let left: Vec<(f64, f64)> = ((pl.u as i64 - 4)..(pl.u as i64 + 4))
        .map(|i| (f64::from(i as i32) + 0.5, f64::from(at(i, row)[3])))
        .collect();
    let right: Vec<(f64, f64)> = ((pr.u as i64 - 4)..(pr.u as i64 + 4))
        .map(|i| (f64::from(i as i32) + 0.5, f64::from(at(i, row)[3])))
        .collect();
    let top: Vec<(f64, f64)> = ((pt.v as i64 - 4)..(pt.v as i64 + 4))
        .map(|j| (f64::from(j as i32) + 0.5, f64::from(at(col, j)[3])))
        .collect();
    let bottom: Vec<(f64, f64)> = ((pb.v as i64 - 4)..(pb.v as i64 + 4))
        .map(|j| (f64::from(j as i32) + 0.5, f64::from(at(col, j)[3])))
        .collect();
    let edges = [
        ("left", crossing(&left), pl.u),
        ("right", crossing(&right), pr.u),
        ("top", crossing(&top), pt.v),
        ("bottom", crossing(&bottom), pb.v),
    ];
    for (name, found, want) in edges {
        eprintln!("edge {name}: alpha 0.5 at {found:.4}, analytic {want:.4}");
        assert!(
            (found - want).abs() <= FIDUCIAL_LIMIT_PX,
            "{name} edge off by {} px",
            (found - want).abs()
        );
    }
    // The image is upright: texel row 0 is at the top of the picture (the
    // transparent corner cut is at both ends, so test with a patch).
    let (r0, _) = img.patches[2]; // red patch, upper middle
    let pc = local_to_field(
        &anchor,
        SurfacePoint::new(
            fill.x_min_m
                + f64::from(r0[0] + r0[2]) / 2.0 / f64::from(img.width)
                    * (fill.x_max_m - fill.x_min_m),
            fill.y_max_m
                - f64::from(r0[1] + r0[3]) / 2.0 / f64::from(img.height)
                    * (fill.y_max_m - fill.y_min_m),
        ),
    )
    .unwrap();
    let pp = proj(pc);
    let red = at(pp.u as i64, pp.v as i64);
    assert!(red[0] > 0.99 && red[1] < 0.01 && red[2] < 0.01, "{red:?}");
    assert!(
        pp.v < pb.v && pp.v < (pt.v + pb.v) / 2.0,
        "the patch row is in the upper half"
    );
    let _ = ppm;
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_image_colour_alpha_and_chroma_match_the_references() {
    // Colour: flat gamut-edge patches within 1 code of the f64 conversion;
    // alpha ramp monotonic; the compositor's chroma at alpha edges matches
    // the SPEC 11.3 CPU reference (T-PASS machinery, both layouts).
    let g = gpu();
    let img = TestImage::generate(3, 128, 128);
    let texels = ImageTexels::from_decoded(&img.decoded());
    let mut store = ImageStore::new();
    store.insert(&g, ImageId(1), &texels).unwrap();
    let cam = overhead(16_800.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let anchor = Anchor::Field {
        surface: notele_core::field::SurfaceRef::Ground,
        origin: SurfacePoint::new(-4.1, -5.7),
        heading_rad: 0.0,
    };
    let area = image_area(1, anchor, BOX, ImageId(1));
    let fill = area.shape.image().copied().unwrap();
    let item = DrawItem {
        graphic: &area,
        gain: 1.0,
    };
    let (layer, st) = r
        .draw_with(&g, &cam, &SurfaceModel::Flat, &[item], &store)
        .unwrap();
    assert!(st[0].drawn, "{:?}", st[0]);
    let w = cam.raster.width as usize;
    let texel_to_pixel = |tx: f64, ty: f64| {
        let local = SurfacePoint::new(
            fill.x_min_m + tx / f64::from(img.width) * (fill.x_max_m - fill.x_min_m),
            fill.y_max_m - ty / f64::from(img.height) * (fill.y_max_m - fill.y_min_m),
        );
        let f = local_to_field(&anchor, local).unwrap();
        cam.project(FieldPoint::new(f.x, f.y, 0.0)).unwrap()
    };
    // Flat patches: sample the layer at the patch centre (4 px per texel,
    // the centre is 2 texels from any edge).
    for (rect, colour) in &img.patches {
        let p = texel_to_pixel(
            f64::from(rect[0] + rect[2]) / 2.0,
            f64::from(rect[1] + rect[3]) / 2.0,
        );
        let got = layer.rgba[p.v as usize * w + p.u as usize];
        let want = ycbcr_codes([
            f64::from(colour[0]) / 65535.0,
            f64::from(colour[1]) / 65535.0,
            f64::from(colour[2]) / 65535.0,
        ]);
        let have = ycbcr_codes([f64::from(got[0]), f64::from(got[1]), f64::from(got[2])]);
        for k in 0..3 {
            assert!(
                (want[k] - have[k]).abs() <= 1.0,
                "patch {colour:?}: {:?} vs {:?}",
                have,
                want
            );
        }
        assert!((got[3] - 1.0).abs() < 1e-3, "patch alpha {}", got[3]);
    }
    // Alpha ramp: output alpha falls monotonically along +x, and every
    // sample matches the bilinear filter of the ramp's texel alphas at the
    // texel coordinate actually under the sampled pixel's centre (the pixel
    // nearest a texel centre is up to 0.5 px = 0.125 texel off at 4 px per
    // texel; the texel to the ramp's right is the opaque patch, so the last
    // ramp texel reads a little above its own 1/n).
    let ramp = img.ramp;
    let y = f64::from(ramp[1] + ramp[3]) / 2.0;
    let ramp_texel_alpha = |i: i64| -> f64 {
        if i >= i64::from(ramp[2]) {
            1.0
        } else {
            1.0 - (i - i64::from(ramp[0])) as f64 / f64::from(ramp[2] - ramp[0])
        }
    };
    let mut alphas = Vec::new();
    let mut worst = 0.0f64;
    for x in ramp[0] + 1..ramp[2] {
        let tx = f64::from(x) + 0.5;
        let p = texel_to_pixel(tx, y);
        let (pu, pv) = (p.u.floor() as usize, p.v.floor() as usize);
        let got = f64::from(layer.rgba[pv * w + pu][3]);
        // Texel coordinate under the pixel centre, from the local scale.
        let px_per_texel = texel_to_pixel(tx + 1.0, y).u - p.u;
        let tx_actual = tx + ((pu as f64 + 0.5) - p.u) / px_per_texel;
        let i = (tx_actual - 0.5).floor();
        let f = tx_actual - 0.5 - i;
        let a0 = ramp_texel_alpha(i as i64);
        let a1 = ramp_texel_alpha(i as i64 + 1);
        let want = a0 * (1.0 - f) + a1 * f;
        // Tolerance: a 3 % error in the filter weight times the step between
        // the two texels being blended, plus Rgba16Float rounding. On Metal
        // the weight error is ~0.001; lavapipe shows ~0.02 at the ramp's
        // last texel, whose right neighbour is the opaque patch (step 0.97).
        let tol = 0.002 + 0.03 * (a1 - a0).abs();
        worst = worst.max(((got - want).abs() - tol).max(0.0));
        alphas.push((got, want));
    }
    assert!(
        alphas.windows(2).all(|p| p[0].0 >= p[1].0 - 1e-4),
        "alpha ramp not monotonic: {alphas:?}"
    );
    assert!(
        worst <= 0.0,
        "alpha ramp outside the bilinear reference's tolerance by {worst}: {alphas:?}"
    );
    let worst_abs = alphas
        .iter()
        .map(|(g, w)| (g - w).abs())
        .fold(0.0f64, f64::max);
    eprintln!(
        "alpha ramp: {} samples, worst {worst_abs:.4} vs the bilinear reference",
        alphas.len()
    );
    // Chroma at alpha edges: the GPU compositor against the CPU reference
    // from the same drawn layer (SPEC 11.3), on a flat video frame.
    let builder = LayerBuilder::new(&g, cam.raster).unwrap();
    let (fw, fh) = (cam.raster.width, cam.raster.height);
    let n = (fw * fh) as usize;
    let planes = (vec![400u16; n], vec![520u16; n], vec![500u16; n]);
    let video = FrameView::Planar16(PlanarFrame {
        width: fw,
        height: fh,
        y: &planes.0,
        cb: &planes.1,
        cr: &planes.2,
    });
    let cpu_layer = build_reference(&LayerInputs {
        layer: &layer,
        matte: None,
        frame: &video,
        gain: 1.0,
    })
    .unwrap();
    let frame = Frame::upload(&g, &video, None).unwrap();
    let (gpu_layer, _rb, stats) = builder
        .build_with(
            &g,
            &r,
            &cam,
            &SurfaceModel::Flat,
            &[DrawItem {
                graphic: &area,
                gain: 1.0,
            }],
            &store,
            &frame,
            None,
            1.0,
        )
        .unwrap();
    assert!(stats[0].drawn);
    assert_eq!(gpu_layer.slots(), cpu_layer.slots(), "active tiles differ");
    let grid = gpu_layer.grid();
    let mut max_alpha = 0i64;
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            if let (Some(gt), Some(ct)) = (gpu_layer.tile(col, row), cpu_layer.tile(col, row)) {
                for y in 0..crate::compositor::TILE_H {
                    for x in 0..crate::compositor::TILE_W {
                        max_alpha = max_alpha
                            .max((i64::from(gt.alpha(x, y)) - i64::from(ct.alpha(x, y))).abs());
                    }
                }
            }
        }
    }
    // Mix both layers into the frame and compare the output codes (the
    // tile words differ by the GPU's rounding path; the mixed codes are
    // what the output carries).
    let mut a = planes.clone();
    let mut b = planes.clone();
    mix_planar16(&gpu_layer, fw, fh, &mut a.0, &mut a.1, &mut a.2).unwrap();
    mix_reference(&cpu_layer, fw, fh, &mut b.0, &mut b.1, &mut b.2).unwrap();
    let diff = |p: &[u16], q: &[u16]| -> (i32, usize) {
        p.iter().zip(q).fold((0, 0), |(m, n), (x, y)| {
            let d = (i32::from(*x) - i32::from(*y)).abs();
            (m.max(d), n + usize::from(d != 0))
        })
    };
    let (dy, ny) = diff(&a.0, &b.0);
    let (dcb, ncb) = diff(&a.1, &b.1);
    let (dcr, ncr) = diff(&a.2, &b.2);
    eprintln!(
        "compositor vs reference over the image: alpha max {max_alpha} / 65535; mixed codes off: Y' max {dy} ({ny} samples), Cb max {dcb} ({ncb}), Cr max {dcr} ({ncr})"
    );
    assert!(max_alpha <= 1, "alpha differs by more than rounding");
    assert!(dy <= 1, "Y' differs by {dy} codes");
    assert!(dcb <= 1 && dcr <= 1, "chroma differs by {dcb}/{dcr} codes");
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_image_missing_leaves_the_graphic_undrawn_and_reports() {
    let g = gpu();
    let cam = overhead(4000.0);
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let anchor = Anchor::Field {
        surface: notele_core::field::SurfaceRef::Ground,
        origin: SurfacePoint::new(0.0, 0.0),
        heading_rad: 0.0,
    };
    let area = image_area(1, anchor, BOX, ImageId(9));
    let store = ImageStore::new();
    let items = [DrawItem {
        graphic: &area,
        gain: 1.0,
    }];
    let (layer, st) = r
        .draw_with(&g, &cam, &SurfaceModel::Flat, &items, &store)
        .unwrap();
    assert_eq!(st[0].image_skip, Some(ImageSkip::NotLoaded));
    assert!(!st[0].drawn);
    assert!(layer.rgba.iter().all(|p| p[3] == 0.0), "nothing drawn");
    // A bad rectangle and an unsupported surface are reported too.
    let mut bad = area.clone();
    if let Shape::Area {
        image: Some(ai), ..
    } = &mut bad.shape
    {
        ai.x_max_m = ai.x_min_m;
    }
    let (_, st) = r
        .draw_with(
            &g,
            &cam,
            &SurfaceModel::Flat,
            &[DrawItem {
                graphic: &bad,
                gain: 1.0,
            }],
            &store,
        )
        .unwrap();
    assert_eq!(st[0].image_skip, Some(ImageSkip::BadRectangle));
    // The texel debug path reports the same.
    let (map, st) = r
        .draw_texel_map(&g, &cam, &SurfaceModel::Flat, &items[0], &store)
        .unwrap();
    assert_eq!(st.image_skip, Some(ImageSkip::NotLoaded));
    assert!(map.texels.iter().all(|t| t[3] == 0.0));
}

#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_image_store_enforces_the_channel_budget() {
    let g = gpu();
    let mut store = ImageStore::new();
    let small = ImageTexels::from_decoded(&TestImage::generate(1, 32, 32).decoded());
    for k in 0..notele_core::scene::MAX_IMAGES_PER_CHANNEL {
        store.insert(&g, ImageId(k as u32), &small).unwrap();
    }
    let over = store.insert(&g, ImageId(999), &small);
    assert!(
        matches!(over, Err(crate::image::ImageError::Budget { .. })),
        "{over:?}"
    );
    // Replacing an existing id is not a new image.
    store.insert(&g, ImageId(0), &small).unwrap();
    assert_eq!(store.len(), notele_core::scene::MAX_IMAGES_PER_CHANNEL);
    assert!(store.remove(ImageId(0)));
    store.insert(&g, ImageId(999), &small).unwrap();
}
