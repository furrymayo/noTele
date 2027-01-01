//! Drawing field graphics into a layer on the GPU (docs/SPEC.md §11.2; card
//! M1-06), offline: one call draws one frame and reads the layer back.
//!
//! Alpha here is `coverage x opacity x gain`. `gain` is the caller's product
//! of the other SPEC §11.2 factors that are not per pixel (confidence gate,
//! operator fade); the per-pixel matte and texture-through are applied by
//! the compositor (card M2-05, [`crate::compositor`]), which reads the two
//! textures this pass leaves on the GPU: the premultiplied R'G'B'A layer
//! and an auxiliary target carrying, premultiplied and blended "over" like
//! a colour, the texture-through weight `tau x alpha` (red) and the
//! under-foreground share `under x alpha` (green). Dividing by alpha gives
//! the alpha-weighted mean `tau` of the styles covering the pixel and the
//! share of its alpha that the occlusion matte applies to (`Plane`).

use crate::drape::{
    DrapeStats, DrapedOutline, EdgeKind, ShapeError, Sheet, ViewRegion, ViewRegionError,
    drape_outline, drape_outline_on, shape_outline,
};
use crate::gpu::{
    GpuContext, GpuError, f16_to_f32, f32_bytes, f32_to_f16, frame_uniform_with, u32_bytes,
};
use crate::image::{ANISOTROPY, IMAGE_FORMAT, ImageStore};
use notele_core::camera::{CameraModel, PixelUndistortError, Projection};
use notele_core::field::{MAX_RAY_RANGE_M, Surface, SurfacePlane, SurfaceRef};
use notele_core::geometry::{FieldVector, ImagePoint, ImageSize};
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Style};
use std::fmt;
use wgpu::util::DeviceExt;

/// `Paint` uniform of `field.wgsl`: eleven `vec4<f32>` (the last five are
/// the surface plane of an item on a plane and its lens bounds, zero on the
/// ground).
const PAINT_FLOATS: usize = 44;
/// The T-LOGO texel debug target (`fs_cover_texel`).
const TEXEL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

const LAYER_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
/// The second cover target: `tau x alpha` in red, alpha in alpha (so the
/// "over" blend matches the layer's), green and blue unused.
const AUX_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba16Float;
const DISTANCE_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::R16Float;
const STENCIL_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Stencil8;
/// Cleared distance: "no outline segment within reach".
const FAR_PX: f64 = 1.0e4;
/// Edge quads reach this far beyond the ramp's outer half, px.
const EDGE_QUAD_PAD_PX: f32 = 1.0;
/// Widest edge ramp accepted, px.
pub const MAX_EDGE_PX: f32 = 64.0;

/// One graphic to draw this frame.
#[derive(Clone, Copy, Debug)]
pub struct DrawItem<'a> {
    pub graphic: &'a Graphic,
    /// Product of the non-per-pixel alpha factors (gate x operator fade),
    /// `0.0..=1.0`. Zero skips the graphic.
    pub gain: f32,
}

/// Why a frame could not be drawn. Nothing is drawn when any item is bad:
/// a frame with a wrong graphic is worse than a frame without graphics.
#[derive(Clone, Debug, PartialEq)]
pub enum DrawError {
    Shape {
        graphic: GraphicId,
        error: ShapeError,
    },
    /// Colour outside `0..=1`, opacity outside `0..=1`, edge width outside
    /// `0..=MAX_EDGE_PX`, gain outside `0..=1`, or a non-finite value.
    Style {
        graphic: GraphicId,
    },
    /// The camera's raster is not the renderer's.
    RasterMismatch {
        renderer: ImageSize,
        camera: ImageSize,
    },
    /// The lens model does not cover the raster for this frame.
    NoViewRegion,
    /// The distortion inverse failed to converge at a pixel of the view
    /// region's boundary (card t_6f038794, D-077; not expected): the frame
    /// is refused with the pixel, never treated as outside the lens.
    LensNotInverted(PixelUndistortError),
    Gpu(GpuError),
}

impl fmt::Display for DrawError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DrawError::Shape { graphic, error } => write!(f, "graphic {}: {error}", graphic.0),
            DrawError::Style { graphic } => write!(
                f,
                "graphic {}: style or gain out of range (colour, opacity, gain 0..=1; edge 0..={MAX_EDGE_PX} px)",
                graphic.0
            ),
            DrawError::RasterMismatch { renderer, camera } => write!(
                f,
                "camera raster {}x{} differs from the renderer's {}x{}",
                camera.width, camera.height, renderer.width, renderer.height
            ),
            DrawError::NoViewRegion => {
                write!(f, "lens model is not valid over the raster for this frame")
            }
            DrawError::LensNotInverted(e) => write!(f, "view region: {e}"),
            DrawError::Gpu(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for DrawError {}

impl From<GpuError> for DrawError {
    fn from(e: GpuError) -> Self {
        DrawError::Gpu(e)
    }
}

/// What happened to one item.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ItemStats {
    /// Drawn (in view, gain above zero).
    pub drawn: bool,
    /// Outline vertices uploaded.
    pub vertices: usize,
    /// Anti-aliased outline edges uploaded.
    pub edges: usize,
    /// Tessellation shortfalls and the item's worst accepted chord, px
    /// (`chord_max_px`, SPEC §4.8).
    pub drape: DrapeStats,
    /// Why an image-filled item was left undrawn, if it was (SPEC §9.4:
    /// never a guess, never a block; the caller raises the alarm).
    pub image_skip: Option<ImageSkip>,
    /// Why an item on a surface plane was refused this frame, if it was
    /// (SPEC §11.2): nothing of it is drawn.
    pub plane_skip: Option<PlaneSkip>,
}

/// Why a graphic on a surface plane was not drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlaneSkip {
    /// The surface passed to the draw carries no plane with the graphic's
    /// id (for example a bare ground model).
    NoSuchPlane,
    /// The camera centre is behind the plane or in it: the face is seen
    /// from its back side, so the graphic is refused like a point behind
    /// the camera (SPEC §11.2 back-face refusal).
    BackFace,
    /// The graphic's footprint leaves the extent of the plane it is drawn
    /// on (SPEC §9.3.1; it was checked against another extent).
    OffPlane,
    /// The frame's lens gives the plane path no certified inverse
    /// ([`plane_lens`]: no finite valid radius, a raster beyond 1e6
    /// normalised units, or a radial slope that is not positive over the
    /// raster), so no plane pixel could be certified (review R3-B1).
    LensUncertified,
}

