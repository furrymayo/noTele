//! `notele-tools eval plane` (card MB-01; docs/ACCEPTANCE.md T-PLANE,
//! docs/SPEC.md §4.2, §11.2): graphics on surface planes are where they
//! belong, and never drawn on a plane's back side.
//!
//! Loads a sport file (with a preset and overrides) and, when there is one,
//! a graphics file of image areas on its planes (`--graphics`, or the file
//! `<sport dir>/../graphics/<sport file stem>-planes.toml` when it exists;
//! its images are generated test images matched by hash, as for `eval
//! logo --suite`). Every graphic on a plane is measured: the rule graphics
//! at the initial state and every graphic of the graphics file.
//!
//! Per plane, two families of seeded poses (tools may say what they
//! imitate: the far family is a centre-field broadcast camera on a long
//! lens, the near one a high camera close to the face):
//! - far-elevated long-lens: 100 to 125 m from the target on the plane, 4
//!   to 12 m above the ground, 0 to 6 m off the plane's axis, focal 25 000
//!   to 56 000 px;
//! - near-high: 20 to 40 m, 8 to 20 m up, 0 to 6 m off the axis, focal
//!   2 000 to 6 000 px;
//!
//! all 1080p, on the plane's visible side. Each pose measures:
//! - image areas: the texel the GPU sampled at every pixel inside the area,
//!   mapped back through the plane to image pixels in `f64`, against the
//!   pixel centre (T-LOGO (a) on a plane; limit 0.05 px);
//! - every graphic's edges (straight edges at their quarter points, arc
//!   pieces at their midpoints), drawn alone in flat colour with a 3 px
//!   ramp: where alpha crosses half the graphic's opacity along the edge's
//!   in-plane normal as imaged, against the `f64` projection of the
//!   analytic edge (T-LOGO (c); 0.1 px); samples whose profile is not
//!   saturated 2.5 px inside and clear 2.5 px outside (a band too thin for
//!   the window, the raster edge) or whose image is curved tighter than
//!   20 px there are skipped and counted;
//! - the tessellation's worst chord (SPEC §4.8, 0.02 px) and depth caps.
//!
//! Fiducial centroids (T-LOGO (b), 0.1 px) are measured wherever a texel
//! covers at least 3 px along both texel axes, including one head-on pose
//! per image area at 4 px per texel: the centroid of `|luma - background|`
//! over the texel-space square of half side 2.25 texels around the
//! fiducial over the whole cross (4.4 texels), the background a plane
//! fitted over the texel-space ring 4.6 to 5 texels out (the test image's
//! background is a gradient), against the fiducial's `f64` projection.
//!
//! Back side: per plane, a pose behind it; every graphic on it is drawn and
//! must leave 0 pixels with the refusal recorded. Extent: a fixture graphic
//! off the first plane must fail to load with a located error.
//!
//! The judgement is a pure function of the counts ([`judge`]), so it is
//! unit-tested without a GPU.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use crate::report::context::{Context, ProcessEnv};
use crate::report::{EvidenceClass, Metric, Op};
use notele_core::camera::{CameraModel, Projection, RadialDistortion};
use notele_core::conformance::{SplitMix64, aimed_camera};
use notele_core::field::{FieldModel, SurfaceModel, SurfacePlane, SurfaceRef};
use notele_core::geometry::{FieldPoint, FieldVector, ImagePoint, SurfacePoint};
use notele_core::scene::{Graphic, ImageId, Shape};
use notele_core::sport::graphics::GraphicsFile;
use notele_core::sport::{LoadOptions, SportDefinition};
use notele_render::drape::{EdgeCurve, EdgeKind, TESSELLATION_LIMIT_PX, shape_outline};
use notele_render::draw::PlaneSkip;
use notele_render::image::{ImageStore, ImageTexels, local_to_point, texel_under_pixel};
use notele_render::testimage::TestImage;
use notele_render::{DrawItem, FieldGraphicsRenderer, GpuContext, Layer};

pub const EVAL_USAGE: &str = "\
eval plane --sport <file> [--preset <name>] [--param <name>=<value>]...
           [--graphics <file>] [--poses <n per plane and family>] [--reduced] [--seed <n>]";

/// T-PLANE: GPU texel against the `f64` ray-plane reference, px.
pub const TEXEL_LIMIT_PX: f64 = 0.05;
/// T-PLANE: fiducial centroids and edges against their projections, px.
pub const FIDUCIAL_LIMIT_PX: f64 = 0.1;
/// Poses per plane and family: the full (developer) set and the reduced
/// (CI) set.
pub const FULL_POSES: usize = 8;
pub const REDUCED_POSES: usize = 2;
/// The edge ramp the edge measurement draws with, px.
const EDGE_MEASURE_PX: f32 = 3.0;
/// A pose counts when one of its graphics covers at least this many pixels.
const MIN_POSE_PIXELS: usize = 300;
/// Test images `eval plane` can generate: seeds and square sizes.
const IMAGE_SEEDS: [u64; 4] = [1, 2, 3, 4];
const IMAGE_SIDES: [u32; 3] = [128, 192, 256];

struct Args {
    sport: PathBuf,
    preset: Option<String>,
    params: Vec<(String, String)>,
    graphics: Option<PathBuf>,
    poses: usize,
    seed: u64,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        sport: PathBuf::new(),
        preset: None,
        params: Vec::new(),
        graphics: None,
        poses: FULL_POSES,
        seed: 1,
    };
    let mut sport = false;
    let mut it = args.iter();
    while let Some(k) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("{k} needs a value\n{EVAL_USAGE}"))
        };
        match k.as_str() {
            "--sport" => {
                a.sport = PathBuf::from(value()?);
                sport = true;
            }
            "--preset" => a.preset = Some(value()?.clone()),
            "--param" => {
                let v = value()?;
                let (n, x) = v
                    .split_once('=')
                    .ok_or_else(|| format!("--param: '{v}' is not <name>=<value>"))?;
                a.params.push((n.trim().to_owned(), x.trim().to_owned()));
            }
            "--graphics" => a.graphics = Some(PathBuf::from(value()?)),
            "--poses" => {
                a.poses = value()?.parse().map_err(|e| format!("--poses: {e}"))?;
                if a.poses == 0 {
                    return Err("--poses must be at least 1".into());
                }
            }
            "--reduced" => a.poses = REDUCED_POSES,
            "--seed" => a.seed = value()?.parse().map_err(|e| format!("--seed: {e}"))?,
            other => {
                return Err(format!(
                    "eval plane: unknown argument '{other}'\n{EVAL_USAGE}"
                ));
            }
        }
    }
    if !sport {
        return Err(format!("eval plane: --sport is required\n{EVAL_USAGE}"));
    }
    Ok(a)
}

