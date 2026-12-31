//! The ground path's certified inverse lens (card t_6f038794, D-077; MB-01
//! review carry-over 2). The ground shader's eight Newton steps are used
//! for an image fill only where the plane path's certificate bounds their
//! error within `GROUND_INVERSE_TOL_PX`; elsewhere the safeguarded Newton
//! (rtsafe) is run and certified the same way, and a pixel neither
//! certifies is not a hit. GPU tests (`-- --include-ignored
//! ground_inverse`); Metal on the developer Mac, lavapipe in CI.

use super::{aim, gpu, graphic};
use crate::draw::{DrawItem, FieldGraphicsRenderer, GROUND_INVERSE_TOL_PX, ImageSkip, ground_lens};
use crate::gpu::{GpuContext, SHADER_SOURCE};
use crate::image::{ImageStore, ImageTexels, local_to_point, texel_under_pixel};
use crate::testimage::TestImage;
use notele_core::camera::{CameraModel, Projection, RadialDistortion};
use notele_core::field::{SurfaceModel, SurfaceRef};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize, SurfacePoint};
use notele_core::scene::{Anchor, AreaImage, Graphic, ImageId, Rgb709, Shape};

/// T-LOGO (a) / T-PLANE: GPU texel placement against the `f64` reference, px.
const TEXEL_LIMIT_PX: f64 = 0.05;

const WHITE: Rgb709 = Rgb709 {
    r: 1.0,
    g: 1.0,
    b: 1.0,
};

/// The lenses and focal lengths the placement tests and evaluations use
/// on air-like poses, as one envelope: T-LOGO's court poses (`eval logo`:
/// focal 2 000 to 9 000 px, k1 -0.15 to 0), T-PLANE's pose families
/// (`eval plane`: far 25 000 to 56 000 px with k1 -0.01 to 0.01, near
/// 2 000 to 6 000 px with k1 -0.06 to 0.02) and the synthetic venue lens
/// (`synth`: 1 800 to 36 000 px, k1 -0.06 to -0.002, k2 0 to 0.004, valid
/// radius 0.9). Every focal length is taken with every lens, a superset.
const ENVELOPE_FOCALS_PX: [f64; 6] = [1_800.0, 2_000.0, 4_000.0, 9_000.0, 25_000.0, 56_000.0];
const ENVELOPE_LENSES: [(f64, f64); 6] = [
    (-0.15, 0.0),
    (-0.06, 0.004),
    (-0.03, 0.002),
    (-0.012, 0.0005),
    (0.0, 0.0),
    (0.02, 0.0),
];