impl fmt::Display for PlaneSkip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PlaneSkip::NoSuchPlane => write!(f, "the surface carries no such plane"),
            PlaneSkip::BackFace => write!(f, "the camera is behind the plane (back face)"),
            PlaneSkip::OffPlane => write!(f, "the graphic leaves the plane's extent"),
            PlaneSkip::LensUncertified => {
                write!(f, "the frame's lens has no certified inverse for planes")
            }
        }
    }
}

/// Why an image-filled area was not drawn this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageSkip {
    /// The scene's image is not (yet) in the renderer's [`ImageStore`].
    NotLoaded,
    /// The surface has no closed form for the per-pixel unprojection
    /// (a surveyed grid, SPEC §4.2).
    SurfaceUnsupported,
    /// The fill rectangle is empty or not finite.
    BadRectangle,
    /// A ground image fill on a frame whose lens the ground path's
    /// inverse cannot certify within [`GROUND_INVERSE_TOL_PX`]
    /// ([`ground_lens`]; card t_6f038794, D-077): left undrawn rather than
    /// sampled at uncertain texels.
    LensUncertified,
}

impl fmt::Display for ImageSkip {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImageSkip::NotLoaded => write!(f, "image not loaded"),
            ImageSkip::SurfaceUnsupported => {
                write!(f, "surface has no closed form for per-pixel sampling")
            }
            ImageSkip::BadRectangle => write!(f, "image rectangle is empty or not finite"),
            ImageSkip::LensUncertified => write!(
                f,
                "the frame's lens has no inverse certified within {GROUND_INVERSE_TOL_PX} px for ground images"
            ),
        }
    }
}

/// The T-LOGO (a) debug readback: per pixel the texel coordinates the GPU
/// sampled (`[0]`, `[1]`), 1 when inside the fill rectangle (`[2]`) and
/// the polygon coverage (`[3]`); zeros where the item did not cover the
/// pixel centre (stencil outside).
#[derive(Clone, Debug, PartialEq)]
pub struct TexelMap {
    pub raster: ImageSize,
    pub texels: Vec<[f32; 4]>,
}

impl TexelMap {
    pub fn at(&self, i: u32, j: u32) -> Option<[f32; 4]> {
        if i >= self.raster.width || j >= self.raster.height {
            return None;
        }
        self.texels
            .get((j * self.raster.width + i) as usize)
            .copied()
    }
}

/// A layer read back to the CPU: premultiplied R'G'B'A, row-major, `f32`
/// values of the GPU's half floats, plus per pixel the premultiplied
/// texture-through weight `tau x alpha` and under-foreground share
/// `under x alpha` (`aux[0]`, `aux[1]`; SPEC §11.2; read by the
/// compositor's CPU reference).
#[derive(Clone, Debug, PartialEq)]
pub struct Layer {
    pub raster: ImageSize,
    pub rgba: Vec<[f32; 4]>,
    pub aux: Vec<[f32; 2]>,
}

impl Layer {
    /// Alpha of pixel `(i, j)`; `None` off the raster.
    pub fn alpha(&self, i: i64, j: i64) -> Option<f32> {
        let (w, h) = (i64::from(self.raster.width), i64::from(self.raster.height));
        if i < 0 || j < 0 || i >= w || j >= h {
            return None;
        }
        self.rgba.get((j * w + i) as usize).map(|p| p[3])
    }

    /// Alpha interpolated bilinearly between pixel centres at image
    /// position `p` (SPEC §4.4: pixel `(i, j)` is centred on
    /// `(i + 0.5, j + 0.5)`). `None` unless all four neighbours exist.
    pub fn bilinear_alpha(&self, p: ImagePoint) -> Option<f64> {
        let (x, y) = (p.u - 0.5, p.v - 0.5);
        if !(x.is_finite() && y.is_finite()) {
            return None;
        }
        let (i, j) = (x.floor(), y.floor());
        let (fx, fy) = (x - i, y - j);
        let (i, j) = (i as i64, j as i64);
        let a00 = f64::from(self.alpha(i, j)?);
        let a10 = f64::from(self.alpha(i + 1, j)?);
        let a01 = f64::from(self.alpha(i, j + 1)?);
        let a11 = f64::from(self.alpha(i + 1, j + 1)?);
        Some(
            a00 * (1.0 - fx) * (1.0 - fy)
                + a10 * fx * (1.0 - fy)
                + a01 * (1.0 - fx) * fy
                + a11 * fx * fy,
        )
    }
}

/// The shader's rows of a surface plane (`Paint::plane_*`, `field.wgsl`):
/// the base point minus the projection centre (f64, then f32; w = 1), e_u
/// with the side tolerance in w, e_v with the range cap in w, n. The
/// tolerance is the CPU's (`SurfacePlane::side_epsilon`) plus the f32
/// rounding of the shader's `n . o` (8 ulps of `|o|`), so the GPU never
/// paints a pixel the CPU would call in the face or behind it (review S2).
/// The range cap is the core's `MAX_RAY_RANGE_M`, the same range policy as
/// `SurfacePlane::intersect`; the shader judges it conservatively against
/// the physical hit distance (review R2-S1).
pub(crate) fn plane_uniform(pl: &SurfacePlane, cam: &CameraModel, lens: [f32; 2]) -> [[f32; 4]; 5] {
    let c = cam.centre();
    let o = pl.origin().minus(c);
    let eps = pl.side_epsilon(c) + 8.0 * f64::from(f32::EPSILON) * o.norm();
    let v = |f: FieldVector, w: f64| [f.x as f32, f.y as f32, f.z as f32, w as f32];
    [
        v(o, 1.0),
        v(pl.e_u(), eps),
        v(pl.e_v(), MAX_RAY_RANGE_M),
        v(pl.normal(), 0.0),
        [lens[0], lens[1], 0.0, 0.0],
    ]
}

