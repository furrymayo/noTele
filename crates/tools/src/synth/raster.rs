//! The CPU renderer (card M1-04, D4): per frame, per motion-blur subframe,
//! cast the pixel-corner rays once, clip every nearby marking against each
//! pixel's footprint (exact area coverage, [`super::coverage`]), shade the
//! turf, dressing and paint, add shadows, supersample the occluders near
//! their image boxes, and average the subframes over the shutter. With a
//! court (card M2-11, D-038) the floor is hardwood under indoor lights, the
//! lines take the court's colours, and the gloss pass adds mirrored,
//! darkened and blurred reflections of players and lights (supersampled
//! inside the mirrored occluders' image boxes), which go to the reflection
//! mask and never to the matte.
//!
//! One coverage function serves the full render and the clean measurement
//! render ([`Shading::Clean`]); only shading inputs differ (D4.3). Every
//! pixel is a pure function of `(spec, frame, pixel)`: rows are rendered in
//! fixed bands of [`BAND_ROWS`] rows whatever the thread count, so the
//! output bytes do not depend on threads (D11).

use super::court::{self, CourtSpec};
use super::coverage::{
    Bbox, Clipper, FieldDims, Paint, PaintLayer, Quad, SpatialIndex, Xy, build_paints, field_dims,
};
use super::hash::{self, Stream};
use super::shot::{OccluderSpec, OccluderState, ShotSpec, frame_time_s};
use notele_core::camera::{CameraModel, Projection, Ptz, RadialDistortion};
use notele_core::field::{FieldModel, Surface};
use notele_core::geometry::{FieldPoint, FieldRay, FieldVector, ImagePoint, ImageSize, Rotation};
use notele_render::testimage::TestImage;
use std::sync::{Mutex, mpsc};

/// Footprints with a side longer than this (near the horizon) are not
/// clipped as quads; paint there is supersampled instead (D4.1).
pub const MAX_FOOTPRINT_EDGE_M: f64 = 1.0;
/// Supersampling grid of the fallback: 16 x 16 exact ray casts per pixel.
pub const FALLBACK_GRID: u32 = 16;
/// Stratified samples per side for occluder pixels (4 x 4 per subframe).
pub const OCCLUDER_GRID: u32 = 4;
/// Stratified samples per side for the gloss reflections of occluders
/// (card M2-11; 4 x 4 per subframe inside the mirrored occluders' boxes).
pub const REFLECT_GRID: u32 = 4;
/// Rows per work band; fixed so thread count cannot change any byte.
pub const BAND_ROWS: u32 = 8;
/// Clean-pass turf: a grey whose Y' code is exactly 152 (`876 * 88/876`),
/// so a zero-coverage pixel recovers coverage exactly 0 (D7).
pub const CLEAN_TURF_RGB: [f64; 3] = [88.0 / 876.0; 3];
/// Clean-pass paint: white, Y' code exactly 940.
pub const CLEAN_PAINT_RGB: [f64; 3] = [1.0; 3];
/// Margin added around an occluder's projected box, pixels.
const OCCLUDER_BOX_MARGIN_PX: f64 = 3.0;

/// A rectangle of the raster to render (tests render small regions).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window {
    pub x0: u32,
    pub y0: u32,
    pub width: u32,
    pub height: u32,
}

impl Window {
    pub fn full(raster: ImageSize) -> Window {
        Window {
            x0: 0,
            y0: 0,
            width: raster.width,
            height: raster.height,
        }
    }

    pub fn pixels(&self) -> usize {
        self.width as usize * self.height as usize
    }
}

/// Which pass is being rendered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shading {
    /// Turf variation, stripes, texture, dressing, shadows, occluders,
    /// motion blur (noise is added later, in the code domain).
    Full,
    /// Uniform turf, white paint, nothing else, one subframe at `t_s` (D7).
    Clean,
}

/// A shot plus everything derived from it that the renderer needs.
pub struct Scene<'a> {
    pub spec: &'a ShotSpec,
    pub field: &'a FieldModel,
    pub paints: Vec<Paint>,
    pub index: SpatialIndex,
    /// Field dimensions derived from the markings (for suite builders).
    #[allow(dead_code, reason = "for card M1-05's suite builder")]
    pub dims: FieldDims,
    /// The test images of the image logos (card M2-14), in dressing order;
    /// `Paint::image` indexes this.
    pub images: Vec<TestImage>,
}

impl<'a> Scene<'a> {
    pub fn new(spec: &'a ShotSpec, field: &'a FieldModel) -> Scene<'a> {
        let paints = build_paints(field, &spec.dressing, spec.court.as_ref());
        let index = SpatialIndex::build(&paints, &field.extent, 1.0);
        let images = spec
            .image_logos()
            .into_iter()
            .map(|(seed, w, h)| TestImage::generate(seed, w, h))
            .collect();
        Scene {
            spec,
            field,
            paints,
            index,
            dims: field_dims(field),
            images,
        }
    }
}

/// Bilinear sample of a test image at texel coordinates `(u, v)` (texel
/// `(i, j)` centred on `(i + 0.5, j + 0.5)`), clamped to the edge; straight
/// R'G'B'A in `0..1`.
pub fn sample_image(img: &TestImage, u: f64, v: f64) -> [f64; 4] {
    let (w, h) = (i64::from(img.width), i64::from(img.height));
    let (x, y) = (u - 0.5, v - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let texel = |i: i64, j: i64| -> [f64; 4] {
        let i = i.clamp(0, w - 1);
        let j = j.clamp(0, h - 1);
        img.rgba[(j * w + i) as usize].map(|c| f64::from(c) / 65535.0)
    };
    let (x0, y0) = (x0 as i64, y0 as i64);
    let (a, b, c, d) = (
        texel(x0, y0),
        texel(x0 + 1, y0),
        texel(x0, y0 + 1),
        texel(x0 + 1, y0 + 1),
    );
    let mut out = [0.0; 4];
    for k in 0..4 {
        let top = a[k] * (1.0 - fx) + b[k] * fx;
        let bottom = c[k] * (1.0 - fx) + d[k] * fx;
        out[k] = top * (1.0 - fy) + bottom * fy;
    }
    out
}

/// The colour and alpha an image logo contributes at floor point `c`:
/// the image spans the paint's box, column `u` along `+x`, row `v` toward
/// `-y` (SPEC §9.1, `AreaImage::texel`).
fn image_logo_rgba(scene: &Scene<'_>, p: &Paint, c: Xy) -> Option<[f64; 4]> {
    let img = scene.images.get(usize::from(p.image?))?;
    let b = &p.bbox;
    let s = (c.x - b.x0) / (b.x1 - b.x0);
    let t = (b.y1 - c.y) / (b.y1 - b.y0);
    Some(sample_image(
        img,
        s * f64::from(img.width),
        t * f64::from(img.height),
    ))
}

/// Non-zero paint coverage of one paint on one pixel (clean pass only).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Touch {
    /// Row-major index within the rendered window.
    pub pixel: u32,
    /// Index into `Scene::paints`.
    pub paint: u16,
    pub coverage: f64,
}