/// Two families of poses (module docs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Family {
    Far,
    Near,
}

impl Family {
    fn name(self) -> &'static str {
        match self {
            Family::Far => "far",
            Family::Near => "near",
        }
    }

    /// (distance, height above ground, off-axis, focal) ranges.
    fn ranges(self) -> ([f64; 2], [f64; 2], [f64; 2], [f64; 2]) {
        match self {
            Family::Far => (
                [100.0, 125.0],
                [4.0, 12.0],
                [0.0, 6.0],
                [25_000.0, 56_000.0],
            ),
            Family::Near => ([20.0, 40.0], [8.0, 20.0], [0.0, 6.0], [2_000.0, 6_000.0]),
        }
    }
}

/// Worst values and counts of one plane and family (or of everything).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally {
    pub poses: usize,
    pub texel_max_px: f64,
    pub texel_pixels: usize,
    pub texel_misses: usize,
    pub edge_max_px: f64,
    pub edge_samples: usize,
    pub edge_skipped: usize,
    pub fiducial_max_px: f64,
    pub fiducials: usize,
    pub chord_max_px: f64,
    pub depth_capped: u32,
    /// Graphics refused on a pose in front of their plane (must be none).
    pub front_refusals: usize,
}

impl Tally {
    fn add(&mut self, o: &Tally) {
        self.poses += o.poses;
        self.texel_max_px = self.texel_max_px.max(o.texel_max_px);
        self.texel_pixels += o.texel_pixels;
        self.texel_misses += o.texel_misses;
        self.edge_max_px = self.edge_max_px.max(o.edge_max_px);
        self.edge_samples += o.edge_samples;
        self.edge_skipped += o.edge_skipped;
        self.fiducial_max_px = self.fiducial_max_px.max(o.fiducial_max_px);
        self.fiducials += o.fiducials;
        self.chord_max_px = self.chord_max_px.max(o.chord_max_px);
        self.depth_capped += o.depth_capped;
        self.front_refusals += o.front_refusals;
    }
}

/// Everything [`judge`] needs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaneCounts {
    /// Over every plane, family and head-on pose.
    pub all: Tally,
    /// Poses wanted per plane and family, and the fewest any got.
    pub poses_wanted: usize,
    pub poses_fewest: usize,
    pub planes_measured: usize,
    /// Image areas on planes (0 without a graphics file).
    pub image_graphics: usize,
    pub backface_items: usize,
    pub backface_refused: usize,
    pub backface_pixels: usize,
    /// The off-plane fixture was refused at load with a located error.
    pub extent_refused_located: bool,
    pub images_named: usize,
    pub images_loaded: usize,
}

/// The T-PLANE judgement (ACCEPTANCE §11.4): every measure is judged, none
/// is information only; returns the metrics and the violations.
pub fn judge(c: &PlaneCounts) -> (Vec<Metric>, Vec<String>) {
    let a = &c.all;
    let mut judged: Vec<(&str, f64, &str, Op, f64)> = vec![
        (
            "planes_measured",
            c.planes_measured as f64,
            "count",
            Op::Ge,
            1.0,
        ),
        (
            "poses_per_plane_and_family",
            c.poses_fewest as f64,
            "count",
            Op::Ge,
            c.poses_wanted as f64,
        ),
        (
            "edge_placement_max",
            a.edge_max_px,
            "px",
            Op::Le,
            FIDUCIAL_LIMIT_PX,
        ),
        (
            "edge_samples",
            a.edge_samples as f64,
            "count",
            Op::Ge,
            100.0,
        ),
        (
            "chord_max",
            a.chord_max_px,
            "px",
            Op::Le,
            TESSELLATION_LIMIT_PX,
        ),
        (
            "depth_capped",
            f64::from(a.depth_capped),
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "front_refusals",
            a.front_refusals as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "backface_pixels_drawn",
            c.backface_pixels as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "backface_refusals",
            c.backface_refused as f64,
            "count",
            Op::Eq,
            c.backface_items as f64,
        ),
        (
            "backface_items",
            c.backface_items as f64,
            "count",
            Op::Ge,
            1.0,
        ),
        (
            "extent_refused_at_load",
            f64::from(u8::from(c.extent_refused_located)),
            "bool",
            Op::Eq,
            1.0,
        ),
        (
            "images_loaded",
            c.images_loaded as f64,
            "count",
            Op::Eq,
            c.images_named as f64,
        ),
    ];
    if c.image_graphics > 0 {
        judged.extend([
            (
                "texel_placement_max",
                a.texel_max_px,
                "px",
                Op::Le,
                TEXEL_LIMIT_PX,
            ),
            (
                "texel_pixels",
                a.texel_pixels as f64,
                "count",
                Op::Ge,
                10_000.0,
            ),
            ("texel_misses", a.texel_misses as f64, "count", Op::Eq, 0.0),
            (
                "fiducial_centroid_max",
                a.fiducial_max_px,
                "px",
                Op::Le,
                FIDUCIAL_LIMIT_PX,
            ),
            (
                "fiducials_measured",
                a.fiducials as f64,
                "count",
                Op::Ge,
                8.0 * c.image_graphics as f64,
            ),
        ]);
    }
    let mut metrics = Vec::new();
    let mut violations = Vec::new();
    for (name, value, unit, op, limit) in judged {
        if !op.holds(value, limit) {
            violations.push(format!(
                "{name} = {value:e} {unit} fails {} {limit:e}",
                op.as_str()
            ));
        }
        metrics.push(Metric::judged(name, value, unit, op, limit));
    }
    (metrics, violations)
}