/// The plane path's lens bounds (`Paint::plane_lens`, `field.wgsl`
/// `plane_ray`; reviews R3-B1, R4-B1): `r_hi`, an undistorted radius whose
/// distorted radius covers every pixel of the raster (the inverse of the
/// farthest raster corner, slightly enlarged, at most the frame's valid
/// radius), taken as the largest `f32` at or below that value, so the
/// endpoint the shader receives never passes the valid radius; and
/// `g'_min`, the exact minimum of the radial map's slope
/// `g'(r) = 1 + 3 k1 r^2 + 5 k2 r^4` over exactly `[0, r_hi]` (a quadratic
/// in `r^2`: its ends and its vertex), less its f64 evaluation error and
/// rounded down to an `f32`. Inside the valid radius
/// `g'_min >= MIN_RADIAL_SLOPE` (0.1) by the valid radius's definition.
/// `None` when the frame's lens cannot be certified: no finite positive
/// valid radius or focal length, a raster beyond 1e6 normalised units,
/// terms of `g` at `r_hi` beyond 1e30, or a slope minimum that is not
/// positive and finite. (A frame with no view region at all, for example a
/// non-finite lens, is refused earlier, `DrawError::NoViewRegion`.)
pub(crate) fn plane_lens(cam: &CameraModel) -> Option<[f32; 2]> {
    let valid = cam.valid_radius();
    let f = cam.pose.ptz.focal_px;
    let k = cam.pose.distortion;
    if !(valid.is_finite() && valid > 0.0 && f.is_finite() && f > 0.0) {
        return None;
    }
    let pp = cam.principal_point;
    let rd_max = cam
        .raster
        .corners()
        .iter()
        .map(|c| (c.u - pp.u).hypot(c.v - pp.v) / f)
        .fold(0.0, f64::max);
    if !(rd_max.is_finite() && rd_max <= 1e6) {
        return None;
    }
    let r_hi = match k.undistort_radius(rd_max, valid) {
        Some(r) => (r * (1.0 + 1e-4) + 1e-6).min(valid),
        None => valid,
    };
    // The endpoint the shader receives is an f32: pick it first, at or
    // below `r_hi` (so never above the valid radius), and analyse exactly
    // that value (review R4-B1: a cast rounding up enlarged the bracket
    // past the analysed interval). The per-pixel `bracketed` check covers
    // any slack lost to the rounding.
    let r_hi = f64::from(f32_at_or_below(r_hi)?);
    if r_hi <= 0.0 {
        return None;
    }
    let q = r_hi * r_hi;
    let size = r_hi * (1.0 + q * (k.k1.abs() + k.k2.abs() * q));
    if !(r_hi.is_finite() && r_hi <= 1e6 && size.is_finite() && size <= 1e30) {
        return None;
    }
    let slope = |q: f64| 1.0 + q * (3.0 * k.k1 + 5.0 * k.k2 * q);
    let mut slope_min = slope(0.0).min(slope(q));
    if k.k2 != 0.0 {
        let vertex = -3.0 * k.k1 / (10.0 * k.k2);
        if vertex > 0.0 && vertex < q {
            slope_min = slope_min.min(slope(vertex));
        }
    }
    // Less the f64 rounding of the quadratic's evaluation (4 ulps of the
    // size of its terms), then rounded down to an f32.
    let terms = 1.0 + q * (3.0 * k.k1.abs() + 5.0 * k.k2.abs() * q);
    let slope_min = slope_min - 4.0 * f64::EPSILON * terms;
    if !(slope_min.is_finite() && slope_min > 0.0) {
        return None;
    }
    let slope_min = f32_at_or_below(slope_min)?;
    if slope_min <= 0.0 {
        return None;
    }
    Some([r_hi as f32, slope_min])
}

/// The ground path's inverse-lens tolerance (card t_6f038794, D-077): the
/// shader uses an image fill's undistorted point only where its certified
/// error, times the focal length, is at most this, px (an undistorted
/// image-plane pixel). That is two fifths of T-LOGO's 0.05 px texel limit
/// at most, and the bound is worst-case rounding: measured errors are a
/// fraction of it (STATUS, t_6f038794).
pub const GROUND_INVERSE_TOL_PX: f64 = 0.02;

/// The ground path's lens bounds (`Paint::plane_lens` of a ground image
/// item, `field.wgsl` `ground_inverse`; card t_6f038794, D-077): the plane
/// path's `[r_hi, g'_min]` ([`plane_lens`]) and the tolerance
/// `GROUND_INVERSE_TOL_PX / f` in undistorted normalised units, the
/// largest `f32` at or below it. `None`, and the item is refused
/// (`ImageSkip::LensUncertified`), when the plane path's bounds are
/// unavailable or when the certificate's bound at an exact root (its
/// residual-free part, largest over the raster: `g`'s evaluation error at
/// `r_hi` and the farthest corner's distorted radius, the coordinate error
/// at the farthest corner, over `g'_min`) exceeds half the tolerance, so
/// a pixel of an accepted frame fails its certificate only through a
/// residual the shader's Newton or rtsafe leaves, never by the lens alone.
pub(crate) fn ground_lens(cam: &CameraModel) -> Option<[f32; 3]> {
    let [r_hi, slope_min] = plane_lens(cam)?;
    let f = cam.pose.ptz.focal_px;
    let k = cam.pose.distortion;
    let pp = cam.principal_point;
    let rd_max = cam
        .raster
        .corners()
        .iter()
        .map(|c| (c.u - pp.u).hypot(c.v - pp.v) / f)
        .fold(0.0, f64::max);
    // f32 unit roundoff, as in the shader.
    let u = f64::from(f32::EPSILON) / 2.0;
    let r = f64::from(r_hi);
    let q = r * r;
    let size = r * (1.0 + q * (k.k1.abs() + k.k2.abs() * q));
    // |x_d| + |y_d| <= 2 r_d at every pixel.
    let e0 = u * ((pp.u.abs() + pp.v.abs()) / f + 6.0 * rd_max);
    let bound = (8.0 * u * (size + rd_max) + 3.0 * e0 + 2.0 * u * rd_max) / f64::from(slope_min)
        + 3.0 * u * r;
    let tol_n = GROUND_INVERSE_TOL_PX / f;
    if !(bound.is_finite() && tol_n.is_finite() && bound <= 0.5 * tol_n) {
        return None;
    }
    let tol = f32_at_or_below(tol_n)?;
    (tol > 0.0).then_some([r_hi, slope_min, tol])
}

/// Which of the render's own lens certificates hold for a frame's camera
/// (card MB-04, D-077): the ground image path's ([`ground_lens`]; an image
/// item skips as `ImageSkip::LensUncertified` when it fails) and the plane
/// path's ([`plane_lens`]; a plane item skips as
/// `PlaneSkip::LensUncertified`). It exposes those existing results as they
/// are, for calibration to refuse a reference visibly; it has no arithmetic
/// or skip rule of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DrawCertificate {
    pub ground: bool,
    pub plane: bool,
}

/// The render's lens certificates for `cam` ([`DrawCertificate`]).
pub fn lens_certificate(cam: &CameraModel) -> DrawCertificate {
    DrawCertificate {
        ground: ground_lens(cam).is_some(),
        plane: plane_lens(cam).is_some(),
    }
}