/// One rendered frame (or window of it), before colour conversion.
#[derive(Clone, Debug, PartialEq)]
pub struct FrameOut {
    pub frame: u32,
    pub t_s: f64,
    pub window: Window,
    /// Gamma-encoded R'G'B' per pixel, row-major, averaged over subframes.
    pub rgb: Vec<[f64; 3]>,
    /// Occluder weight per pixel, `(1/K) Σ m_s` (D5).
    pub matte: Vec<f64>,
    /// Reflection mask per pixel (card M2-11, D-038 d): the share of the
    /// pixel's light that is reflection of players or lights, `(1/K) Σ r_s`.
    /// Empty without a court. Never part of the matte.
    pub reflection: Vec<f64>,
    pub subframes: u32,
    pub shutter: (f64, f64),
    /// The ground-truth pose: at `t_s`.
    pub ptz: Ptz,
    pub distortion: RadialDistortion,
    pub occluders: Vec<OccluderState>,
    /// Paint coverage per pixel (clean pass; empty for the full pass).
    pub touches: Vec<Touch>,
    /// Pixels whose paint coverage came from supersampling.
    pub fallback_px: u64,
    /// Pixels with an unusable footprint and no paint candidate.
    pub unusable_px: u64,
    /// Pixels that were supersampled for occluders.
    pub occluder_px: u64,
    /// Pixels with a non-zero reflection mask.
    pub reflection_px: u64,
}

/// A pixel-corner ray's hit: surface `(x, y)` (NaN when the ray misses the
/// surface) and the ray's `z` direction (NaN when the pixel is outside the
/// lens's valid radius).
#[derive(Clone, Copy, Debug)]
struct Corner {
    x: f64,
    y: f64,
    dz: f64,
}

impl Corner {
    fn hit(&self) -> Option<Xy> {
        (self.x.is_finite() && self.y.is_finite()).then(|| Xy::new(self.x, self.y))
    }
}

/// Inclusive pixel box of an occluder in the image.
#[derive(Clone, Copy, Debug)]
struct PixelBox {
    x0: i64,
    y0: i64,
    x1: i64,
    y1: i64,
}

impl PixelBox {
    fn contains(&self, x: i64, y: i64) -> bool {
        x >= self.x0 && x <= self.x1 && y >= self.y0 && y <= self.y1
    }
}

/// A cached evaluation of `notele-core`'s `Projection::pixel_ray`
/// (SPEC §4.7), not a second projection. `CameraModel::pixel_ray`
/// recomputes the camera's rotation and projection centre (several
/// `sin`/`cos` and matrix products) on every call; this struct computes them
/// once per subframe and then applies exactly the same core operations in
/// the same order (`CameraModel::undistort`, `Rotation::apply_transpose` of
/// `[x, y, 1]`, `FieldVector::normalised`), which halves the cost of a ray.
/// What licenses it is the test
/// `ray_caster_is_bit_identical_to_core_pixel_ray`: over several poses,
/// strong barrel and pincushion distortion and pixels at the edge of the
/// valid radius, every ray (origin, direction and validity) is bit-identical
/// to `pixel_ray`. Any change to core's `pixel_ray` must be mirrored here,
/// or that test fails.
pub struct RayCaster {
    pub cam: CameraModel,
    rotation: Rotation,
    centre: FieldPoint,
}

impl RayCaster {
    pub fn new(cam: CameraModel) -> RayCaster {
        let rotation = cam.rotation();
        let centre = cam.centre();
        RayCaster {
            cam,
            rotation,
            centre,
        }
    }

    /// The field-frame ray through an image point (`None` outside the valid
    /// radius), as `Projection::pixel_ray`.
    pub fn ray(&self, px: ImagePoint) -> Option<FieldRay> {
        let n = self.cam.undistort(px)?;
        let dir = self.rotation.apply_transpose([n.x, n.y, 1.0]);
        let direction = FieldVector::from_array(dir).normalised()?;
        Some(FieldRay {
            origin: self.centre,
            direction,
        })
    }
}

struct SubframeCtx {
    index: u32,
    cast: RayCaster,
    occluders: Vec<OccluderState>,
    boxes: Vec<Option<PixelBox>>,
    /// Image boxes of the occluders mirrored in the floor (court gloss);
    /// empty without reflections.
    refl_boxes: Vec<Option<PixelBox>>,
}

/// Per-thread working memory, reused across bands, plus the thread's
/// share of the frame's touches and counters.
#[derive(Default)]
struct Scratch {
    clipper: Clipper,
    cand: Vec<u16>,
    hits: Vec<(u16, f64)>,
    corners: Vec<Corner>,
    touches: Vec<Touch>,
    fallback_px: u64,
    unusable_px: u64,
    occluder_px: u64,
    bands: usize,
}

fn lerp3(a: [f64; 3], b: [f64; 3], t: f64) -> [f64; 3] {
    [
        a[0] + (b[0] - a[0]) * t,
        a[1] + (b[1] - a[1]) * t,
        a[2] + (b[2] - a[2]) * t,
    ]
}