/// A graphic on a plane, with its plane and (for an image area) its image.
struct OnPlane<'a> {
    graphic: Graphic,
    name: String,
    plane: &'a SurfacePlane,
}

/// The centre of a graphic's outline, in its plane's coordinates.
fn centre(g: &Graphic) -> Option<SurfacePoint> {
    let o = shape_outline(&g.anchor, &g.shape).ok()?;
    let n = o.xy.len() as f64;
    let (sx, sy) = o.xy.iter().fold((0.0, 0.0), |(x, y), p| (x + p.x, y + p.y));
    Some(SurfacePoint::new(sx / n, sy / n))
}

fn unit(v: FieldVector) -> Option<FieldVector> {
    v.normalised()
}

/// The horizontal direction from a plane toward its viewers: the
/// horizontal part of its normal, or for a level face the direction its
/// depth runs (`e_v`).
fn toward_viewers(pl: &SurfacePlane) -> FieldVector {
    let n = pl.normal();
    let h = FieldVector::new(n.x, n.y, 0.0);
    unit(h).unwrap_or_else(|| pl.e_v())
}

/// A seeded pose of `family` looking at `target` on `pl` from its visible
/// side; `None` when the draw lands behind or the geometry does not fit.
fn pose(
    rng: &mut SplitMix64,
    family: Family,
    pl: &SurfacePlane,
    target: FieldPoint,
) -> Option<CameraModel> {
    let (dist, height, off, focal) = family.ranges();
    let d = rng.range(dist[0], dist[1]);
    let hz = rng.range(height[0], height[1]) - target.z;
    let o = rng.range(off[0], off[1]) * if rng.unit() < 0.5 { -1.0 } else { 1.0 };
    let a2 = d * d - o * o - hz * hz;
    if a2 <= 1.0 {
        return None;
    }
    let h = toward_viewers(pl);
    let s = FieldVector::new(-h.y, h.x, 0.0);
    let c = target
        .offset(h, a2.sqrt())
        .offset(s, o)
        .offset(FieldVector::new(0.0, 0.0, 1.0), hz);
    if !pl.faces(c) {
        return None;
    }
    let k1 = match family {
        Family::Far => rng.range(-0.01, 0.01),
        Family::Near => rng.range(-0.06, 0.02),
    };
    let f = rng.log_range(focal[0], focal[1]);
    Some(aimed_camera(c, target, f, RadialDistortion { k1, k2: 0.0 }))
}

/// Alpha crossing of half the graphic's opacity `inside` along `dir` from
/// `q`, px: the signed offset nearest 0, or `None` when the profile is not
/// one clean edge (not saturated 2.5 px inside, not clear 2.5 px outside:
/// a band too thin for the window, whose far edge would bias the level).
fn edge_crossing(layer: &Layer, q: ImagePoint, dir: (f64, f64), inside: f64) -> Option<f64> {
    let at = |s: f64| layer.bilinear_alpha(ImagePoint::new(q.u + s * dir.0, q.v + s * dir.1));
    let (lo, hi) = (at(-2.5)?, at(2.5)?);
    if lo < inside - 0.005 || hi > 0.005 {
        return None;
    }
    let half = 0.5 * inside;
    let mut best: Option<f64> = None;
    let mut prev = (-2.5, lo);
    for k in 1..=100 {
        let s = -2.5 + 0.05 * f64::from(k);
        let v = at(s)?;
        if (prev.1 - half) * (v - half) <= 0.0 && prev.1 != v {
            let x = prev.0 + (half - prev.1) / (v - prev.1) * (s - prev.0);
            if best.is_none_or(|b: f64| x.abs() < b.abs()) {
                best = Some(x);
            }
        }
        prev = (s, v);
    }
    best
}

/// One edge sample: the point in plane coordinates, the outward normal, and
/// for an arc edge its circle `(centre, radius, angle of the point)`.
type EdgeSample = (SurfacePoint, (f64, f64), Option<(SurfacePoint, f64, f64)>);

/// Edge samples of `g` on `pl`: points on its outline edges in plane
/// coordinates and their outward normals (every outline edge has the
/// graphic's interior on its left, [`shape_outline`]).
fn edge_samples(g: &Graphic) -> Vec<EdgeSample> {
    let Ok(o) = shape_outline(&g.anchor, &g.shape) else {
        return Vec::new();
    };
    let n = o.xy.len();
    let mut out = Vec::new();
    for i in 0..n {
        if o.kinds[i] != EdgeKind::Outline {
            continue;
        }
        let (a, b) = (o.xy[i], o.xy[(i + 1) % n]);
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len = dx.hypot(dy);
        if len < 1e-4 {
            continue;
        }
        let normal = (dy / len, -dx / len);
        match o.curves[i] {
            EdgeCurve::Line => {
                for t in [0.25, 0.5, 0.75] {
                    out.push((SurfacePoint::new(a.x + t * dx, a.y + t * dy), normal, None));
                }
            }
            EdgeCurve::Arc { centre, radius_m } => {
                let pa = (a.y - centre.y).atan2(a.x - centre.x);
                let pb = (b.y - centre.y).atan2(b.x - centre.x);
                let mut d = (pb - pa).rem_euclid(std::f64::consts::TAU);
                if d > std::f64::consts::PI {
                    d -= std::f64::consts::TAU;
                }
                let m = pa + 0.5 * d;
                out.push((
                    SurfacePoint::new(centre.x + radius_m * m.cos(), centre.y + radius_m * m.sin()),
                    normal,
                    Some((centre, radius_m, m)),
                ));
            }
        }
    }
    out
}

/// The smallest image-space radius of curvature an edge sample may have,
/// px (the edge estimator assumes a straight edge over its window).
const MIN_EDGE_RADIUS_PX: f64 = 20.0;