/// The largest `f32` at or below `x` (round toward negative infinity);
/// `None` for a NaN, an infinity, or an `x` above `f32::MAX` or below
/// `-f32::MAX` (refused, not saturated; review R5-N2).
pub(crate) fn f32_at_or_below(x: f64) -> Option<f32> {
    let max = f64::from(f32::MAX);
    if !(x.is_finite() && (-max..=max).contains(&x)) {
        return None;
    }
    let y = x as f32;
    let y = if f64::from(y) > x { y.next_down() } else { y };
    y.is_finite().then_some(y)
}

fn style_ok(s: &Style, gain: f32) -> bool {
    let unit = |v: f32| v.is_finite() && (0.0..=1.0).contains(&v);
    unit(s.colour.r)
        && unit(s.colour.g)
        && unit(s.colour.b)
        && unit(s.opacity)
        && unit(s.texture_through)
        && unit(gain)
        && s.edge_px.is_finite()
        && (0.0..=MAX_EDGE_PX).contains(&s.edge_px)
}

/// Draws field graphics for one raster size.
pub struct FieldGraphicsRenderer {
    raster: ImageSize,
    layer: wgpu::Texture,
    layer_view: wgpu::TextureView,
    aux: wgpu::Texture,
    aux_view: wgpu::TextureView,
    distance_view: wgpu::TextureView,
    stencil_view: wgpu::TextureView,
    frame_buf: wgpu::Buffer,
    paint_layout: wgpu::BindGroupLayout,
    distance_group: wgpu::BindGroup,
    image_layout: wgpu::BindGroupLayout,
    image_sampler: wgpu::Sampler,
    /// Bound for items without an image fill: 1 x 1 transparent.
    no_image_group: wgpu::BindGroup,
    fill: wgpu::RenderPipeline,
    edge: wgpu::RenderPipeline,
    cover_inside: wgpu::RenderPipeline,
    cover_outside: wgpu::RenderPipeline,
    cover_texel: wgpu::RenderPipeline,
    /// The cover passes of items on a surface plane (`fs_cover_plane_*`):
    /// separate entry points, so the ground ones compile exactly as before
    /// the plane work (review R2-N2).
    cover_plane_inside: wgpu::RenderPipeline,
    cover_plane_outside: wgpu::RenderPipeline,
    cover_plane_texel: wgpu::RenderPipeline,
}