/// An HD camera 20 m up, 30 m back from the origin, aimed at it, with the
/// given lens and the synthetic venue's valid radius: every pixel sees the
/// ground.
fn envelope_camera(focal_px: f64, (k1, k2): (f64, f64)) -> CameraModel {
    let mut cam = aim(
        FieldPoint::new(0.0, -30.0, 20.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        focal_px,
        k1,
    );
    cam.pose.distortion = RadialDistortion { k1, k2 };
    cam.principal_point = ImagePoint::new(961.7, 538.4);
    cam.max_valid_radius = cam.pose.distortion.conditioned_radius().min(0.9);
    cam
}

/// MB-01 review R4-S1's lens (k1 = 3, k2 = -1, focal 60 px, 192 x 108,
/// principal point off the pixel grid by under an `f32` ulp), looking down
/// at the ground: the eight-step Newton does not converge on part of it.
fn r4_ground_camera() -> CameraModel {
    let mut cam = aim(
        FieldPoint::new(0.0, -1.0, 30.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        60.0,
        3.0,
    );
    cam.raster = ImageSize {
        width: 192,
        height: 108,
    };
    cam.principal_point = ImagePoint::new(96.125_000_1, 54.499_999_9);
    cam.pose.distortion = RadialDistortion { k1: 3.0, k2: -1.0 };
    cam.max_valid_radius = cam.pose.distortion.conditioned_radius().min(20.0);
    cam
}

/// MB-01 review R5-B1's ground scene: k1 = 0, k2 = 1, focal 1 px, valid
/// radius 100, 192 x 108, straight down from 10 m. A valid lens (g' >= 1);
/// the eight Newton steps from r = r_d (up to 110) do not converge on it,
/// which is how they sampled up to 110 m off target.
fn r5_ground_camera() -> CameraModel {
    let mut cam = aim(
        FieldPoint::new(0.0, 0.0, 10.0),
        FieldPoint::new(0.0, 0.0, 0.0),
        1.0,
        0.0,
    );
    cam.raster = ImageSize {
        width: 192,
        height: 108,
    };
    cam.principal_point = ImagePoint::new(96.0, 54.0);
    cam.pose.distortion = RadialDistortion { k1: 0.0, k2: 1.0 };
    cam.max_valid_radius = 100.0;
    cam
}

/// A valid HD lens the ground path cannot certify: k1 = -0.5 at 2 050 px,
/// whose raster corners reach almost to the conditioned radius (g' about
/// 0.18 there), so the certificate's worst-case rounding bound over the
/// raster exceeds half of `GROUND_INVERSE_TOL_PX`.
fn uncertifiable_camera() -> CameraModel {
    let mut cam = envelope_camera(2_050.0, (-0.5, 0.0));
    cam.principal_point = ImagePoint::new(960.0, 540.0);
    cam
}

/// An image store holding the test image on `ctx` (textures belong to one
/// device).
fn store_on(ctx: &GpuContext, img: &TestImage) -> ImageStore {
    let mut store = ImageStore::new();
    store
        .insert(ctx, ImageId(3), &ImageTexels::from_decoded(&img.decoded()))
        .unwrap();
    store
}

fn ground() -> Anchor {
    Anchor::Field {
        origin: SurfacePoint::new(0.0, 0.0),
        heading_rad: 0.0,
        surface: SurfaceRef::Ground,
    }
}

/// A ground image area over `[-h, h]^2` at the origin.
fn ground_image(h: f64) -> Graphic {
    let mut g = graphic(
        1,
        Shape::Area {
            vertices: vec![
                SurfacePoint::new(-h, -h),
                SurfacePoint::new(h, -h),
                SurfacePoint::new(h, h),
                SurfacePoint::new(-h, h),
            ],
            image: Some(AreaImage {
                image: ImageId(3),
                x_min_m: -h,
                x_max_m: h,
                y_min_m: -h,
                y_max_m: h,
            }),
        },
        1.0,
        WHITE,
    );
    g.anchor = ground();
    g
}

/// Negative-control patches of `ground_inverse`: one Newton step instead
/// of eight, and the rtsafe fallback disabled.
const ONE_STEP: (&str, &str) = (
    "for (var i = 0; i < 8; i++) {\n        let r2 = r * r;\n        let g = r * (1.0 + r2 * (f.radial.x",
    "for (var i = 0; i < 1; i++) {\n        let r2 = r * r;\n        let g = r * (1.0 + r2 * (f.radial.x",
);
const NO_FALLBACK: (&str, &str) = ("if (!ok && paint.image.z > 0.5) {", "if (false) {");

/// The production shader with only `ground_inverse` edited by `patch`
/// (every other function, the cover and texel entry points included, as
/// shipped).
fn patched_production_shader(patch: &[(&str, &str)]) -> GpuContext {
    let start = SHADER_SOURCE.find("fn ground_inverse(").unwrap();
    let end = start + SHADER_SOURCE[start..].find("\n}\n").unwrap();
    let mut src = SHADER_SOURCE.to_string();
    for (from, to) in patch {
        assert_eq!(src.matches(from).count(), 1, "{from}");
        let at = src.find(from).unwrap();
        assert!(at > start && at < end, "{from}: outside ground_inverse");
        src = src.replace(from, to);
    }
    GpuContext::with_shader_source(&src).unwrap()
}

/// The ground texel debug entry point of a test copy of the shader writes
/// the inverse's certificate instead: (certified error bound, the shader's
/// undistorted point x and y, 1 + certified + 2 fallback) at fully covered
/// pixels, 0 elsewhere. `patch` edits `ground_inverse` itself (negative
/// controls).
fn certificate_shader(patch: &[(&str, &str)]) -> GpuContext {
    let texel = "let tex = texel_under_pixel(pos.xy);\n    \
                 return vec4<f32>(tex.x, tex.y, tex.z, coverage(pos.xy, true));";
    assert_eq!(SHADER_SOURCE.matches(texel).count(), 1);
    let mut src = SHADER_SOURCE.replace(
        texel,
        "let gi = ground_inverse(frame, pos.xy);\n    \
         let flag = 1.0 + select(0.0, 1.0, gi.certified) + 2.0 * select(0.0, 1.0, gi.fallback);\n    \
         return vec4<f32>(gi.err_n, gi.n.x, gi.n.y, \
         select(0.0, flag, coverage(pos.xy, true) >= 1.0));",
    );
    for (from, to) in patch {
        assert_eq!(src.matches(from).count(), 1, "{from}");
        src = src.replace(from, to);
    }
    GpuContext::with_shader_source(&src).unwrap()
}

#[derive(Debug, Default)]
struct Certified {
    pixels: usize,
    certified: usize,
    uncertified: usize,
    fallback: usize,
    /// Largest certified bound and actual error, undistorted px (times f).
    bound_px: f64,
    actual_px: f64,
    /// Certified pixels whose actual error exceeds their bound.
    over: Vec<String>,
}

/// Every fully covered pixel of `cam` through the certificate shader,
/// against the core's `f64` inverse.
fn certify(ctx: &GpuContext, cam: &CameraModel, item: &DrawItem<'_>, img: &TestImage) -> Certified {
    let store = store_on(ctx, img);
    let r = FieldGraphicsRenderer::new(ctx, cam.raster).unwrap();
    let (map, st) = r
        .draw_texel_map(ctx, cam, &SurfaceModel::Flat, item, &store)
        .unwrap();
    assert!(st.drawn && st.image_skip.is_none(), "{st:?}");
    let f = cam.pose.ptz.focal_px;
    let w = cam.raster.width as usize;
    let mut out = Certified::default();
    for (k, t) in map.texels.iter().enumerate() {
        if t[3] < 0.5 {
            continue;
        }
        out.pixels += 1;
        if t[3] > 2.5 {
            out.fallback += 1;
        }
        let certified = (t[3] - 1.0) % 2.0 > 0.5;
        if !certified {
            out.uncertified += 1;
            continue;
        }
        out.certified += 1;
        let centre = ImagePoint::new((k % w) as f64 + 0.5, (k / w) as f64 + 0.5);
        let core = cam.try_undistort(centre).unwrap_or_else(|e| panic!("{e}"));
        let actual = (f64::from(t[1]) - core.x).hypot(f64::from(t[2]) - core.y);
        let bound = f64::from(t[0]);
        if actual > bound && out.over.len() < 10 {
            out.over.push(format!(
                "{centre:?}: error {actual:.3e} over its bound {bound:.3e}"
            ));
        }
        out.bound_px = out.bound_px.max(bound * f);
        out.actual_px = out.actual_px.max(actual * f);
    }
    out
}

/// T-LOGO (a) through the production shader: the texel each fully covered
/// pixel sampled, taken back to the ground and projected in `f64`, against
/// the pixel centre; the largest distance, px, and the pixels measured
/// (every `stride`-th row and column: the `f64` reference is the slow part
/// in a debug build; the certificate itself is checked at every pixel).
fn texel_placement(
    ctx: &GpuContext,
    cam: &CameraModel,
    area: &Graphic,
    img: &TestImage,
    store: &ImageStore,
    stride: usize,
) -> (f64, f64, usize) {
    let fill = area.shape.image().copied().unwrap();
    let r = FieldGraphicsRenderer::new(ctx, cam.raster).unwrap();
    let item = DrawItem {
        graphic: area,
        gain: 1.0,
    };
    let (map, st) = r
        .draw_texel_map(ctx, cam, &SurfaceModel::Flat, &item, store)
        .unwrap();
    assert!(st.drawn && st.image_skip.is_none(), "{st:?}");
    let (mut max_px, mut max_texel, mut n) = (0.0f64, 0.0f64, 0usize);
    for j in (0..map.raster.height).step_by(stride) {
        for i in (0..map.raster.width).step_by(stride) {
            let t = map.at(i, j).unwrap();
            if t[3] < 1.0 || t[2] < 0.5 {
                continue;
            }
            let px = ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
            let s = f64::from(t[0]) / f64::from(img.width);
            let v = f64::from(t[1]) / f64::from(img.height);
            let local = SurfacePoint::new(
                fill.x_min_m + s * (fill.x_max_m - fill.x_min_m),
                fill.y_max_m - v * (fill.y_max_m - fill.y_min_m),
            );
            let p = cam
                .project(local_to_point(&SurfaceModel::Flat, &area.anchor, local).unwrap())
                .unwrap();
            max_px = max_px.max(p.distance(px));
            let (rs, rt) = texel_under_pixel(
                cam,
                &SurfaceModel::Flat,
                &area.anchor,
                &fill,
                img.width,
                img.height,
                px,
            )
            .unwrap();
            max_texel = max_texel.max((rs - f64::from(t[0])).hypot(rt - f64::from(t[1])));
            n += 1;
        }
    }
    (max_px, max_texel, n)
}

/// The ground lens bounds (`ground_lens`): every lens and focal length of
/// the envelope is certifiable (the bound at an exact root within half the
/// tolerance), its tolerance is `GROUND_INVERSE_TOL_PX / f` rounded down to
/// `f32`; so are the two review lenses (R4-S1's and R5-B1's: at 60 px and
/// 1 px the tolerance in normalised units is wide); a lens whose raster
/// reaches near its conditioned radius at 2 050 px is not.
#[test]
fn the_ground_lens_bounds_certify_the_envelope_and_refuse_a_marginal_lens() {
    for focal in ENVELOPE_FOCALS_PX {
        for lens in ENVELOPE_LENSES {
            let cam = envelope_camera(focal, lens);
            let [_, slope, tol] = ground_lens(&cam)
                .unwrap_or_else(|| panic!("focal {focal} lens {lens:?}: not certifiable"));
            assert!(slope > 0.0);
            let want = GROUND_INVERSE_TOL_PX / focal;
            assert!(f64::from(tol) <= want && f64::from(tol) > want * (1.0 - 1e-7));
        }
    }
    assert!(ground_lens(&r4_ground_camera()).is_some());
    assert!(ground_lens(&r5_ground_camera()).is_some());
    let cam = uncertifiable_camera();
    assert!(crate::draw::plane_lens(&cam).is_some());
    assert_eq!(ground_lens(&cam), None);
}

/// The certification (card t_6f038794, the carry-over's item 3): over the
/// envelope (36 HD frames, every pixel) and the two review lenses, the
/// ground shader's undistorted point at every certified pixel is within
/// its certified bound of the core's `f64` inverse, and that bound within
/// `GROUND_INVERSE_TOL_PX` (0.02 px, undistorted); on the envelope every
/// pixel is certified by the eight Newton steps alone (no fallback, none
/// refused: what was drawn before is drawn as before); on R4-S1's and
/// R5-B1's lenses the steps do not converge on part of the raster and the
/// fallback certifies every such pixel. Through the production shader
/// every frame's image texels (on the envelope every second row and
/// column) are within T-LOGO's 0.05 px of the `f64` reference (R5-B1's had
/// been up to 110 m off). Negative controls: one
/// Newton step instead of eight, with the fallback disabled, leaves pixels
/// uncertified (the certificate sees an unconverged iterate), and with it
/// enabled the same pixels are certified by the fallback; a bound shrunk
/// 100-fold is exceeded somewhere.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_ground_inverse_is_certified_against_the_core() {
    let g = gpu();
    let img = TestImage::generate(1, 128, 128);
    let store = store_on(&g, &img);
    let area = ground_image(100.0);
    let item = DrawItem {
        graphic: &area,
        gain: 1.0,
    };
    let cert = certificate_shader(&[]);
    let (mut frames, mut pixels, mut worst_bound, mut worst_actual) = (0, 0, 0.0f64, 0.0f64);
    let mut worst_texel_px = 0.0f64;
    for focal in ENVELOPE_FOCALS_PX {
        for lens in ENVELOPE_LENSES {
            let cam = envelope_camera(focal, lens);
            let name = format!("focal {focal} k {lens:?}");
            let c = certify(&cert, &cam, &item, &img);
            assert!(c.over.is_empty(), "{name}: {}", c.over.join("\n"));
            assert_eq!((c.uncertified, c.fallback), (0, 0), "{name}: {c:?}");
            assert!(c.pixels > 1_900_000, "{name}: {c:?}");
            assert!(c.bound_px <= GROUND_INVERSE_TOL_PX, "{name}: {c:?}");
            let (texel_px, texels, n) = texel_placement(&g, &cam, &area, &img, &store, 2);
            eprintln!(
                "{name}: {} px certified, bound max {:.2e} px, actual max {:.2e} px; \
                 texels {n}, placement max {texel_px:.4} px ({texels:.4} texels)",
                c.certified, c.bound_px, c.actual_px
            );
            assert!(n >= 500_000, "{name}: {n}");
            assert!(texel_px <= TEXEL_LIMIT_PX, "{name}: {texel_px} px");
            frames += 1;
            pixels += c.certified;
            worst_bound = worst_bound.max(c.bound_px);
            worst_actual = worst_actual.max(c.actual_px);
            worst_texel_px = worst_texel_px.max(texel_px);
        }
    }
    eprintln!(
        "ground inverse envelope: {frames} frames, {pixels} pixels certified, none refused, \
         none by the fallback; bound max {worst_bound:.2e} px, actual max {worst_actual:.2e} px \
         (tolerance {GROUND_INVERSE_TOL_PX} px); texel placement max {worst_texel_px:.4} px"
    );
    // The review lenses: the fallback.
    for (name, cam) in [("R4-S1", r4_ground_camera()), ("R5-B1", r5_ground_camera())] {
        let c = certify(&cert, &cam, &item, &img);
        let (texel_px, texels, n) = texel_placement(&g, &cam, &area, &img, &store, 1);
        eprintln!(
            "{name} lens on the ground: {c:?}; texels {n}, placement max {texel_px:.4} px \
             ({texels:.4} texels)"
        );
        assert!(c.over.is_empty(), "{name}: {}", c.over.join("\n"));
        assert!(c.pixels > 15_000 && c.fallback > 0, "{name}: {c:?}");
        assert_eq!(c.uncertified, 0, "{name}: {c:?}");
        assert!(c.bound_px <= GROUND_INVERSE_TOL_PX, "{name}: {c:?}");
        assert!(
            n > 15_000 && texel_px <= TEXEL_LIMIT_PX,
            "{name}: {texel_px} px"
        );
    }
    // Negative controls.
    let (one_step, no_fallback) = (ONE_STEP, NO_FALLBACK);
    let strong = envelope_camera(1_800.0, (-0.15, 0.0));
    let blind = certify(
        &certificate_shader(&[one_step, no_fallback]),
        &strong,
        &item,
        &img,
    );
    eprintln!("control, one Newton step, no fallback: {blind:?}");
    assert!(
        blind.over.is_empty() && blind.uncertified > 1000,
        "{blind:?}"
    );
    let rescued = certify(&certificate_shader(&[one_step]), &strong, &item, &img);
    eprintln!("control, one Newton step, fallback: {rescued:?}");
    assert!(
        rescued.over.is_empty() && rescued.uncertified == 0,
        "{rescued:?}"
    );
    assert_eq!(rescued.fallback, blind.uncertified);
    let shrunk = certify(
        &certificate_shader(&[(
            "return GroundInverse(d * scale, c.x, ok, fallback);",
            "return GroundInverse(d * scale, 0.01 * c.x, ok, fallback);",
        )]),
        &r4_ground_camera(),
        &item,
        &img,
    );
    eprintln!(
        "control, bound / 100: {} pixels over their bound",
        shrunk.over.len()
    );
    assert!(
        !shrunk.over.is_empty(),
        "the comparison cannot see a bound that is too small"
    );
}

/// The production shader's per-pixel gate (review r1 F1, D-077 (d)): a
/// pixel whose inverse neither the eight steps nor the fallback certifies
/// is no hit, so the image fill is transparent there, never a wrong
/// texel. With only `ground_inverse` weakened (one Newton step, fallback
/// off) on the strongest envelope lens, the certificate copy of the same
/// patch marks the uncertified pixels; through the production cover and
/// texel entry points (a) none of them is a texel hit or painted, (b)
/// every texel that is a hit is within T-LOGO's 0.05 px of the `f64`
/// reference, and (c) a floor of pixels is still hit and painted, so a
/// frame that draws nothing cannot pass.
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_ground_inverse_gate_holds_in_the_production_shader() {
    let img = TestImage::generate(1, 128, 128);
    let area = ground_image(100.0);
    let item = DrawItem {
        graphic: &area,
        gain: 1.0,
    };
    let cam = envelope_camera(1_800.0, (-0.15, 0.0));
    let w = cam.raster.width as usize;
    // The certificate copy, same patch: per fully covered pixel, certified?
    let cert = certificate_shader(&[ONE_STEP, NO_FALLBACK]);
    let cert_store = store_on(&cert, &img);
    let (flags, st) = FieldGraphicsRenderer::new(&cert, cam.raster)
        .unwrap()
        .draw_texel_map(&cert, &cam, &SurfaceModel::Flat, &item, &cert_store)
        .unwrap();
    assert!(st.drawn && st.image_skip.is_none(), "{st:?}");
    let uncertified: Vec<usize> = (0..flags.texels.len())
        .filter(|&k| flags.texels[k][3] > 0.5 && (flags.texels[k][3] - 1.0) % 2.0 < 0.5)
        .collect();
    let covered = flags.texels.iter().filter(|t| t[3] > 0.5).count();
    assert!(
        uncertified.len() > 100_000 && covered > uncertified.len() + 500_000,
        "control: {} of {covered} covered pixels uncertified",
        uncertified.len()
    );
    // The production shader, only `ground_inverse` patched.
    let prod = patched_production_shader(&[ONE_STEP, NO_FALLBACK]);
    let store = store_on(&prod, &img);
    let r = FieldGraphicsRenderer::new(&prod, cam.raster).unwrap();
    let (map, st) = r
        .draw_texel_map(&prod, &cam, &SurfaceModel::Flat, &item, &store)
        .unwrap();
    assert!(st.drawn && st.image_skip.is_none(), "{st:?}");
    // (a) texel entry point: no uncertified pixel is a hit.
    let hits: Vec<String> = uncertified
        .iter()
        .filter(|&&k| map.texels[k][2] > 0.5)
        .map(|&k| format!("({}, {}): {:?}", k % w, k / w, map.texels[k]))
        .collect();
    assert!(
        hits.is_empty(),
        "{} of {} uncertified pixels are texel hits in the production shader, e.g. {}",
        hits.len(),
        uncertified.len(),
        hits.iter().take(3).cloned().collect::<Vec<_>>().join("; ")
    );
    // (a) cover entry points: nothing painted at an uncertified pixel.
    let (layer, st) = r
        .draw_with(&prod, &cam, &SurfaceModel::Flat, &[item], &store)
        .unwrap();
    assert!(st[0].drawn && st[0].image_skip.is_none(), "{st:?}");
    let painted_uncertified = uncertified
        .iter()
        .filter(|&&k| layer.rgba[k][3] > 0.0)
        .count();
    assert_eq!(
        painted_uncertified,
        0,
        "{painted_uncertified} of {} uncertified pixels painted by the cover pass",
        uncertified.len()
    );
    let painted = layer.rgba.iter().filter(|p| p[3] > 0.0).count();
    // (b) and (c): every texel hit against the `f64` reference, and a floor.
    let (texel_px, texels, n) = texel_placement(&prod, &cam, &area, &img, &store, 1);
    eprintln!(
        "production gate, one Newton step, no fallback: {} of {covered} covered pixels \
         uncertified, none a hit or painted; {n} texel hits, placement max {texel_px:.4} px \
         ({texels:.4} texels); {painted} px painted",
        uncertified.len()
    );
    assert!(texel_px <= TEXEL_LIMIT_PX, "texel placement {texel_px} px");
    assert_eq!(n, covered - uncertified.len(), "texel hits");
    assert!(
        n > 500_000 && painted > 500_000,
        "{n} hits, {painted} painted"
    );
}

/// A ground image on a frame whose lens the ground path cannot certify
/// (`uncertifiable_camera`): the frame is admitted (a valid lens, its view
/// region found), the image item is refused as `LensUncertified` and
/// paints nothing; a flat-colour item on the same frame is drawn (it reads
/// no inverse).
#[test]
#[ignore = "needs a GPU adapter (lavapipe in CI)"]
fn gpu_ground_image_on_an_uncertified_lens_is_refused() {
    let g = gpu();
    let img = TestImage::generate(1, 64, 64);
    let store = store_on(&g, &img);
    let cam = uncertifiable_camera();
    let r = FieldGraphicsRenderer::new(&g, cam.raster).unwrap();
    let area = ground_image(100.0);
    let (layer, st) = r
        .draw_with(
            &g,
            &cam,
            &SurfaceModel::Flat,
            &[DrawItem {
                graphic: &area,
                gain: 1.0,
            }],
            &store,
        )
        .unwrap();
    assert_eq!(st[0].image_skip, Some(ImageSkip::LensUncertified), "{st:?}");
    assert!(layer.rgba.iter().all(|p| p[3] == 0.0));
    let mut flat = ground_image(100.0);
    flat.shape = Shape::Area {
        vertices: match &area.shape {
            Shape::Area { vertices, .. } => vertices.clone(),
            _ => unreachable!(),
        },
        image: None,
    };
    let (layer, st) = r
        .draw_with(
            &g,
            &cam,
            &SurfaceModel::Flat,
            &[DrawItem {
                graphic: &flat,
                gain: 1.0,
            }],
            &store,
        )
        .unwrap();
    assert!(st[0].drawn && st[0].image_skip.is_none(), "{st:?}");
    let painted = layer.rgba.iter().filter(|p| p[3] > 0.0).count();
    eprintln!("marginal lens: image item refused (LensUncertified), flat item {painted} px");
    assert!(painted > 100_000);
}