/// The image-space radius of curvature of the circle `(c, r)` on `pl` at
/// angle `m`: the circumradius of the images of three points about 2 px
/// apart.
fn image_radius(
    cam: &CameraModel,
    pl: &SurfacePlane,
    c: SurfacePoint,
    r: f64,
    m: f64,
) -> Option<f64> {
    let at =
        |a: f64| cam.project(pl.point(SurfacePoint::new(c.x + r * a.cos(), c.y + r * a.sin())));
    let (p0, p1) = (at(m)?, at(m + 1e-4)?);
    let px_per_rad = (p1.u - p0.u).hypot(p1.v - p0.v) / 1e-4;
    let d = (2.0 / px_per_rad.max(1e-9)).min(0.5);
    let (a, b, cc) = (at(m - d)?, p0, at(m + d)?);
    let (ab, bc, ca) = (
        (a.u - b.u).hypot(a.v - b.v),
        (b.u - cc.u).hypot(b.v - cc.v),
        (cc.u - a.u).hypot(cc.v - a.v),
    );
    let area2 = ((b.u - a.u) * (cc.v - a.v) - (cc.u - a.u) * (b.v - a.v)).abs();
    if area2 <= 0.0 {
        return Some(f64::INFINITY);
    }
    Some(ab * bc * ca / (2.0 * area2))
}

/// Measures every edge sample of `g` (drawn alone, flat colour, the
/// measurement ramp) on `cam`.
fn measure_edges(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    field: &FieldModel,
    item: &OnPlane<'_>,
    t: &mut Tally,
) -> Result<usize, String> {
    let mut g = item.graphic.clone();
    g.style.edge_px = EDGE_MEASURE_PX;
    if let Shape::Area { image, .. } = &mut g.shape {
        *image = None;
    }
    let (layer, st) = r
        .draw(
            gpu,
            cam,
            field,
            &[DrawItem {
                graphic: &g,
                gain: 1.0,
            }],
        )
        .map_err(|e| e.to_string())?;
    let st = st.first().copied().unwrap_or_default();
    if st.plane_skip.is_some() {
        t.front_refusals += 1;
        return Ok(0);
    }
    t.chord_max_px = t.chord_max_px.max(st.drape.chord_max_px);
    t.depth_capped += st.drape.depth_capped;
    let covered = layer.rgba.iter().filter(|p| p[3] > 0.0).count();
    let (w, h) = (f64::from(cam.raster.width), f64::from(cam.raster.height));
    let inside = f64::from(g.style.opacity);
    for (p, n, arc) in edge_samples(&g) {
        let Some(q) = cam.project(item.plane.point(p)) else {
            continue;
        };
        // The estimator reads a straight edge over +-2.5 px: an arc whose
        // image is curved tighter than MIN_EDGE_RADIUS_PX there (a ring
        // seen at grazing incidence) is not measured, and counted.
        if let Some((c, r, m)) = arc
            && image_radius(cam, item.plane, c, r, m).is_none_or(|x| x < MIN_EDGE_RADIUS_PX)
        {
            t.edge_skipped += 1;
            continue;
        }
        if !(q.u > 6.0 && q.u < w - 6.0 && q.v > 6.0 && q.v < h - 6.0) {
            continue;
        }
        let Some(q2) = cam.project(
            item.plane
                .point(SurfacePoint::new(p.x + 1e-3 * n.0, p.y + 1e-3 * n.1)),
        ) else {
            continue;
        };
        let (du, dv) = (q2.u - q.u, q2.v - q.v);
        let l = du.hypot(dv);
        if l.is_nan() || l <= 0.0 {
            continue;
        }
        match edge_crossing(&layer, q, (du / l, dv / l), inside) {
            Some(x) => {
                t.edge_max_px = t.edge_max_px.max(x.abs());
                t.edge_samples += 1;
            }
            None => t.edge_skipped += 1,
        }
    }
    Ok(covered)
}

/// Texel placement of an image area (T-LOGO (a) on a plane).
#[allow(clippy::too_many_arguments)]
fn measure_texels(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    field: &FieldModel,
    item: &OnPlane<'_>,
    store: &ImageStore,
    t: &mut Tally,
) -> Result<usize, String> {
    let g = &item.graphic;
    let Some(fill) = g.shape.image() else {
        return Ok(0);
    };
    let Some(tex) = store.get(fill.image) else {
        return Ok(0);
    };
    let (iw, ih) = (tex.width, tex.height);
    let (map, st) = r
        .draw_texel_map(
            gpu,
            cam,
            field,
            &DrawItem {
                graphic: g,
                gain: 1.0,
            },
            store,
        )
        .map_err(|e| e.to_string())?;
    if st.plane_skip.is_some() {
        t.front_refusals += 1;
        return Ok(0);
    }
    let mut n = 0usize;
    for j in 0..map.raster.height {
        for i in 0..map.raster.width {
            let Some(x) = map.at(i, j) else { continue };
            if x[3] <= 0.0 {
                continue;
            }
            if x[2] < 0.5 {
                t.texel_misses += usize::from(x[3] >= 1.0);
                continue;
            }
            let px = ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
            let s = f64::from(x[0]) / f64::from(iw);
            let v = f64::from(x[1]) / f64::from(ih);
            let local = SurfacePoint::new(
                fill.x_min_m + s * (fill.x_max_m - fill.x_min_m),
                fill.y_max_m - v * (fill.y_max_m - fill.y_min_m),
            );
            let p = local_to_point(field, &g.anchor, local).and_then(|f| cam.project(f));
            // And the f64 ray-plane reference must agree that this pixel
            // sees the image.
            let reference = texel_under_pixel(cam, field, &g.anchor, fill, iw, ih, px);
            match (p, reference) {
                (Some(p), Some(_)) => {
                    let d = (p.u - px.u).hypot(p.v - px.v);
                    if d.is_finite() {
                        t.texel_max_px = t.texel_max_px.max(d);
                        n += 1;
                    } else {
                        t.texel_misses += 1;
                    }
                }
                _ => t.texel_misses += 1,
            }
        }
    }
    t.texel_pixels += n;
    Ok(n)
}