impl FieldGraphicsRenderer {
    pub fn new(gpu: &GpuContext, raster: ImageSize) -> Result<FieldGraphicsRenderer, GpuError> {
        let max = gpu.device.limits().max_texture_dimension_2d;
        if raster.width == 0 || raster.height == 0 || raster.width > max || raster.height > max {
            return Err(GpuError::TooLarge(format!(
                "raster {}x{} (limit {max})",
                raster.width, raster.height
            )));
        }
        let device = &gpu.device;
        let size = wgpu::Extent3d {
            width: raster.width,
            height: raster.height,
            depth_or_array_layers: 1,
        };
        let texture = |label: &str, format, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size,
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        // COPY_DST: `write_layer` uploads a hand-made layer for tests of the
        // passes that read these textures.
        let layer = texture(
            "layer",
            LAYER_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let aux = texture(
            "layer aux",
            AUX_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::COPY_SRC
                | wgpu::TextureUsages::COPY_DST
                | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let distance = texture(
            "edge distance",
            DISTANCE_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
        );
        let stencil = texture(
            "fill stencil",
            STENCIL_FORMAT,
            wgpu::TextureUsages::RENDER_ATTACHMENT,
        );
        let layer_view = layer.create_view(&wgpu::TextureViewDescriptor::default());
        let aux_view = aux.create_view(&wgpu::TextureViewDescriptor::default());
        let distance_view = distance.create_view(&wgpu::TextureViewDescriptor::default());
        let stencil_view = stencil.create_view(&wgpu::TextureViewDescriptor::default());
        let frame_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("frame"),
            size: crate::gpu::FRAME_UNIFORM_BYTES as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });

        let uniform = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::VERTEX | wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty: wgpu::BufferBindingType::Uniform,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let paint_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("frame and paint"),
            entries: &[uniform(0), uniform(1)],
        });
        let distance_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("edge distance"),
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    sample_type: wgpu::TextureSampleType::Float { filterable: false },
                    view_dimension: wgpu::TextureViewDimension::D2,
                    multisampled: false,
                },
                count: None,
            }],
        });
        let distance_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("edge distance"),
            layout: &distance_layout,
            entries: &[wgpu::BindGroupEntry {
                binding: 0,
                resource: wgpu::BindingResource::TextureView(&distance_view),
            }],
        });
        let geometry_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("geometry"),
            bind_group_layouts: &[Some(&paint_layout)],
            immediate_size: 0,
        });
        // Image fill (SPEC §11.2): the item's texture and a trilinear,
        // anisotropic sampler clamped at the edges (the shader masks the
        // outside of the fill rectangle itself).
        let image_layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("graphic image"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
            ],
        });
        let image_sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("graphic image"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            address_mode_w: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            lod_min_clamp: 0.0,
            lod_max_clamp: 32.0,
            compare: None,
            anisotropy_clamp: ANISOTROPY,
            border_color: None,
        });
        let no_image = device.create_texture_with_data(
            &gpu.queue,
            &wgpu::TextureDescriptor {
                label: Some("no image"),
                size: wgpu::Extent3d {
                    width: 1,
                    height: 1,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: IMAGE_FORMAT,
                usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
                view_formats: &[],
            },
            wgpu::util::TextureDataOrder::LayerMajor,
            &[0u8; 8],
        );
        let no_image_view = no_image.create_view(&wgpu::TextureViewDescriptor::default());
        let no_image_group = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("no image"),
            layout: &image_layout,
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&no_image_view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&image_sampler),
                },
            ],
        });
        let cover_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("cover"),
            bind_group_layouts: &[
                Some(&paint_layout),
                Some(&distance_layout),
                Some(&image_layout),
            ],
            immediate_size: 0,
        });

        let module = gpu.shader();
        let stencil_face = |compare, pass_op| wgpu::StencilFaceState {
            compare,
            fail_op: wgpu::StencilOperation::Keep,
            depth_fail_op: wgpu::StencilOperation::Keep,
            pass_op,
        };
        let stencil_state = |compare, pass_op, write_mask| wgpu::DepthStencilState {
            format: STENCIL_FORMAT,
            depth_write_enabled: None,
            depth_compare: None,
            stencil: wgpu::StencilState {
                front: stencil_face(compare, pass_op),
                back: stencil_face(compare, pass_op),
                read_mask: 0xff,
                write_mask,
            },
            bias: wgpu::DepthBiasState::default(),
        };
        let primitive = wgpu::PrimitiveState {
            topology: wgpu::PrimitiveTopology::TriangleList,
            cull_mode: None,
            ..Default::default()
        };

        let fill = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("fill"),
            layout: Some(&geometry_layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_fill"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 12,
                    step_mode: wgpu::VertexStepMode::Vertex,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3],
                })],
            },
            primitive,
            depth_stencil: Some(stencil_state(
                wgpu::CompareFunction::Always,
                wgpu::StencilOperation::Invert,
                0xff,
            )),
            multisample: wgpu::MultisampleState::default(),
            fragment: None,
            multiview_mask: None,
            cache: None,
        });

        let min_blend = wgpu::BlendComponent {
            src_factor: wgpu::BlendFactor::One,
            dst_factor: wgpu::BlendFactor::One,
            operation: wgpu::BlendOperation::Min,
        };
        let edge = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("edge distance"),
            layout: Some(&geometry_layout),
            vertex: wgpu::VertexState {
                module,
                entry_point: Some("vs_edge"),
                compilation_options: Default::default(),
                buffers: &[Some(wgpu::VertexBufferLayout {
                    array_stride: 24,
                    step_mode: wgpu::VertexStepMode::Instance,
                    attributes: &wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x3],
                })],
            },
            primitive,
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module,
                entry_point: Some("fs_edge"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format: DISTANCE_FORMAT,
                    blend: Some(wgpu::BlendState {
                        color: min_blend,
                        alpha: min_blend,
                    }),
                    write_mask: wgpu::ColorWrites::RED,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });

        let cover = |label: &str, entry: &str, compare| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&cover_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_cover"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive,
                depth_stencil: Some(stencil_state(compare, wgpu::StencilOperation::Keep, 0)),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[
                        Some(wgpu::ColorTargetState {
                            format: LAYER_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        }),
                        Some(wgpu::ColorTargetState {
                            format: AUX_FORMAT,
                            blend: Some(wgpu::BlendState::PREMULTIPLIED_ALPHA_BLENDING),
                            write_mask: wgpu::ColorWrites::ALL,
                        }),
                    ],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let cover_inside = cover(
            "cover inside",
            "fs_cover_inside",
            wgpu::CompareFunction::NotEqual,
        );
        let cover_outside = cover(
            "cover outside",
            "fs_cover_outside",
            wgpu::CompareFunction::Equal,
        );
        let cover_plane_inside = cover(
            "cover plane inside",
            "fs_cover_plane_inside",
            wgpu::CompareFunction::NotEqual,
        );
        let cover_plane_outside = cover(
            "cover plane outside",
            "fs_cover_plane_outside",
            wgpu::CompareFunction::Equal,
        );
        let texel = |label: &str, entry: &str| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&cover_layout),
                vertex: wgpu::VertexState {
                    module,
                    entry_point: Some("vs_cover"),
                    compilation_options: Default::default(),
                    buffers: &[],
                },
                primitive,
                depth_stencil: Some(stencil_state(
                    wgpu::CompareFunction::NotEqual,
                    wgpu::StencilOperation::Keep,
                    0,
                )),
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: TEXEL_FORMAT,
                        blend: None,
                        write_mask: wgpu::ColorWrites::ALL,
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        let cover_texel = texel("cover texel debug", "fs_cover_texel");
        let cover_plane_texel = texel("cover plane texel debug", "fs_cover_plane_texel");

        Ok(FieldGraphicsRenderer {
            raster,
            layer,
            layer_view,
            aux,
            aux_view,
            distance_view,
            stencil_view,
            frame_buf,
            paint_layout,
            distance_group,
            image_layout,
            image_sampler,
            no_image_group,
            fill,
            edge,
            cover_inside,
            cover_outside,
            cover_texel,
            cover_plane_inside,
            cover_plane_outside,
            cover_plane_texel,
        })
    }

    pub fn raster(&self) -> ImageSize {
        self.raster
    }

    /// The premultiplied R'G'B'A layer texture as left by the last
    /// [`FieldGraphicsRenderer::encode`] (for the compositor's passes).
    pub fn layer_view(&self) -> &wgpu::TextureView {
        &self.layer_view
    }

    /// The auxiliary texture of the last encode: `tau x alpha` in red,
    /// `under x alpha` in green (see the module doc).
    pub fn aux_view(&self) -> &wgpu::TextureView {
        &self.aux_view
    }

    /// Drapes, clips and tessellates every item for `cam` on `surface`
    /// (CPU, `f64`) without touching the GPU. An item on a surface plane is
    /// tessellated in the plane's `(u, v)` (`surface` must carry the plane,
    /// [`Surface::plane`]); one refused this frame ([`PlaneSkip`]) has an
    /// empty outline.
    pub fn prepare(
        &self,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
    ) -> Result<Vec<DrapedOutline>, DrawError> {
        Ok(self
            .prepare_items(cam, surface, items)?
            .into_iter()
            .map(|(d, _)| d)
            .collect())
    }

    fn prepare_items(
        &self,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
    ) -> Result<Vec<(DrapedOutline, Option<PlaneSkip>)>, DrawError> {
        if cam.raster != self.raster {
            return Err(DrawError::RasterMismatch {
                renderer: self.raster,
                camera: cam.raster,
            });
        }
        let region = ViewRegion::try_for_frame(cam).map_err(|e| match e {
            ViewRegionError::OutsideValidRadius => DrawError::NoViewRegion,
            ViewRegionError::NotInverted(px) => DrawError::LensNotInverted(px),
        })?;
        let mut out = Vec::with_capacity(items.len());
        for item in items {
            let g = item.graphic;
            if !style_ok(&g.style, item.gain) {
                return Err(DrawError::Style { graphic: g.id });
            }
            let shape = |error| DrawError::Shape {
                graphic: g.id,
                error,
            };
            let o = shape_outline(&g.anchor, &g.shape).map_err(shape)?;
            match g.surface() {
                Some(SurfaceRef::Plane(id)) => match surface.plane(&id) {
                    None => out.push((DrapedOutline::default(), Some(PlaneSkip::NoSuchPlane))),
                    // Back-face refusal: n . (C - p) <= 0.
                    Some(pl) if !pl.faces(cam.centre()) => {
                        out.push((DrapedOutline::default(), Some(PlaneSkip::BackFace)));
                    }
                    // Never drawn past the plane it is drawn on (a graphic
                    // checked against another extent, review B3).
                    Some(pl) if g.plane_extent_error(pl).is_some() => {
                        out.push((DrapedOutline::default(), Some(PlaneSkip::OffPlane)));
                    }
                    // No certified inverse lens for the plane path (review
                    // R3-B1): refused, never painted on trust.
                    Some(_) if plane_lens(cam).is_none() => {
                        out.push((DrapedOutline::default(), Some(PlaneSkip::LensUncertified)));
                    }
                    Some(pl) => out.push((
                        drape_outline_on(cam, Sheet::Plane(pl), &region, &o).map_err(shape)?,
                        None,
                    )),
                },
                _ => out.push((
                    drape_outline(cam, surface, &region, &o).map_err(shape)?,
                    None,
                )),
            }
        }
        Ok(out)
    }

    /// Draws one frame and reads the layer back. Items are composited in
    /// order, each over the ones before (premultiplied "over"). Image fills
    /// find their textures in `images`; an item whose image is not there
    /// is left undrawn (`ItemStats::image_skip`).
    pub fn draw_with(
        &self,
        gpu: &GpuContext,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
        images: &ImageStore,
    ) -> Result<(Layer, Vec<ItemStats>), DrawError> {
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("field graphics"),
            });
        let stats = self.encode_with(gpu, &mut enc, cam, surface, items, images)?;
        let layer = self.read_layer(gpu, enc)?;
        Ok((layer, stats))
    }

    /// [`FieldGraphicsRenderer::draw_with`] without images: flat-colour
    /// graphics only; an image-filled item is left undrawn.
    pub fn draw(
        &self,
        gpu: &GpuContext,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
    ) -> Result<(Layer, Vec<ItemStats>), DrawError> {
        self.draw_with(gpu, cam, surface, items, &ImageStore::new())
    }

    /// [`FieldGraphicsRenderer::encode_with`] without images.
    pub fn encode(
        &self,
        gpu: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
    ) -> Result<Vec<ItemStats>, DrawError> {
        self.encode_with(gpu, enc, cam, surface, items, &ImageStore::new())
    }

    /// Records the drawing of one frame into `enc` (clear, then every item
    /// in order, each over the ones before) without submitting; the layer
    /// and `tau x alpha` textures hold the result once `enc` has run. The
    /// compositor appends its own passes to the same encoder.
    pub fn encode_with(
        &self,
        gpu: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
        images: &ImageStore,
    ) -> Result<Vec<ItemStats>, DrawError> {
        let clear = |view| {
            Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })
        };
        enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear layer"),
            color_attachments: &[clear(&self.layer_view), clear(&self.aux_view)],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        self.encode_items(gpu, enc, cam, surface, items, images, None)
    }

    /// T-LOGO (a): draws `item` alone and reads back, per pixel inside its
    /// polygon, the texel coordinates the GPU sampled (`fs_cover_texel`)
    /// instead of colour. The layer textures are not touched.
    pub fn draw_texel_map(
        &self,
        gpu: &GpuContext,
        cam: &CameraModel,
        surface: &dyn Surface,
        item: &DrawItem<'_>,
        images: &ImageStore,
    ) -> Result<(TexelMap, ItemStats), DrawError> {
        let size = wgpu::Extent3d {
            width: self.raster.width,
            height: self.raster.height,
            depth_or_array_layers: 1,
        };
        let target = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("texel debug"),
            size,
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: TEXEL_FORMAT,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let view = target.create_view(&wgpu::TextureViewDescriptor::default());
        let mut enc = gpu
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("texel debug"),
            });
        enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("clear texel debug"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::TRANSPARENT),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
        let stats = self.encode_items(
            gpu,
            &mut enc,
            cam,
            surface,
            std::slice::from_ref(item),
            images,
            Some(&view),
        )?;
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bpr = self.raster.width * 16;
        let padded = bpr.div_ceil(align) * align;
        let bytes_len = u64::from(padded) * u64::from(self.raster.height);
        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("texel readback"),
            size: bytes_len,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &staging,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(padded),
                    rows_per_image: Some(self.raster.height),
                },
            },
            size,
        );
        gpu.queue.submit([enc.finish()]);
        let bytes = gpu.map_staging(&staging)?;
        let mut texels = Vec::with_capacity((self.raster.width * self.raster.height) as usize);
        for row in bytes.chunks_exact(padded as usize) {
            for px in row[..bpr as usize].as_chunks::<16>().0 {
                let c = |k: usize| {
                    f32::from_le_bytes([px[4 * k], px[4 * k + 1], px[4 * k + 2], px[4 * k + 3]])
                };
                texels.push([c(0), c(1), c(2), c(3)]);
            }
        }
        let st = stats.into_iter().next().unwrap_or_default();
        Ok((
            TexelMap {
                raster: self.raster,
                texels,
            },
            st,
        ))
    }

    /// The per-item passes. With `texel_target`, the cover pass writes
    /// texel coordinates to it instead of colour to the layer.
    #[allow(clippy::too_many_arguments)]
    fn encode_items(
        &self,
        gpu: &GpuContext,
        enc: &mut wgpu::CommandEncoder,
        cam: &CameraModel,
        surface: &dyn Surface,
        items: &[DrawItem<'_>],
        images: &ImageStore,
        texel_target: Option<&wgpu::TextureView>,
    ) -> Result<Vec<ItemStats>, DrawError> {
        let prepared = self.prepare_items(cam, surface, items)?;
        let device = &gpu.device;
        let quadric = surface.quadric();
        gpu.queue.write_buffer(
            &self.frame_buf,
            0,
            &f32_bytes(&frame_uniform_with(cam, quadric.map_or(0.0, |q| q.k_per_m))),
        );
        let (w, h) = (f64::from(self.raster.width), f64::from(self.raster.height));
        let mut stats = Vec::with_capacity(items.len());
        for (item, (d, plane_skip)) in items.iter().zip(&prepared) {
            let mut st = ItemStats {
                drape: d.stats,
                plane_skip: *plane_skip,
                ..Default::default()
            };
            let style = item.graphic.style;
            let band = 0.5 * style.edge_px + EDGE_QUAD_PAD_PX;
            let bounds = d.image_bounds().map(|b| {
                let pad = f64::from(band) + 1.0;
                [
                    (b[0] - pad).max(0.0),
                    (b[1] - pad).max(0.0),
                    (b[2] + pad).min(w),
                    (b[3] + pad).min(h),
                ]
            });
            let Some(bounds) = bounds.filter(|b| b[0] < b[2] && b[1] < b[3]) else {
                stats.push(st);
                continue;
            };
            if d.is_empty() || item.gain == 0.0 || style.opacity == 0.0 {
                stats.push(st);
                continue;
            }
            // Image fill (SPEC §9.1, §11.2): the texture, the anchor frame
            // and the rectangle; or the reasons the item is left undrawn.
            let mut fill_rows = [[0.0f32; 4], [0.0; 4], [1.0, 1.0, 0.0, 0.0]];
            // The plane of every item on a plane (SPEC §11.2; reviews B2,
            // R2-B1, R2-S1): its base point relative to the projection
            // centre (made camera-relative in f64; w = 1 marks a plane),
            // e_u (w: the shader's side tolerance, m), e_v (w: the range
            // cap, m) and the visible normal, drawn by the plane cover
            // passes. Those paint only pixels whose ray certainly meets the
            // face from its front within range, for flat colour and image
            // fills alike. Ground items keep zero rows and the ground
            // passes, unchanged.
            let mut plane_rows = [[0.0f32; 4]; 5];
            let mut on_plane = false;
            if let Some(pl) = item
                .graphic
                .surface()
                .and_then(|on| on.plane().copied())
                .and_then(|id| surface.plane(&id))
            {
                let Some(lens) = plane_lens(cam) else {
                    st.plane_skip = Some(PlaneSkip::LensUncertified);
                    stats.push(st);
                    continue;
                };
                plane_rows = plane_uniform(pl, cam, lens);
                on_plane = true;
            }
            let mut image_group: Option<wgpu::BindGroup> = None;
            if let Some(ai) = item.graphic.shape.image() {
                let Anchor::Field {
                    origin,
                    heading_rad,
                    surface: on,
                } = item.graphic.anchor
                else {
                    stats.push(st);
                    continue;
                };
                if !ai.is_valid() {
                    st.image_skip = Some(ImageSkip::BadRectangle);
                    stats.push(st);
                    continue;
                }
                if on.is_ground() && quadric.is_none() {
                    st.image_skip = Some(ImageSkip::SurfaceUnsupported);
                    stats.push(st);
                    continue;
                }
                let Some(tex) = images.get(ai.image) else {
                    st.image_skip = Some(ImageSkip::NotLoaded);
                    stats.push(st);
                    continue;
                };
                // The ground path's certified inverse lens (card t_6f038794,
                // D-077): its bounds and tolerance, or the item is refused.
                if on.is_ground() {
                    let Some(lens) = ground_lens(cam) else {
                        st.image_skip = Some(ImageSkip::LensUncertified);
                        stats.push(st);
                        continue;
                    };
                    plane_rows[4] = [lens[0], lens[1], lens[2], 0.0];
                }
                let (s, c) = heading_rad.sin_cos();
                fill_rows = [
                    [origin.x as f32, origin.y as f32, c as f32, s as f32],
                    [
                        ai.x_min_m as f32,
                        ai.x_max_m as f32,
                        ai.y_min_m as f32,
                        ai.y_max_m as f32,
                    ],
                    [tex.width as f32, tex.height as f32, 1.0, 0.0],
                ];
                image_group = Some(device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("graphic image"),
                    layout: &self.image_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&tex.view),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&self.image_sampler),
                        },
                    ],
                }));
            }
            let rel32: Vec<f32> = d.rel.iter().flat_map(|r| r.map(|c| c as f32)).collect();
            let n = d.rel.len();
            let mut fan: Vec<u32> = Vec::with_capacity(3 * n);
            for i in 1..n - 1 {
                fan.extend_from_slice(&[0, i as u32, (i + 1) as u32]);
            }
            // Only outline edges get the anti-aliased ramp: clip edges lie
            // off the picture and a ring's two seam edges cancel in the fill.
            let mut edges: Vec<f32> = Vec::new();
            for i in 0..n {
                if d.kinds[i] == EdgeKind::Outline {
                    let j = (i + 1) % n;
                    edges.extend(d.rel[i].iter().chain(d.rel[j].iter()).map(|c| *c as f32));
                }
            }
            st.drawn = true;
            st.vertices = n;
            st.edges = edges.len() / 6;
            let mut paint = Vec::with_capacity(PAINT_FLOATS);
            paint.extend_from_slice(&[
                style.colour.r,
                style.colour.g,
                style.colour.b,
                style.opacity * item.gain,
                style.edge_px,
                band,
                style.texture_through,
                match item.graphic.plane {
                    Plane::UnderForeground => 1.0,
                    Plane::OverAll => 0.0,
                },
                bounds[0] as f32,
                bounds[1] as f32,
                bounds[2] as f32,
                bounds[3] as f32,
            ]);
            for row in fill_rows.iter().chain(&plane_rows) {
                paint.extend_from_slice(row);
            }
            debug_assert_eq!(paint.len(), PAINT_FLOATS);
            let init = |label: &str, bytes: &[u8], usage| {
                device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
                    label: Some(label),
                    contents: bytes,
                    usage,
                })
            };
            let vbuf = init("outline", &f32_bytes(&rel32), wgpu::BufferUsages::VERTEX);
            let ibuf = init("fan", &u32_bytes(&fan), wgpu::BufferUsages::INDEX);
            let ebuf = (!edges.is_empty())
                .then(|| init("edges", &f32_bytes(&edges), wgpu::BufferUsages::VERTEX));
            let pbuf = init("paint", &f32_bytes(&paint), wgpu::BufferUsages::UNIFORM);
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("frame and paint"),
                layout: &self.paint_layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: self.frame_buf.as_entire_binding(),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: pbuf.as_entire_binding(),
                    },
                ],
            });
            let stencil_attachment = |load| wgpu::RenderPassDepthStencilAttachment {
                view: &self.stencil_view,
                depth_ops: None,
                stencil_ops: Some(wgpu::Operations {
                    load,
                    store: wgpu::StoreOp::Store,
                }),
            };
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("fill"),
                    color_attachments: &[],
                    depth_stencil_attachment: Some(stencil_attachment(wgpu::LoadOp::Clear(0))),
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                rp.set_pipeline(&self.fill);
                rp.set_bind_group(0, &group, &[]);
                rp.set_vertex_buffer(0, vbuf.slice(..));
                rp.set_index_buffer(ibuf.slice(..), wgpu::IndexFormat::Uint32);
                rp.draw_indexed(0..fan.len() as u32, 0, 0..1);
            }
            {
                let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("edge distance"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &self.distance_view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color {
                                r: FAR_PX,
                                g: 0.0,
                                b: 0.0,
                                a: 0.0,
                            }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    depth_stencil_attachment: None,
                    timestamp_writes: None,
                    occlusion_query_set: None,
                    multiview_mask: None,
                });
                if let Some(ebuf) = &ebuf {
                    rp.set_pipeline(&self.edge);
                    rp.set_bind_group(0, &group, &[]);
                    rp.set_vertex_buffer(0, ebuf.slice(..));
                    rp.draw(0..6, 0..(edges.len() / 6) as u32);
                }
            }
            {
                let attach = |view| {
                    Some(wgpu::RenderPassColorAttachment {
                        view,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Load,
                            store: wgpu::StoreOp::Store,
                        },
                    })
                };
                let image_group = image_group.as_ref().unwrap_or(&self.no_image_group);
                match texel_target {
                    None => {
                        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("cover"),
                            color_attachments: &[attach(&self.layer_view), attach(&self.aux_view)],
                            depth_stencil_attachment: Some(stencil_attachment(wgpu::LoadOp::Load)),
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        rp.set_bind_group(0, &group, &[]);
                        rp.set_bind_group(1, &self.distance_group, &[]);
                        rp.set_bind_group(2, image_group, &[]);
                        rp.set_stencil_reference(0);
                        let (inside, outside) = if on_plane {
                            (&self.cover_plane_inside, &self.cover_plane_outside)
                        } else {
                            (&self.cover_inside, &self.cover_outside)
                        };
                        rp.set_pipeline(inside);
                        rp.draw(0..6, 0..1);
                        rp.set_pipeline(outside);
                        rp.draw(0..6, 0..1);
                    }
                    Some(target) => {
                        let mut rp = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                            label: Some("cover texel debug"),
                            color_attachments: &[attach(target)],
                            depth_stencil_attachment: Some(stencil_attachment(wgpu::LoadOp::Load)),
                            timestamp_writes: None,
                            occlusion_query_set: None,
                            multiview_mask: None,
                        });
                        rp.set_bind_group(0, &group, &[]);
                        rp.set_bind_group(1, &self.distance_group, &[]);
                        rp.set_bind_group(2, image_group, &[]);
                        rp.set_stencil_reference(0);
                        rp.set_pipeline(if on_plane {
                            &self.cover_plane_texel
                        } else {
                            &self.cover_texel
                        });
                        rp.draw(0..6, 0..1);
                    }
                }
            }
            stats.push(st);
        }
        Ok(stats)
    }

    /// Replaces the layer and auxiliary textures with `layer` (as half
    /// floats, round to nearest even), as if an encode had drawn exactly
    /// it. For tests and tools that run the compositor's passes on a
    /// hand-made layer; the next [`FieldGraphicsRenderer::encode`] clears
    /// it. The write is queued and runs before later submissions.
    pub fn write_layer(&self, gpu: &GpuContext, layer: &Layer) -> Result<(), DrawError> {
        let pixels = (self.raster.width * self.raster.height) as usize;
        if layer.raster != self.raster || layer.rgba.len() != pixels || layer.aux.len() != pixels {
            return Err(DrawError::RasterMismatch {
                renderer: self.raster,
                camera: layer.raster,
            });
        }
        let mut rgba = Vec::with_capacity(pixels * 8);
        for p in &layer.rgba {
            for c in p {
                rgba.extend_from_slice(&f32_to_f16(*c).to_le_bytes());
            }
        }
        let mut aux = Vec::with_capacity(pixels * 8);
        for p in &layer.aux {
            for c in [p[0], p[1], 0.0, 0.0] {
                aux.extend_from_slice(&f32_to_f16(c).to_le_bytes());
            }
        }
        let extent = wgpu::Extent3d {
            width: self.raster.width,
            height: self.raster.height,
            depth_or_array_layers: 1,
        };
        for (texture, bytes) in [(&self.layer, &rgba), (&self.aux, &aux)] {
            gpu.queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                bytes,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(self.raster.width * 8),
                    rows_per_image: Some(self.raster.height),
                },
                extent,
            );
        }
        Ok(())
    }

    /// Reads the layer and `tau x alpha` textures back after `enc` has
    /// drawn them (submits `enc`).
    pub fn read_layer(
        &self,
        gpu: &GpuContext,
        mut enc: wgpu::CommandEncoder,
    ) -> Result<Layer, GpuError> {
        let align = wgpu::COPY_BYTES_PER_ROW_ALIGNMENT;
        let bpr = self.raster.width * 8;
        let padded = bpr.div_ceil(align) * align;
        let size = u64::from(padded) * u64::from(self.raster.height);
        let staging = gpu.device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("layer readback"),
            size: 2 * size,
            usage: wgpu::BufferUsages::MAP_READ | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let extent = wgpu::Extent3d {
            width: self.raster.width,
            height: self.raster.height,
            depth_or_array_layers: 1,
        };
        for (texture, offset) in [(&self.layer, 0), (&self.aux, size)] {
            enc.copy_texture_to_buffer(
                wgpu::TexelCopyTextureInfo {
                    texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                wgpu::TexelCopyBufferInfo {
                    buffer: &staging,
                    layout: wgpu::TexelCopyBufferLayout {
                        offset,
                        bytes_per_row: Some(padded),
                        rows_per_image: Some(self.raster.height),
                    },
                },
                extent,
            );
        }
        gpu.queue.submit([enc.finish()]);
        let bytes = gpu.map_staging(&staging)?;
        let pixels = (self.raster.width * self.raster.height) as usize;
        let mut rgba = Vec::with_capacity(pixels);
        let mut aux = Vec::with_capacity(pixels);
        let (layer_bytes, aux_bytes) = bytes.split_at(size as usize);
        for row in layer_bytes.chunks_exact(padded as usize) {
            for px in row[..bpr as usize].as_chunks::<8>().0 {
                let c = |k: usize| f16_to_f32(u16::from_le_bytes([px[2 * k], px[2 * k + 1]]));
                rgba.push([c(0), c(1), c(2), c(3)]);
            }
        }
        for row in aux_bytes.chunks_exact(padded as usize) {
            for px in row[..bpr as usize].as_chunks::<8>().0 {
                let c = |k: usize| f16_to_f32(u16::from_le_bytes([px[2 * k], px[2 * k + 1]]));
                aux.push([c(0), c(1)]);
            }
        }
        Ok(Layer {
            raster: self.raster,
            rgba,
            aux,
        })
    }
}