fn smoothstep(x: f64) -> f64 {
    let t = x.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Renders frame `frame` of the scene over `window` with `threads` worker
/// threads (0 = available parallelism).
pub fn render_frame(
    scene: &Scene<'_>,
    frame: u32,
    shading: Shading,
    window: Window,
    threads: usize,
) -> Result<FrameOut, String> {
    let spec = scene.spec;
    let raster = spec.raster;
    if window.width == 0
        || window.height == 0
        || window.x0 + window.width > raster.width
        || window.y0 + window.height > raster.height
    {
        return Err(format!("render window {window:?} is not inside the raster"));
    }
    let t_s = frame_time_s(frame);
    let k = match shading {
        Shading::Full => spec.subframe_count(frame),
        Shading::Clean => 1,
    };
    let times = match shading {
        Shading::Full => spec.subframe_times(frame, k),
        Shading::Clean => vec![t_s],
    };
    let gloss = spec
        .court
        .as_ref()
        .filter(|c| c.gloss.gloss > 0.0 && shading == Shading::Full);
    let mut subs = Vec::with_capacity(times.len());
    for (i, t) in times.iter().enumerate() {
        let cam = spec
            .camera_at(*t)
            .ok_or_else(|| format!("frame {frame}: focal length outside the optics' range"))?;
        let occluders = match shading {
            Shading::Full => spec.occluder_states_at(*t),
            Shading::Clean => Vec::new(),
        };
        let boxes = occluders
            .iter()
            .zip(spec.occluders.iter())
            .map(|(s, o)| occluder_box(&cam, o, s, &window))
            .collect();
        let refl_boxes = match gloss {
            Some(c) => occluders
                .iter()
                .zip(spec.occluders.iter())
                .map(|(s, o)| reflection_box(&cam, o, s, c.gloss.blur_m, &window))
                .collect(),
            None => Vec::new(),
        };
        subs.push(SubframeCtx {
            index: i as u32,
            cast: RayCaster::new(cam),
            occluders,
            boxes,
            refl_boxes,
        });
    }
    let ground = spec
        .camera_at(t_s)
        .ok_or_else(|| format!("frame {frame}: focal length outside the optics' range"))?;
    // Heat shimmer (card MB-06a) warps the full render only; `None` on
    // every shot without an operated-camera track.
    let warp = match shading {
        Shading::Full => spec.shimmer_grid(frame),
        Shading::Clean => None,
    };

    let n_bands = window.height.div_ceil(BAND_ROWS) as usize;
    let threads = if threads == 0 {
        std::thread::available_parallelism().map_or(1, |n| n.get())
    } else {
        threads
    }
    .clamp(1, 256)
    .min(n_bands.max(1));
    // The output is allocated once; each band is a slice of it, handed to
    // whichever thread asks for it next. Every pixel's value is a pure
    // function of (scene, frame, pixel), so the assignment cannot change a
    // byte; the touch list is sorted afterwards for the same reason.
    let w = window.width as usize;
    let mut rgb = vec![[0.0f64; 3]; window.pixels()];
    let mut matte = vec![0.0f64; window.pixels()];
    // The reflection mask exists for a court in the full pass only.
    let with_reflection = spec.court.is_some() && shading == Shading::Full;
    let mut reflection = if with_reflection {
        vec![0.0f64; window.pixels()]
    } else {
        Vec::new()
    };
    let refl_chunks: Vec<Option<&mut [f64]>> = if with_reflection {
        reflection
            .chunks_mut(BAND_ROWS as usize * w)
            .map(Some)
            .collect()
    } else {
        (0..n_bands).map(|_| None).collect()
    };
    #[allow(clippy::type_complexity)]
    let slots: Vec<Mutex<Option<(&mut [[f64; 3]], &mut [f64], Option<&mut [f64]>)>>> = rgb
        .chunks_mut(BAND_ROWS as usize * w)
        .zip(matte.chunks_mut(BAND_ROWS as usize * w))
        .zip(refl_chunks)
        .map(|((r, m), f)| Mutex::new(Some((r, m, f))))
        .collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    let (tx, rx) = mpsc::channel::<Scratch>();
    std::thread::scope(|s| {
        for _ in 0..threads {
            let tx = tx.clone();
            let next = &next;
            let subs = &subs;
            let slots = &slots;
            let warp = warp.as_ref();
            s.spawn(move || {
                let mut scratch = Scratch::default();
                loop {
                    let b = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if b >= n_bands {
                        break;
                    }
                    let taken = slots[b].lock().ok().and_then(|mut g| g.take());
                    let Some((rgb_band, matte_band, refl_band)) = taken else {
                        break;
                    };
                    render_band(
                        scene,
                        subs,
                        shading,
                        frame,
                        &window,
                        b,
                        rgb_band,
                        matte_band,
                        refl_band,
                        warp,
                        &mut scratch,
                    );
                }
                let _ = tx.send(scratch);
            });
        }
    });
    drop(tx);
    let mut out = FrameOut {
        frame,
        t_s,
        window,
        rgb: Vec::new(),
        matte: Vec::new(),
        reflection: Vec::new(),
        subframes: k,
        shutter: spec.shutter_interval(frame),
        ptz: ground.pose.ptz,
        distortion: ground.pose.distortion,
        occluders: spec.occluder_states_at(t_s),
        touches: Vec::new(),
        fallback_px: 0,
        unusable_px: 0,
        occluder_px: 0,
        reflection_px: 0,
    };
    let mut bands_done = 0;
    for s in rx.iter() {
        out.touches.extend_from_slice(&s.touches);
        out.fallback_px += s.fallback_px;
        out.unusable_px += s.unusable_px;
        out.occluder_px += s.occluder_px;
        bands_done += s.bands;
    }
    if bands_done != n_bands {
        return Err(format!(
            "frame {frame}: {bands_done} of {n_bands} bands rendered"
        ));
    }
    drop(slots);
    // Σ m_s / K can exceed 1 by rounding; the weight is in [0, 1].
    for m in &mut matte {
        *m = m.clamp(0.0, 1.0);
    }
    for r in &mut reflection {
        *r = r.clamp(0.0, 1.0);
    }
    out.reflection_px = reflection.iter().filter(|&&r| r > 0.0).count() as u64;
    out.rgb = rgb;
    out.matte = matte;
    out.reflection = reflection;
    out.touches.sort_unstable_by_key(|a| (a.pixel, a.paint));
    Ok(out)
}

fn corner_at(cast: &RayCaster, surface: &dyn Surface, u: f64, v: f64) -> Corner {
    match cast.ray(ImagePoint::new(u, v)) {
        None => Corner {
            x: f64::NAN,
            y: f64::NAN,
            dz: f64::NAN,
        },
        Some(ray) => match surface.intersect(&ray) {
            Some(h) => Corner {
                x: h.x,
                y: h.y,
                dz: ray.direction.z,
            },
            None => Corner {
                x: f64::NAN,
                y: f64::NAN,
                dz: ray.direction.z,
            },
        },
    }
}

/// Renders one band of rows into its slices of the frame's output.
#[allow(clippy::too_many_arguments)]
fn render_band(
    scene: &Scene<'_>,
    subs: &[SubframeCtx],
    shading: Shading,
    frame: u32,
    window: &Window,
    band: usize,
    rgb_out: &mut [[f64; 3]],
    matte_out: &mut [f64],
    refl_out: Option<&mut [f64]>,
    warp: Option<&super::motion::shimmer::Grid>,
    scratch: &mut Scratch,
) {
    let w = window.width as usize;
    let row0 = window.y0 + band as u32 * BAND_ROWS;
    let rows = (rgb_out.len() / w).min(BAND_ROWS as usize);
    scratch.bands += 1;
    let inv_k = 1.0 / subs.len() as f64;
    let surface = &scene.spec.surface;
    let mut refl_out = refl_out;
    for sub in subs {
        scratch.corners.clear();
        for r in 0..=rows {
            let v = f64::from(row0) + r as f64;
            for c in 0..=w {
                let u = f64::from(window.x0) + c as f64;
                // The shimmer displaces where the corner samples the scene
                // (outside `RayCaster`, which stays core's `pixel_ray`).
                let (u, v) = match warp {
                    Some(g) => g.displace(u, v),
                    None => (u, v),
                };
                scratch.corners.push(corner_at(&sub.cast, surface, u, v));
            }
        }
        for r in 0..rows {
            let py = i64::from(row0) + r as i64;
            for c in 0..w {
                let px = i64::from(window.x0) + c as i64;
                let quad_corners = [
                    scratch.corners[r * (w + 1) + c],
                    scratch.corners[r * (w + 1) + c + 1],
                    scratch.corners[(r + 1) * (w + 1) + c + 1],
                    scratch.corners[(r + 1) * (w + 1) + c],
                ];
                let idx = r * w + c;
                let window_pixel =
                    ((py - i64::from(window.y0)) * w as i64 + (px - i64::from(window.x0))) as u32;
                let shade = shade_pixel(scene, sub, shading, frame, px, py, &quad_corners, scratch);
                let acc = &mut rgb_out[idx];
                acc[0] += shade.rgb[0] * inv_k;
                acc[1] += shade.rgb[1] * inv_k;
                acc[2] += shade.rgb[2] * inv_k;
                matte_out[idx] += shade.matte * inv_k;
                if let Some(refl) = refl_out.as_deref_mut() {
                    refl[idx] += shade.reflection * inv_k;
                }
                if shade.fallback {
                    scratch.fallback_px += 1;
                }
                if shade.unusable {
                    scratch.unusable_px += 1;
                }
                if shade.supersampled {
                    scratch.occluder_px += 1;
                }
                if shading == Shading::Clean {
                    for &(paint, coverage) in &scratch.hits {
                        scratch.touches.push(Touch {
                            pixel: window_pixel,
                            paint,
                            coverage,
                        });
                    }
                }
            }
        }
    }
}

struct PixelShade {
    rgb: [f64; 3],
    matte: f64,
    /// Reflection mask value (0 without a court).
    reflection: f64,
    fallback: bool,
    unusable: bool,
    supersampled: bool,
}

/// The finite corner hits of a pixel (no allocation per pixel).
struct Footprint {
    pts: [Xy; 4],
    n: usize,
}

impl Footprint {
    fn of(corners: &[Corner; 4]) -> Footprint {
        let mut pts = [Xy::default(); 4];
        let mut n = 0;
        for c in corners {
            if let Some(p) = c.hit() {
                pts[n] = p;
                n += 1;
            }
        }
        Footprint { pts, n }
    }

    fn hits(&self) -> &[Xy] {
        &self.pts[..self.n]
    }
}

/// Paint coverage of every candidate paint on this pixel, into
/// `scratch.hits` (paint index, coverage > 0). Returns `(fallback,
/// unusable)`.
fn pixel_coverage(
    scene: &Scene<'_>,
    sub: &SubframeCtx,
    px: i64,
    py: i64,
    fp: &Footprint,
    scratch: &mut Scratch,
) -> (bool, bool) {
    scratch.hits.clear();
    let hits = fp.hits();
    let quad = if fp.n == 4 {
        Quad::new(fp.pts).filter(|q| q.max_edge <= MAX_FOOTPRINT_EDGE_M)
    } else {
        None
    };
    if let Some(q) = quad {
        scene.index.candidates(&q.bbox, &mut scratch.cand);
        for &k in &scratch.cand {
            let Some(paint) = scene.paints.get(k as usize) else {
                continue;
            };
            let c = paint.coverage(&mut scratch.clipper, &q);
            if c > 0.0 {
                scratch.hits.push((k, c));
            }
        }
        return (false, false);
    }
    // Unusable quad: a corner misses the surface or leaves the valid
    // radius, the quad is degenerate or non-convex, or the footprint is
    // too large for the affine approximation. Supersample exactly where
    // paint may be present.
    if hits.is_empty() {
        return (false, true);
    }
    let b = Bbox::of(hits);
    let grow = 0.1 * b.width().max(b.height()) + 0.05;
    scene.index.candidates(&b.expanded(grow), &mut scratch.cand);
    if scratch.cand.is_empty() {
        return (false, true);
    }
    let n = FALLBACK_GRID;
    let inv = 1.0 / f64::from(n * n);
    let mut sums = vec![0.0; scratch.cand.len()];
    for a in 0..n {
        for bb in 0..n {
            let u = px as f64 + (f64::from(a) + 0.5) / f64::from(n);
            let v = py as f64 + (f64::from(bb) + 0.5) / f64::from(n);
            let Some(ray) = sub.cast.ray(ImagePoint::new(u, v)) else {
                continue;
            };
            let Some(h) = scene.spec.surface.intersect(&ray) else {
                continue;
            };
            let p = Xy::new(h.x, h.y);
            for (s, &k) in sums.iter_mut().zip(scratch.cand.iter()) {
                if let Some(paint) = scene.paints.get(k as usize) {
                    *s += paint.contains(p) * inv;
                }
            }
        }
    }
    for (s, &k) in sums.iter().zip(scratch.cand.iter()) {
        if *s > 0.0 {
            scratch.hits.push((k, *s));
        }
    }
    (true, false)
}

#[allow(clippy::too_many_arguments)]
fn shade_pixel(
    scene: &Scene<'_>,
    sub: &SubframeCtx,
    shading: Shading,
    frame: u32,
    px: i64,
    py: i64,
    corners: &[Corner; 4],
    scratch: &mut Scratch,
) -> PixelShade {
    let spec = scene.spec;
    let fp = Footprint::of(corners);
    let (fallback, unusable) = pixel_coverage(scene, sub, px, py, &fp, scratch);

    // Footprint centre and size for shading.
    let hits = fp.hits();
    let centre = (!hits.is_empty()).then(|| {
        let n = hits.len() as f64;
        Xy::new(
            hits.iter().map(|p| p.x).sum::<f64>() / n,
            hits.iter().map(|p| p.y).sum::<f64>() / n,
        )
    });
    let footprint_m = if fp.n == 4 {
        let b = Bbox::of(hits);
        b.width().max(b.height())
    } else {
        f64::INFINITY
    };

    let mut white = 0.0;
    for &(k, c) in &scratch.hits {
        if scene
            .paints
            .get(k as usize)
            .is_some_and(|p| p.layer == PaintLayer::White)
        {
            white += c;
        }
    }
    let white = white.min(1.0);
    let court = spec.court.as_ref();

    let mut reflection = 0.0;
    let mut rgb = match shading {
        Shading::Clean => lerp3(CLEAN_TURF_RGB, CLEAN_PAINT_RGB, white),
        Shading::Full => {
            let turf = &spec.turf;
            let on_floor = centre.is_some_and(|c| {
                scene
                    .field
                    .extent
                    .contains(notele_core::geometry::SurfacePoint::new(c.x, c.y))
            });
            let mut rgb = match centre {
                Some(c) => {
                    if on_floor {
                        match court {
                            Some(ct) => {
                                court::hardwood_colour(spec.seed, &ct.hardwood, c, footprint_m)
                            }
                            None => turf_colour(spec, c, footprint_m),
                        }
                    } else if let Some(crowd) = spec.crowd
                        && outside_by(&scene.field.extent, c) > crowd.margin_m
                    {
                        crowd_colour(spec.seed, crowd, c)
                    } else {
                        let n = hash::value_noise(
                            spec.seed,
                            Stream::Surround as u64,
                            c.x / 2.0,
                            c.y / 2.0,
                        );
                        let f = 1.0 + turf.surround_amp * 2.0 * n;
                        [
                            turf.surround_rgb[0] * f,
                            turf.surround_rgb[1] * f,
                            turf.surround_rgb[2] * f,
                        ]
                    }
                }
                None => {
                    let (mut sum, mut cnt) = (0.0, 0.0);
                    for c in corners {
                        if c.dz.is_finite() {
                            sum += c.dz;
                            cnt += 1.0;
                        }
                    }
                    let mean = if cnt > 0.0 { sum / cnt } else { 0.0 };
                    lerp3(
                        turf.sky_low_rgb,
                        turf.sky_high_rgb,
                        smoothstep((mean + 0.05) / 0.4),
                    )
                }
            };
            // Dressing layers: fills, then logos (D4.2). An image logo
            // (card M2-14) takes its colour and alpha from the test image
            // at the pixel's floor point.
            for layer in [PaintLayer::Fill, PaintLayer::Logo] {
                for &(k, c) in &scratch.hits {
                    if let Some(p) = scene.paints.get(k as usize)
                        && p.layer == layer
                    {
                        match (p.image, centre) {
                            (Some(_), Some(fp)) => {
                                if let Some(t) = image_logo_rgba(scene, p, fp) {
                                    rgb = lerp3(rgb, [t[0], t[1], t[2]], c * t[3]);
                                }
                            }
                            (Some(_), None) => {}
                            (None, _) => rgb = lerp3(rgb, p.rgb, c),
                        }
                    }
                }
            }
            match court {
                // Court lines carry their own colours (D-038 c).
                Some(_) => {
                    for &(k, c) in &scratch.hits {
                        if let Some(p) = scene.paints.get(k as usize)
                            && p.layer == PaintLayer::White
                        {
                            rgb = lerp3(rgb, p.rgb, c);
                        }
                    }
                }
                None => rgb = lerp3(rgb, turf.paint_rgb, white),
            }
            if let (Some(ct), Some(c)) = (court, centre)
                && on_floor
            {
                // Indoor lighting (D-038 e): gentle falloff, no hard shadow;
                // times the lights' flicker gain where set (M2-14).
                let mut f = ct.lighting.factor(c);
                if spec.light_flicker.is_some() {
                    f *= spec.light_gain(frame);
                }
                rgb = [rgb[0] * f, rgb[1] * f, rgb[2] * f];
            }
            if spec.shadow.enabled
                && let Some(c) = centre
            {
                let f = shadow_factor(spec, &sub.occluders, c);
                rgb = [rgb[0] * f, rgb[1] * f, rgb[2] * f];
            }
            // Gloss (D-038 d): the finish mirrors the arena, the lights and
            // the players, under the paint and the lines alike. Reflections
            // are floor: they never enter the matte.
            if let (Some(ct), Some(c)) = (court, centre)
                && on_floor
                && ct.gloss.gloss > 0.0
            {
                let g = gloss_reflection(scene, sub, frame, px, py, c, ct);
                rgb = [
                    rgb[0] * (1.0 - g.weight) + g.rgb[0],
                    rgb[1] * (1.0 - g.weight) + g.rgb[1],
                    rgb[2] * (1.0 - g.weight) + g.rgb[2],
                ];
                reflection = g.mask;
            }
            rgb
        }
    };

    // Occluders: stratified supersampling inside their image boxes.
    let mut matte = 0.0;
    let mut supersampled = false;
    if shading == Shading::Full && sub.boxes.iter().flatten().any(|b| b.contains(px, py)) {
        supersampled = true;
        let n = OCCLUDER_GRID;
        let inv = 1.0 / f64::from(n * n);
        let pixel_index = py * i64::from(spec.raster.width) + px;
        let mut occ_rgb = [0.0; 3];
        let mut hits = 0u32;
        for a in 0..n {
            for b in 0..n {
                let s = i64::from(a * n + b);
                let jx = hash::unit(hash::hash(
                    spec.seed,
                    Stream::Jitter as u64,
                    &[i64::from(frame), i64::from(sub.index), pixel_index, s, 0],
                ));
                let jy = hash::unit(hash::hash(
                    spec.seed,
                    Stream::Jitter as u64,
                    &[i64::from(frame), i64::from(sub.index), pixel_index, s, 1],
                ));
                let u = px as f64 + (f64::from(a) + jx) / f64::from(n);
                let v = py as f64 + (f64::from(b) + jy) / f64::from(n);
                let Some(ray) = sub.cast.ray(ImagePoint::new(u, v)) else {
                    continue;
                };
                let mut best: Option<(f64, [f64; 3])> = None;
                for ((o, s), bx) in spec.occluders.iter().zip(&sub.occluders).zip(&sub.boxes) {
                    if !bx.is_some_and(|b| b.contains(px, py)) {
                        continue;
                    }
                    if let Some((t, c)) = hit_occluder(o, s, &ray)
                        && best.is_none_or(|(bt, _)| t < bt)
                    {
                        best = Some((t, c));
                    }
                }
                if let Some((_, c)) = best {
                    hits += 1;
                    occ_rgb[0] += c[0];
                    occ_rgb[1] += c[1];
                    occ_rgb[2] += c[2];
                }
            }
        }
        matte = f64::from(hits) * inv;
        rgb = [
            (1.0 - matte) * rgb[0] + occ_rgb[0] * inv,
            (1.0 - matte) * rgb[1] + occ_rgb[1] * inv,
            (1.0 - matte) * rgb[2] + occ_rgb[2] * inv,
        ];
        // A player in front covers the reflection behind.
        reflection *= 1.0 - matte;
    }
    PixelShade {
        rgb,
        matte,
        reflection,
        fallback,
        unusable,
        supersampled,
    }
}

/// The gloss term of one floor pixel.
struct GlossTerm {
    /// The reflectance `w` at this pixel: the floor colour is scaled by
    /// `1 - w` and `rgb` added.
    weight: f64,
    /// `w` times the mirrored radiance: arena, lights and players.
    rgb: [f64; 3],
    /// The reflection mask: `w` times the share of the mirrored rays that
    /// meet a player, plus the lights' highlight, in `[0, 1]`.
    mask: f64,
}

/// The reflection in the finish at floor point `c` of pixel `(px, py)`
/// (D-038 d). The view ray at the pixel centre gives the Schlick weight and
/// the mirrored direction; the lights' highlight is evaluated along that
/// one direction. Where a mirrored occluder's image box contains the pixel,
/// the mirrored rays are supersampled on a stratified grid, each sample
/// tested against the players shifted by a hashed Gaussian offset of
/// `blur_m` (the finish's blur), the nearest hit's colour taken.
#[allow(clippy::too_many_arguments)]
fn gloss_reflection(
    scene: &Scene<'_>,
    sub: &SubframeCtx,
    frame: u32,
    px: i64,
    py: i64,
    c: Xy,
    court: &CourtSpec,
) -> GlossTerm {
    let spec = scene.spec;
    let p = FieldPoint::new(c.x, c.y, 0.0);
    let Some(centre_ray) = sub
        .cast
        .ray(ImagePoint::new(px as f64 + 0.5, py as f64 + 0.5))
    else {
        return GlossTerm {
            weight: 0.0,
            rgb: [0.0; 3],
            mask: 0.0,
        };
    };
    let d = centre_ray.direction;
    let w = court.gloss.weight(-d.z);
    let m = court::mirror(d);
    let (mut light, light_rgb) = court::light_highlight(court, p, m);
    if spec.light_flicker.is_some() {
        light *= spec.light_gain(frame);
    }
    let arena = spec.turf.sky_high_rgb;

    // Players: supersample where a mirrored box contains the pixel.
    let mut player_frac = 0.0;
    let mut player_rgb = [0.0; 3];
    if sub.refl_boxes.iter().flatten().any(|b| b.contains(px, py)) {
        let n = REFLECT_GRID;
        let inv = 1.0 / f64::from(n * n);
        let pixel_index = py * i64::from(spec.raster.width) + px;
        let mut hits = 0u32;
        let sigma = court.gloss.blur_m;
        for a in 0..n {
            for b in 0..n {
                let s = i64::from(a * n + b);
                let jx = hash::unit(hash::hash(
                    spec.seed,
                    Stream::ReflectJitter as u64,
                    &[i64::from(frame), i64::from(sub.index), pixel_index, s, 0],
                ));
                let jy = hash::unit(hash::hash(
                    spec.seed,
                    Stream::ReflectJitter as u64,
                    &[i64::from(frame), i64::from(sub.index), pixel_index, s, 1],
                ));
                let u = px as f64 + (f64::from(a) + jx) / f64::from(n);
                let v = py as f64 + (f64::from(b) + jy) / f64::from(n);
                let Some(ray) = sub.cast.ray(ImagePoint::new(u, v)) else {
                    continue;
                };
                let Some(h) = spec.surface.intersect(&ray) else {
                    continue;
                };
                // Blur: shift the player by a Gaussian offset per sample
                // (two independent deviates from four hashes).
                let key = |k: i64| {
                    hash::hash(
                        spec.seed,
                        Stream::ReflectBlur as u64,
                        &[i64::from(frame), i64::from(sub.index), pixel_index, s, k],
                    )
                };
                let ox = hash::gaussian(key(0), key(1));
                let oy = hash::gaussian(key(2), key(3));
                let mirrored = FieldRay {
                    origin: FieldPoint::new(h.x, h.y, 0.0),
                    direction: court::mirror(ray.direction),
                };
                let mut best: Option<(f64, [f64; 3])> = None;
                for ((o, st), bx) in spec
                    .occluders
                    .iter()
                    .zip(&sub.occluders)
                    .zip(&sub.refl_boxes)
                {
                    if !bx.is_some_and(|b| b.contains(px, py)) {
                        continue;
                    }
                    let shifted = OccluderState {
                        base: FieldPoint::new(
                            st.base.x + sigma * ox,
                            st.base.y + sigma * oy,
                            st.base.z,
                        ),
                        ..*st
                    };
                    if let Some((t, col)) = hit_occluder(o, &shifted, &mirrored)
                        && best.is_none_or(|(bt, _)| t < bt)
                    {
                        best = Some((t, col));
                    }
                }
                if let Some((_, col)) = best {
                    hits += 1;
                    player_rgb[0] += col[0];
                    player_rgb[1] += col[1];
                    player_rgb[2] += col[2];
                }
            }
        }
        player_frac = f64::from(hits) * inv;
        player_rgb = [
            player_rgb[0] * inv,
            player_rgb[1] * inv,
            player_rgb[2] * inv,
        ];
    }
    // Mirrored radiance: players where they are, else the arena, plus the
    // lights (additive, they are far brighter than the floor).
    let bg = 1.0 - player_frac;
    let rgb = [
        w * (player_rgb[0] + bg * (arena[0] + light * light_rgb[0])),
        w * (player_rgb[1] + bg * (arena[1] + light * light_rgb[1])),
        w * (player_rgb[2] + bg * (arena[2] + light * light_rgb[2])),
    ];
    let mask = (w * (player_frac + bg * light.min(1.0))).clamp(0.0, 1.0);
    GlossTerm {
        weight: w,
        rgb,
        mask,
    }
}

/// The image box of an occluder mirrored in the floor (`z` negated), grown
/// by three blur sigmas, within the window.
fn reflection_box(
    cam: &CameraModel,
    o: &OccluderSpec,
    s: &OccluderState,
    blur_m: f64,
    window: &Window,
) -> Option<PixelBox> {
    let r = o.radius_m() + 3.0 * blur_m;
    let h = o.height_m();
    let mut pts = Vec::with_capacity(8);
    let mut all = true;
    for dx in [-r, r] {
        for dy in [-r, r] {
            for dz in [0.0, -h] {
                let p = FieldPoint::new(s.base.x + dx, s.base.y + dy, -s.base.z + dz);
                match cam.project(p) {
                    Some(px) => pts.push(px),
                    None => all = false,
                }
            }
        }
    }
    let wx0 = i64::from(window.x0);
    let wy0 = i64::from(window.y0);
    let wx1 = wx0 + i64::from(window.width) - 1;
    let wy1 = wy0 + i64::from(window.height) - 1;
    if !all {
        let mid = FieldPoint::new(s.base.x, s.base.y, -s.base.z - 0.5 * h);
        if cam.field_to_camera(mid).z <= 0.0 {
            return None;
        }
        return Some(PixelBox {
            x0: wx0,
            y0: wy0,
            x1: wx1,
            y1: wy1,
        });
    }
    let m = OCCLUDER_BOX_MARGIN_PX;
    let u0 = pts.iter().map(|p| p.u).fold(f64::INFINITY, f64::min) - m;
    let u1 = pts.iter().map(|p| p.u).fold(f64::NEG_INFINITY, f64::max) + m;
    let v0 = pts.iter().map(|p| p.v).fold(f64::INFINITY, f64::min) - m;
    let v1 = pts.iter().map(|p| p.v).fold(f64::NEG_INFINITY, f64::max) + m;
    let x0 = (u0.floor() as i64).max(wx0);
    let x1 = (u1.ceil() as i64).min(wx1);
    let y0 = (v0.floor() as i64).max(wy0);
    let y1 = (v1.ceil() as i64).min(wy1);
    (x0 <= x1 && y0 <= y1).then_some(PixelBox { x0, y0, x1, y1 })
}

/// How far `c` lies outside `extent` (Chebyshev distance; 0 inside).
fn outside_by(extent: &notele_core::field::FieldExtent, c: Xy) -> f64 {
    let dx = (extent.x_min_m - c.x).max(c.x - extent.x_max_m).max(0.0);
    let dy = (extent.y_min_m - c.y).max(c.y - extent.y_max_m).max(0.0);
    dx.max(dy)
}

/// Generic crowd colours (card M1-05): clothing-like solids.
const CROWD_PALETTE: [[f64; 3]; 8] = [
    [0.70, 0.12, 0.12],
    [0.12, 0.18, 0.55],
    [0.85, 0.85, 0.82],
    [0.10, 0.10, 0.10],
    [0.80, 0.65, 0.15],
    [0.25, 0.45, 0.25],
    [0.55, 0.40, 0.30],
    [0.40, 0.40, 0.45],
];

/// The crowd texture at surface point `c`: one palette colour per cell,
/// brightness varied, from the counter hash (D-022 e: a pure function of
/// the seed and the cell).
fn crowd_colour(seed: u64, crowd: super::shot::CrowdSpec, c: Xy) -> [f64; 3] {
    let cell = crowd.cell_m.max(1e-3);
    let (i, j) = ((c.x / cell).floor() as i64, (c.y / cell).floor() as i64);
    let h = hash::hash(seed, Stream::Crowd as u64, &[i, j]);
    let base = CROWD_PALETTE[(h % CROWD_PALETTE.len() as u64) as usize];
    let f = 0.6 + 0.4 * hash::unit(hash::mix(h));
    [base[0] * f, base[1] * f, base[2] * f]
}

/// Turf shading (D4.4): base green with low-frequency variation, mowing
/// stripes along `x`, and fine texture whose octaves fade out below about
/// two pixel footprints.
fn turf_colour(spec: &ShotSpec, c: Xy, footprint_m: f64) -> [f64; 3] {
    let t = &spec.turf;
    let seed = spec.seed;
    let var = 2.0
        * t.variation_amp
        * hash::value_noise(
            seed,
            Stream::TurfVariation as u64,
            c.x / t.variation_wavelength_m,
            c.y / t.variation_wavelength_m,
        );
    // Soft-edged square wave in x.
    let u = ((c.x + t.stripe_phase_m) / t.stripe_pitch_m).rem_euclid(1.0);
    let square = if u < 0.5 { 1.0 } else { -1.0 };
    let edge = u.min((u - 0.5).abs()).min(1.0 - u);
    let soft = smoothstep(edge * t.stripe_pitch_m / 0.08);
    let stripe = t.stripe_contrast * square * soft;
    let mut tex = 0.0;
    for (i, lambda) in t.texture_wavelengths_m.iter().enumerate() {
        let atten = smoothstep((lambda / footprint_m - 2.0) / 2.0);
        if atten <= 0.0 {
            continue;
        }
        tex += atten
            * t.texture_amp
            * 2.0
            * hash::value_noise(
                seed,
                Stream::TurfTexture as u64 + i as u64,
                c.x / lambda,
                c.y / lambda,
            );
    }
    let f = 1.0 + var + stripe + tex;
    [t.base_rgb[0] * f, t.base_rgb[1] * f, t.base_rgb[2] * f]
}

/// Multiplicative shadow factor at a surface point (D4.5).
fn shadow_factor(spec: &ShotSpec, occluders: &[OccluderState], c: Xy) -> f64 {
    let sh = &spec.shadow;
    let mut f = 1.0;
    if let Some(st) = &sh.stadium {
        let s = c.x * st.normal.x + c.y * st.normal.y - st.offset_m;
        f *= 1.0 - st.darkening * smoothstep(s / st.penumbra_m + 0.5);
    }
    let r = sh.contact_radius_m;
    for o in occluders {
        let d = (c.x - o.base.x).hypot(c.y - o.base.y);
        if d < 3.0 * r {
            f *= 1.0 - sh.contact_darkening * (-(d * d) / (r * r)).exp();
        }
    }
    f
}

fn dot(a: FieldVector, b: FieldVector) -> f64 {
    a.dot(b)
}

/// Smallest `t > 0` where the ray meets a sphere.
fn ray_sphere(ray: &FieldRay, centre: FieldPoint, r: f64) -> Option<f64> {
    let oc = ray.origin.minus(centre);
    let b = dot(oc, ray.direction);
    let c = dot(oc, oc) - r * r;
    let h = b * b - c;
    if h < 0.0 {
        return None;
    }
    let t = -b - h.sqrt();
    (t > 0.0).then_some(t)
}

/// Smallest `t > 0` where the ray meets a capsule (segment `a`-`b`, radius
/// `r`): the cylinder body between the caps, plus the two cap spheres.
fn ray_capsule(ray: &FieldRay, a: FieldPoint, b: FieldPoint, r: f64) -> Option<f64> {
    let ba = b.minus(a);
    let oa = ray.origin.minus(a);
    let d = ray.direction;
    let baba = dot(ba, ba);
    let bard = dot(ba, d);
    let baoa = dot(ba, oa);
    let rdoa = dot(d, oa);
    let oaoa = dot(oa, oa);
    let mut best: Option<f64> = None;
    let a2 = baba - bard * bard;
    if a2 > 1e-12 * baba {
        let b2 = baba * rdoa - baoa * bard;
        let c2 = baba * oaoa - baoa * baoa - r * r * baba;
        let h = b2 * b2 - a2 * c2;
        if h >= 0.0 {
            let t = (-b2 - h.sqrt()) / a2;
            let y = baoa + t * bard;
            if t > 0.0 && y >= 0.0 && y <= baba {
                best = Some(t);
            }
        }
    }
    for cap in [a, b] {
        if let Some(t) = ray_sphere(ray, cap, r)
            && best.is_none_or(|bt| t < bt)
        {
            best = Some(t);
        }
    }
    best
}

/// Nearest hit of the ray on an occluder: `(t, colour)`.
fn hit_occluder(o: &OccluderSpec, s: &OccluderState, ray: &FieldRay) -> Option<(f64, [f64; 3])> {
    let base = s.base;
    let r = o.body_radius_m;
    let a = FieldPoint::new(base.x, base.y, base.z + r);
    let top = (o.shoulder_height_m - r).max(r);
    let b = FieldPoint::new(base.x, base.y, base.z + top);
    let head = FieldPoint::new(
        base.x,
        base.y,
        base.z + o.shoulder_height_m + o.head_radius_m,
    );
    let mut best = ray_capsule(ray, a, b, r).map(|t| (t, o.body_rgb));
    if let Some(t) = ray_sphere(ray, head, o.head_radius_m)
        && best.is_none_or(|(bt, _)| t < bt)
    {
        best = Some((t, o.head_rgb));
    }
    best
}

/// The conservative image box of an occluder within the window: the
/// projected corners of its bounding box plus a margin. `None` when it is
/// off the raster; the whole window when a corner cannot be projected but
/// the shape is in front of the camera.
fn occluder_box(
    cam: &CameraModel,
    o: &OccluderSpec,
    s: &OccluderState,
    window: &Window,
) -> Option<PixelBox> {
    let r = o.radius_m();
    let h = o.height_m();
    let mut pts = Vec::with_capacity(8);
    let mut all = true;
    for dx in [-r, r] {
        for dy in [-r, r] {
            for dz in [0.0, h] {
                let p = FieldPoint::new(s.base.x + dx, s.base.y + dy, s.base.z + dz);
                match cam.project(p) {
                    Some(px) => pts.push(px),
                    None => all = false,
                }
            }
        }
    }
    let wx0 = i64::from(window.x0);
    let wy0 = i64::from(window.y0);
    let wx1 = wx0 + i64::from(window.width) - 1;
    let wy1 = wy0 + i64::from(window.height) - 1;
    if !all {
        let mid = FieldPoint::new(s.base.x, s.base.y, s.base.z + 0.5 * h);
        if cam.field_to_camera(mid).z <= 0.0 {
            return None;
        }
        return Some(PixelBox {
            x0: wx0,
            y0: wy0,
            x1: wx1,
            y1: wy1,
        });
    }
    let m = OCCLUDER_BOX_MARGIN_PX;
    let u0 = pts.iter().map(|p| p.u).fold(f64::INFINITY, f64::min) - m;
    let u1 = pts.iter().map(|p| p.u).fold(f64::NEG_INFINITY, f64::max) + m;
    let v0 = pts.iter().map(|p| p.v).fold(f64::INFINITY, f64::min) - m;
    let v1 = pts.iter().map(|p| p.v).fold(f64::NEG_INFINITY, f64::max) + m;
    let x0 = (u0.floor() as i64).max(wx0);
    let x1 = (u1.ceil() as i64).min(wx1);
    let y0 = (v0.floor() as i64).max(wy0);
    let y1 = (v1.ceil() as i64).min(wy1);
    (x0 <= x1 && y0 <= y1).then_some(PixelBox { x0, y0, x1, y1 })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synth::coverage::FieldDims;
    use crate::synth::shot::Options;
    use notele_core::geometry::FieldVector;

    /// SPEC §4.7: the cached ray caster is `pixel_ray`, bit for bit, over
    /// several poses (the shot's own, a wide shot with strong barrel, a
    /// pincushion lens with a nodal offset and attitude), on a raster grid
    /// and on points just inside and beyond the valid radius.
    #[test]
    fn ray_caster_is_bit_identical_to_core_pixel_ray() {
        let spec = ShotSpec::generate(
            3,
            10,
            FieldDims {
                half_length_m: 54.864,
                half_width_m: 24.384,
            },
            &Options::default(),
        );
        let base = spec.camera_at(0.1).unwrap();
        let mut barrel = base.clone();
        barrel.pose.ptz.focal_px = 1800.0;
        barrel.pose.distortion = RadialDistortion {
            k1: -0.25,
            k2: 0.02,
        };
        barrel.max_valid_radius = barrel.pose.distortion.conditioned_radius().min(0.9);
        let mut pincushion = base.clone();
        pincushion.pose.ptz.focal_px = 2200.0;
        pincushion.pose.ptz.tilt_rad = 0.6;
        pincushion.pose.distortion = RadialDistortion { k1: 0.08, k2: 0.01 };
        pincushion.mount.nodal_offset_m = 0.4;
        pincushion.mount.attitude = notele_core::camera::MountAttitude {
            roll_rad: 0.004,
            pitch_rad: -0.003,
        };
        let mut n = 0;
        let mut invalid = 0;
        for cam in [base, barrel, pincushion] {
            let cast = RayCaster::new(cam.clone());
            let mut points: Vec<ImagePoint> = Vec::new();
            for j in 0..40 {
                for i in 0..40 {
                    points.push(ImagePoint::new(
                        f64::from(i) * 49.3 + 0.37,
                        f64::from(j) * 27.7 + 0.11,
                    ));
                }
            }
            // Points on rays at the valid radius, just inside and beyond it.
            let r_valid = cam.valid_radius();
            let f = cam.pose.ptz.focal_px;
            for k in 0..72 {
                let t = f64::from(k) * std::f64::consts::TAU / 72.0;
                for scale in [0.999, 0.99999, 1.0, 1.00001, 1.05] {
                    let r = r_valid * scale;
                    let d = cam.pose.distortion.distorted_radius(r);
                    points.push(ImagePoint::new(
                        cam.principal_point.u + f * d * t.cos(),
                        cam.principal_point.v + f * d * t.sin(),
                    ));
                }
            }
            for p in points {
                let a = cam.pixel_ray(p);
                let b = cast.ray(p);
                match (a, b) {
                    (None, None) => invalid += 1,
                    (Some(a), Some(b)) => {
                        n += 1;
                        for (x, y) in a.origin.to_array().iter().zip(b.origin.to_array().iter()) {
                            assert_eq!(x.to_bits(), y.to_bits());
                        }
                        for (x, y) in a
                            .direction
                            .to_array()
                            .iter()
                            .zip(b.direction.to_array().iter())
                        {
                            assert_eq!(x.to_bits(), y.to_bits());
                        }
                    }
                    _ => panic!("validity differs at {p:?}"),
                }
            }
        }
        assert!(n > 3000, "{n}");
        assert!(
            invalid > 100,
            "{invalid} invalid points (beyond the valid radius expected)"
        );
    }

    #[test]
    fn ray_primitives() {
        let ray = FieldRay {
            origin: FieldPoint::new(0.0, -10.0, 1.0),
            direction: FieldVector::new(0.0, 1.0, 0.0),
        };
        let t = ray_sphere(&ray, FieldPoint::new(0.0, 0.0, 1.0), 0.5).unwrap();
        assert!((t - 9.5).abs() < 1e-12);
        assert!(ray_sphere(&ray, FieldPoint::new(2.0, 0.0, 1.0), 0.5).is_none());
        // A vertical capsule from z=0.25 to z=1.75, radius 0.25, hit at its
        // side.
        let a = FieldPoint::new(0.0, 0.0, 0.25);
        let b = FieldPoint::new(0.0, 0.0, 1.75);
        let t = ray_capsule(&ray, a, b, 0.25).unwrap();
        assert!((t - 9.75).abs() < 1e-12, "{t}");
        // Above the body, through the top cap.
        let high = FieldRay {
            origin: FieldPoint::new(0.0, -10.0, 1.9),
            direction: FieldVector::new(0.0, 1.0, 0.0),
        };
        let t = ray_capsule(&high, a, b, 0.25).unwrap();
        let expect = 10.0 - (0.25_f64 * 0.25 - 0.15 * 0.15).sqrt();
        assert!((t - expect).abs() < 1e-12, "{t} {expect}");
        let miss = FieldRay {
            origin: FieldPoint::new(0.0, -10.0, 2.1),
            direction: FieldVector::new(0.0, 1.0, 0.0),
        };
        assert!(ray_capsule(&miss, a, b, 0.25).is_none());
        // Along the axis (a2 = 0): only the caps.
        let axial = FieldRay {
            origin: FieldPoint::new(0.0, 0.0, 5.0),
            direction: FieldVector::new(0.0, 0.0, -1.0),
        };
        let t = ray_capsule(&axial, a, b, 0.25).unwrap();
        assert!((t - 3.0).abs() < 1e-12, "{t}");
    }
}