/// Fiducial centroids of an image area wherever a texel covers at least 3
/// px along both texel axes (module docs).
#[allow(clippy::too_many_arguments)]
fn measure_fiducials(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    field: &FieldModel,
    item: &OnPlane<'_>,
    store: &ImageStore,
    image: &TestImage,
    t: &mut Tally,
) -> Result<(), String> {
    let g = &item.graphic;
    let Some(fill) = g.shape.image() else {
        return Ok(());
    };
    let (layer, st) = r
        .draw_with(
            gpu,
            cam,
            field,
            &[DrawItem {
                graphic: g,
                gain: 1.0,
            }],
            store,
        )
        .map_err(|e| e.to_string())?;
    if st.first().is_some_and(|s| s.plane_skip.is_some()) {
        t.front_refusals += 1;
        return Ok(());
    }
    let (iw, ih) = (f64::from(image.width), f64::from(image.height));
    let to_point = |tx: f64, ty: f64| {
        let local = SurfacePoint::new(
            fill.x_min_m + tx / iw * (fill.x_max_m - fill.x_min_m),
            fill.y_max_m - ty / ih * (fill.y_max_m - fill.y_min_m),
        );
        local_to_point(field, &g.anchor, local).and_then(|f| cam.project(f))
    };
    let (w, h) = (i64::from(cam.raster.width), i64::from(cam.raster.height));
    let lum = |i: i64, j: i64| {
        let p = layer.rgba[(j * w + i) as usize];
        f64::from(p[0] + p[1] + p[2]) / 3.0
    };
    for (c, _) in &image.fiducials {
        let (Some(q), Some(qx), Some(qy)) = (
            to_point(c[0], c[1]),
            to_point(c[0] + 1.0, c[1]),
            to_point(c[0], c[1] + 1.0),
        ) else {
            continue;
        };
        let (jx, jy) = ((qx.u - q.u, qx.v - q.v), (qy.u - q.u, qy.v - q.v));
        if jx.0.hypot(jx.1) < 3.0 || jy.0.hypot(jy.1) < 3.0 {
            continue;
        }
        let det = jx.0 * jy.1 - jy.0 * jx.1;
        if det.abs() < 1e-9 {
            continue;
        }
        let texel = |u: f64, v: f64| {
            let (du, dv) = (u - q.u, v - q.v);
            (
                (jy.1 * du - jy.0 * dv) / det,
                (-jx.1 * du + jx.0 * dv) / det,
            )
        };
        let reach = 5.2 * jx.0.hypot(jx.1).max(jy.0.hypot(jy.1));
        let (i0, i1) = ((q.u - reach).floor() as i64, (q.u + reach).ceil() as i64);
        let (j0, j1) = ((q.v - reach).floor() as i64, (q.v + reach).ceil() as i64);
        if i0 < 0 || j0 < 0 || i1 >= w || j1 >= h {
            continue;
        }
        // Background: a plane `a + b du + c dv` fitted over the ring (the
        // test image's background is a gradient); window: the whole cross
        // with its filter blur, so no arm is cut at the window's edge.
        let mut ata = [[0.0f64; 3]; 3];
        let mut atb = [0.0f64; 3];
        let mut window = Vec::new();
        for j in j0..=j1 {
            for i in i0..=i1 {
                let (pu, pv) = (i as f64 + 0.5, j as f64 + 0.5);
                let (a, b) = texel(pu, pv);
                let m = a.abs().max(b.abs());
                let l = lum(i, j);
                if (FIDUCIAL_RING_TEXELS.0..=FIDUCIAL_RING_TEXELS.1).contains(&m) {
                    let row = [1.0, pu - q.u, pv - q.v];
                    for r in 0..3 {
                        for c in 0..3 {
                            ata[r][c] += row[r] * row[c];
                        }
                        atb[r] += row[r] * l;
                    }
                } else if m <= FIDUCIAL_WINDOW_TEXELS {
                    window.push((pu, pv, l));
                }
            }
        }
        let Some(bg) = solve3(ata, atb) else {
            continue;
        };
        if window.is_empty() {
            continue;
        }
        let (mut su, mut sv, mut sw) = (0.0, 0.0, 0.0);
        for (pu, pv, l) in window {
            let wgt = (l - (bg[0] + bg[1] * (pu - q.u) + bg[2] * (pv - q.v))).abs();
            su += wgt * pu;
            sv += wgt * pv;
            sw += wgt;
        }
        if sw <= 0.0 {
            continue;
        }
        let d = (su / sw - q.u).hypot(sv / sw - q.v);
        t.fiducial_max_px = t.fiducial_max_px.max(d);
        t.fiducials += 1;
    }
    Ok(())
}

/// The fiducial window and background ring, texels (max norm from the
/// fiducial centre): the cross reaches 3.5 texels and its bilinear blur
/// 4.5; the nearest other feature of the test image (the patch row) blurs
/// in beyond 5.
const FIDUCIAL_WINDOW_TEXELS: f64 = 4.4;
const FIDUCIAL_RING_TEXELS: (f64, f64) = (4.6, 5.0);

/// Solves the 3 x 3 system `a x = b` (Cramer); `None` when singular.
fn solve3(a: [[f64; 3]; 3], b: [f64; 3]) -> Option<[f64; 3]> {
    let det = |m: [[f64; 3]; 3]| {
        m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1])
            - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
            + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0])
    };
    let d = det(a);
    if d.abs() < 1e-12 {
        return None;
    }
    let mut x = [0.0; 3];
    for (k, xk) in x.iter_mut().enumerate() {
        let mut m = a;
        for r in 0..3 {
            m[r][k] = b[r];
        }
        *xk = det(m) / d;
    }
    Some(x)
}

/// The generated test image whose PNG hash an `[[image]]` row names.
fn generated_images(file: &GraphicsFile) -> (Vec<(ImageId, TestImage)>, Vec<String>) {
    let mut out = Vec::new();
    let mut refused = Vec::new();
    for im in file.images() {
        let found = IMAGE_SEEDS.iter().find_map(|&seed| {
            IMAGE_SIDES.iter().find_map(|&side| {
                let t = TestImage::generate(seed, side, side);
                (t.decoded().sha256 == im.sha256).then_some(t)
            })
        });
        match found {
            Some(t) => out.push((im.id, t)),
            None => refused.push(format!(
                "{}: no generated test image (seeds {IMAGE_SEEDS:?}, sides {IMAGE_SIDES:?}) has its sha256",
                im.path.display()
            )),
        }
    }
    (out, refused)
}

/// The off-plane fixture: an area past the end of the first plane must be
/// refused at load with a located error (`file:line:col: key: message`).
fn extent_fixture_refused(sport: &SportDefinition) -> bool {
    let Some(pl) = sport.planes().first() else {
        return false;
    };
    let len = pl.length_m();
    let text = format!(
        "format = \"notele-graphics\"\nschema_version = 2\nsport = \"{}\"\n\n[[graphic]]\nid = 4000000000\nname = \"off_plane_fixture\"\nplane = \"under_foreground\"\nvisible = true\ntake_fade_frames = 1\nsurface = \"{}\"\nshape = \"area\"\nvertices = [{{ x = \"{:?} m\", y = \"{:?} m\" }}, {{ x = \"{:?} m\", y = \"{:?} m\" }}, {{ x = \"{:?} m\", y = \"{:?} m\" }}]\ncolour = [1, 1, 1]\nopacity = 1\ntexture_through = 0\nedge_px = 1\n",
        sport.id(),
        pl.id,
        len - 0.5,
        pl.v_min_m,
        len + 0.5,
        pl.v_min_m,
        len + 0.5,
        pl.v_max_m.min(pl.v_min_m + 0.5)
    );
    match GraphicsFile::from_toml_str("off-plane-fixture.toml", &text, sport) {
        Ok(_) => false,
        Err(e) => e.errors.iter().any(|x| {
            let s = x.to_string();
            s.starts_with("off-plane-fixture.toml:") && s.contains("leaves plane")
        }),
    }
}

pub fn eval_main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let options = LoadOptions {
        preset: a.preset.clone(),
        overrides: a.params.clone(),
    };
    let text =
        std::fs::read_to_string(&a.sport).map_err(|e| format!("{}: {e}", a.sport.display()))?;
    let sport =
        SportDefinition::from_toml_str_with(&a.sport.display().to_string(), &text, &options)
            .map_err(|e| {
                let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
                format!("sport file did not load:\n{}", lines.join("\n"))
            })?;
    let graphics_path = a.graphics.clone().or_else(|| default_graphics(&a.sport));
    let file = match &graphics_path {
        Some(p) => {
            let t = std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))?;
            Some(
                GraphicsFile::from_toml_str(&p.display().to_string(), &t, &sport).map_err(|e| {
                    let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
                    format!("graphics file did not load:\n{}", lines.join("\n"))
                })?,
            )
        }
        None => None,
    };
    let field = sport.field_model(SurfaceModel::Flat, 0);
    let build = sport.graphics(&sport.initial_state(), &BTreeSet::new());
    if !build.failures.is_empty() {
        return Err(format!(
            "eval plane: rule graphics failed at the initial state: {:?}",
            build.failures
        ));
    }
    let names: BTreeMap<u32, String> = sport
        .graphic_templates()
        .map(|(id, n)| (id.0, n.to_owned()))
        .collect();
    let mut items: Vec<OnPlane<'_>> = Vec::new();
    let file_graphics: Vec<(Graphic, String)> = file
        .as_ref()
        .map(|f| {
            f.graphics()
                .iter()
                .cloned()
                .zip(f.graphic_names().iter().cloned())
                .collect()
        })
        .unwrap_or_default();
    for (g, name) in build
        .graphics
        .iter()
        .map(|g| (g.clone(), names.get(&g.id.0).cloned().unwrap_or_default()))
        .chain(file_graphics)
    {
        if let Some(SurfaceRef::Plane(id)) = g.surface()
            && let Some(plane) = field.plane(&id)
        {
            items.push(OnPlane {
                graphic: g,
                name,
                plane,
            });
        }
    }
    if items.is_empty() {
        return Err(format!(
            "eval plane: {} has no graphic on a surface plane",
            a.sport.display()
        ));
    }
    let (images, refused) = file
        .as_ref()
        .map_or((Vec::new(), Vec::new()), generated_images);
    println!(
        "eval plane: sport {} ({}, schema {}): {} planes; {} graphics on planes ({} image areas); graphics file {}",
        a.sport.display(),
        sport.id(),
        sport.schema_version(),
        sport.planes().len(),
        items.len(),
        items
            .iter()
            .filter(|i| i.graphic.shape.image().is_some())
            .count(),
        graphics_path
            .as_ref()
            .map_or("none".to_owned(), |p| p.display().to_string())
    );
    for r in &refused {
        println!("eval plane: ALARM image refused: {r}");
    }

    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let adapter = gpu.describe();
    println!("eval plane: adapter {adapter}");
    let ctx = Context::from_env(&ProcessEnv)?;
    let mut violations = Vec::new();
    if ctx.class == EvidenceClass::Ci && !gpu.is_software() {
        violations.push(format!(
            "CI evidence needs the software rasterizer, got {adapter}"
        ));
    }
    let mut store = ImageStore::new();
    let mut loaded = 0usize;
    for (id, t) in &images {
        match store.insert(&gpu, *id, &ImageTexels::from_decoded(&t.decoded())) {
            Ok(()) => loaded += 1,
            Err(e) => println!("eval plane: ALARM {e}"),
        }
    }
    let image_of = |g: &Graphic| {
        g.shape
            .image()
            .and_then(|f| images.iter().find(|(id, _)| *id == f.image).map(|(_, t)| t))
    };
    let r = FieldGraphicsRenderer::new(&gpu, notele_core::geometry::ImageSize::HD_1080)
        .map_err(|e| e.to_string())?;
    let mut rng = SplitMix64::new(a.seed ^ 0x706c_616e);
    let mut by: BTreeMap<(String, &'static str), Tally> = BTreeMap::new();
    let planes: Vec<&SurfacePlane> = {
        let mut seen = BTreeSet::new();
        items
            .iter()
            .filter(|i| seen.insert(i.plane.id))
            .map(|i| i.plane)
            .collect()
    };
    let mut counts = PlaneCounts {
        poses_wanted: a.poses,
        poses_fewest: usize::MAX,
        planes_measured: planes.len(),
        image_graphics: items
            .iter()
            .filter(|i| i.graphic.shape.image().is_some())
            .count(),
        images_named: file.as_ref().map_or(0, |f| f.images().len()),
        images_loaded: loaded,
        ..Default::default()
    };
    for pl in &planes {
        let on: Vec<&OnPlane<'_>> = items.iter().filter(|i| i.plane.id == pl.id).collect();
        for family in [Family::Far, Family::Near] {
            let mut t = Tally::default();
            let mut tries = 0usize;
            while t.poses < a.poses && tries < a.poses * 40 {
                tries += 1;
                let aim = on[tries % on.len()];
                let Some(c) = centre(&aim.graphic) else { break };
                let Some(cam) = pose(&mut rng, family, pl, pl.point(c)) else {
                    continue;
                };
                let mut pt = Tally::default();
                let mut covered = 0usize;
                for item in &on {
                    covered = covered.max(measure_edges(&gpu, &r, &cam, &field, item, &mut pt)?);
                    measure_texels(&gpu, &r, &cam, &field, item, &store, &mut pt)?;
                    if let Some(img) = image_of(&item.graphic) {
                        measure_fiducials(&gpu, &r, &cam, &field, item, &store, img, &mut pt)?;
                    }
                }
                if covered < MIN_POSE_PIXELS {
                    continue;
                }
                pt.poses = 1;
                println!(
                    "eval plane: {} {} pose {}: focal {:.0} px, centre ({:.1}, {:.1}, {:.1}): texel max {:.4} px ({} px), edges max {:.4} px ({} samples, {} skipped), fiducials max {:.4} px ({}), chord max {:.4} px",
                    pl.id,
                    family.name(),
                    t.poses + 1,
                    cam.pose.ptz.focal_px,
                    cam.centre().x,
                    cam.centre().y,
                    cam.centre().z,
                    pt.texel_max_px,
                    pt.texel_pixels,
                    pt.edge_max_px,
                    pt.edge_samples,
                    pt.edge_skipped,
                    pt.fiducial_max_px,
                    pt.fiducials,
                    pt.chord_max_px
                );
                t.add(&pt);
            }
            counts.poses_fewest = counts.poses_fewest.min(t.poses);
            counts.all.add(&t);
            by.insert((pl.id.to_string(), family.name()), t);
        }
        // Head-on fiducial poses: 4 px per texel, square on to the face.
        for item in on.iter().filter(|i| i.graphic.shape.image().is_some()) {
            let (Some(img), Some(fill)) = (image_of(&item.graphic), item.graphic.shape.image())
            else {
                continue;
            };
            let mid = SurfacePoint::new(
                0.5 * (fill.x_min_m + fill.x_max_m),
                0.5 * (fill.y_min_m + fill.y_max_m),
            );
            let Some(target) = local_to_point(&field, &item.graphic.anchor, mid) else {
                continue;
            };
            let texel = ((fill.x_max_m - fill.x_min_m) / f64::from(img.width))
                .max((fill.y_max_m - fill.y_min_m) / f64::from(img.height));
            let eye = target.offset(pl.normal(), 30.0);
            let cam = aimed_camera(
                eye,
                target,
                4.0 * 30.0 / texel,
                RadialDistortion { k1: 0.0, k2: 0.0 },
            );
            let mut pt = Tally::default();
            measure_fiducials(&gpu, &r, &cam, &field, item, &store, img, &mut pt)?;
            measure_texels(&gpu, &r, &cam, &field, item, &store, &mut pt)?;
            println!(
                "eval plane: {} head-on '{}': {} fiducials, centroid max {:.4} px; texel max {:.4} px",
                pl.id, item.name, pt.fiducials, pt.fiducial_max_px, pt.texel_max_px
            );
            counts.all.add(&pt);
            by.entry((pl.id.to_string(), "head_on"))
                .or_default()
                .add(&pt);
        }
        // The back side: every graphic on the plane from behind it.
        let target = on
            .first()
            .and_then(|i| centre(&i.graphic))
            .map(|c| pl.point(c));
        if let Some(target) = target {
            let mut eye = target.offset(pl.normal(), -25.0);
            if eye.z < 0.05 {
                eye = FieldPoint::new(eye.x, eye.y, 0.05);
            }
            if pl.faces(eye) {
                violations.push(format!("{}: no back-side pose found", pl.id));
            } else {
                let cam = aimed_camera(eye, target, 3_000.0, RadialDistortion { k1: 0.0, k2: 0.0 });
                for item in &on {
                    let (layer, st) = r
                        .draw_with(
                            &gpu,
                            &cam,
                            &field,
                            &[DrawItem {
                                graphic: &item.graphic,
                                gain: 1.0,
                            }],
                            &store,
                        )
                        .map_err(|e| e.to_string())?;
                    counts.backface_items += 1;
                    counts.backface_pixels += layer.rgba.iter().filter(|p| p[3] > 0.0).count();
                    if st
                        .first()
                        .is_some_and(|s| s.plane_skip == Some(PlaneSkip::BackFace))
                    {
                        counts.backface_refused += 1;
                    }
                }
                println!(
                    "eval plane: {} back side from ({:.1}, {:.1}, {:.1}): {} graphics refused",
                    pl.id,
                    eye.x,
                    eye.y,
                    eye.z,
                    on.len()
                );
            }
        }
    }
    if counts.poses_fewest == usize::MAX {
        counts.poses_fewest = 0;
    }
    counts.extent_refused_located = extent_fixture_refused(&sport);
    let (mut metrics, judged_violations) = judge(&counts);
    violations.extend(judged_violations);
    // Per plane and family, the worst values (information beside the judged
    // totals above, which bound every one of them).
    for ((plane, family), t) in &by {
        let key = format!("{plane}_{family}");
        for (what, v, unit) in [
            ("texel_max", t.texel_max_px, "px"),
            ("edge_max", t.edge_max_px, "px"),
            ("fiducial_max", t.fiducial_max_px, "px"),
            ("poses", t.poses as f64, "count"),
        ] {
            metrics.push(Metric::info(&format!("{what}_{key}"), v, unit));
        }
    }
    for pl in &planes {
        metrics.push(Metric::info(&format!("tilt_{}", pl.id), pl.tilt_rad, "rad"));
    }
    let mut notes = vec![
        format!("adapter: {adapter}"),
        format!("sport: {}", a.sport.display()),
        format!(
            "graphics: {}",
            graphics_path.map_or("none".to_owned(), |p| p.display().to_string())
        ),
        format!("seed: {}; poses per plane and family: {}", a.seed, a.poses),
    ];
    notes.extend(refused.iter().map(|r| format!("refused: {r}")));
    notes.extend(violations.iter().map(|v| format!("violation: {v}")));
    let report = ctx.report("T-PLANE", None, metrics, notes)?;
    let ok = ctx.finish(&report)?;
    Ok(ok && violations.is_empty())
}

/// `<sport dir>/../graphics/<sport file stem>-planes.toml`, when it exists.
fn default_graphics(sport: &Path) -> Option<PathBuf> {
    let stem = sport.file_stem()?.to_str()?;
    let p = sport
        .parent()?
        .parent()?
        .join("graphics")
        .join(format!("{stem}-planes.toml"));
    p.is_file().then_some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn good() -> PlaneCounts {
        PlaneCounts {
            all: Tally {
                poses: 12,
                texel_max_px: 0.002,
                texel_pixels: 50_000,
                texel_misses: 0,
                edge_max_px: 0.03,
                edge_samples: 400,
                edge_skipped: 10,
                fiducial_max_px: 0.02,
                fiducials: 30,
                chord_max_px: 0.009,
                depth_capped: 0,
                front_refusals: 0,
            },
            poses_wanted: 2,
            poses_fewest: 2,
            planes_measured: 3,
            image_graphics: 3,
            backface_items: 6,
            backface_refused: 6,
            backface_pixels: 0,
            extent_refused_located: true,
            images_named: 2,
            images_loaded: 2,
        }
    }

    #[test]
    fn the_judgement_passes_good_counts_and_judges_every_measure() {
        let (m, v) = judge(&good());
        assert!(v.is_empty(), "{v:?}");
        for name in [
            "texel_placement_max",
            "fiducial_centroid_max",
            "edge_placement_max",
            "chord_max",
            "backface_pixels_drawn",
            "backface_refusals",
            "extent_refused_at_load",
            "poses_per_plane_and_family",
        ] {
            assert!(
                m.iter().any(|x| x.name == name && x.threshold.is_some()),
                "{name} is judged"
            );
        }
    }

    type Mutate = Box<dyn Fn(&mut PlaneCounts)>;

    #[test]
    fn each_failure_is_a_violation() {
        let cases: Vec<(&str, Mutate)> = vec![
            (
                "texel_placement_max",
                Box::new(|c| c.all.texel_max_px = 0.051),
            ),
            (
                "fiducial_centroid_max",
                Box::new(|c| c.all.fiducial_max_px = 0.11),
            ),
            ("edge_placement_max", Box::new(|c| c.all.edge_max_px = 0.2)),
            ("chord_max", Box::new(|c| c.all.chord_max_px = 0.03)),
            ("depth_capped", Box::new(|c| c.all.depth_capped = 1)),
            ("front_refusals", Box::new(|c| c.all.front_refusals = 1)),
            ("backface_pixels_drawn", Box::new(|c| c.backface_pixels = 1)),
            ("backface_refusals", Box::new(|c| c.backface_refused = 5)),
            (
                "extent_refused_at_load",
                Box::new(|c| c.extent_refused_located = false),
            ),
            (
                "poses_per_plane_and_family",
                Box::new(|c| c.poses_fewest = 1),
            ),
            ("texel_misses", Box::new(|c| c.all.texel_misses = 1)),
            ("fiducials_measured", Box::new(|c| c.all.fiducials = 23)),
            ("images_loaded", Box::new(|c| c.images_loaded = 1)),
            ("edge_samples", Box::new(|c| c.all.edge_samples = 99)),
        ];
        for (name, f) in cases {
            let mut c = good();
            f(&mut c);
            let (_, v) = judge(&c);
            assert!(v.iter().any(|x| x.starts_with(name)), "{name}: {v:?}");
        }
    }

    #[test]
    fn without_image_areas_the_texel_measures_are_not_claimed() {
        let mut c = good();
        c.image_graphics = 0;
        c.all.texel_pixels = 0;
        c.all.fiducials = 0;
        let (m, v) = judge(&c);
        assert!(v.is_empty(), "{v:?}");
        assert!(!m.iter().any(|x| x.name == "texel_placement_max"));
    }

    #[test]
    fn arguments_and_the_default_graphics_file() {
        assert!(parse(&[]).is_err());
        let a = parse(&["--sport".into(), "s.toml".into(), "--reduced".into()]).unwrap();
        assert_eq!(a.poses, REDUCED_POSES);
        assert!(
            parse(&[
                "--sport".into(),
                "s.toml".into(),
                "--poses".into(),
                "0".into()
            ])
            .is_err()
        );
        let root = crate::workspace::root().unwrap();
        assert_eq!(
            default_graphics(&root.join("data/sports/toy.toml")),
            Some(root.join("data/graphics/toy-planes.toml"))
        );
        assert_eq!(default_graphics(&root.join("data/sports/ncaa.toml")), None);
    }

    #[test]
    fn the_extent_fixture_is_refused_for_the_toy() {
        let root = crate::workspace::root().unwrap();
        let text = std::fs::read_to_string(root.join("data/sports/toy.toml")).unwrap();
        let sport = SportDefinition::from_toml_str("toy.toml", &text).unwrap();
        assert!(extent_fixture_refused(&sport));
    }
}
