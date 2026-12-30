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
//! all 1080p, on the plane's visible side, each aimed at one graphic in
//! turn (every graphic at least once per family) and accepted from the
//! geometry (the aimed graphic projects and covers at least 300 px), never
//! from the render.
//!
//! Every sample of every measure is first classified from the analytic
//! geometry alone, before the render is read: excluded with a reason, or
//! measurable. A measurable sample the render does not show is a **miss**
//! and fails. Per graphic and pose family the run counts attempted,
//! excluded (by reason), missing and measured samples, and every graphic
//! the files promise has its own judged floor in each family.
//! - Edges (T-LOGO (c)): straight edges at their quarter points, arc
//!   pieces at their midpoints, the graphic drawn alone in flat colour with
//!   a 3 px ramp, read along the edge's image normal over +-3 px. The
//!   shader's cover is modelled on the CPU from the geometry (signed image
//!   distance to the projected outline, the shape's containment through
//!   the f64 ray-plane hit, the front-side mask); a sample is measurable
//!   when it projects inside the raster with the window's margin, its image
//!   curvature is at least 20 px, and the modelled profile is clear outside
//!   the edge, crosses half the opacity within 0.5 px of it and crosses
//!   steeply: the render's half floats (alpha and edge distance, 2^-11 of
//!   their size) can move the crossing by at most 0.01 px (a flat crossing
//!   near a thin band's peak is excluded, its residual would be precision,
//!   not placement). The error is the render's crossing against the
//!   modelled one (0.1 px).
//! - Texels (T-LOGO (a) on a plane): every pixel the GPU filled, its texel
//!   mapped back through the plane to image pixels in f64 against the pixel
//!   centre (0.05 px); and an interior grid every 4 px (the pixel's ray
//!   meets the face inside the area and the fill rectangle, more than 2 px
//!   from their edges) that the GPU must have filled.
//! - Fiducials (T-LOGO (b), 0.1 px): measurable where they project, a
//!   texel covers at least 3 px along both texel axes and the window is in
//!   the raster, including one head-on pose per image area at 4 px per
//!   texel: the centroid of `|luma - background|` over the texel-space
//!   square around the fiducial over the whole cross (4.4 texels), the
//!   background a plane fitted over the texel-space ring 4.6 to 5 texels
//!   out (the test image's background is a gradient), against the
//!   fiducial's f64 projection.
//! - The tessellation's worst chord (SPEC §4.8, 0.02 px) and depth caps.
//!
//! Back side: per plane, a pose behind it; every graphic on it is drawn and
//! must leave 0 pixels with the refusal recorded. Extent: a fixture graphic
//! off the first plane must fail to load with a located error.
//!
//! The judgement is a pure function of the counts ([`judge`]), so it is
//! unit-tested without a GPU. Two negative controls (GPU tests, run by
//! `scripts/ci-local.sh` part unit) must FAIL it: the toy's wall outline at
//! opacity 0, and a graphic whose reference is moved by 0.2 px.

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
use notele_render::{DrawItem, FieldGraphicsRenderer, GpuContext};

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

/// The pose families each graphic needs measured coverage in.
pub const FAMILIES: [&str; 2] = ["far", "near"];
/// Per graphic and pose family: measured edge samples at least.
pub const EDGE_FLOOR: usize = 6;
/// Per image area and pose family: measured interior texel samples (the
/// analytic grid, every [`TEXEL_GRID_PX`] px) at least.
pub const TEXEL_FLOOR: usize = 100;
/// Per image area over every pose: measured fiducials at least (the
/// head-on pose alone has 8).
pub const FIDUCIAL_FLOOR: usize = 8;
/// Spacing of the analytic interior grid of an image area, px.
const TEXEL_GRID_PX: u32 = 4;
/// The edge profile runs `-PROFILE_PX..PROFILE_PX` along the imaged normal:
/// with the 3 px ramp (linear within 1.5 px) and the bilinear read's 1.42
/// px reach, the ends are saturated on a clean edge.
const PROFILE_PX: f64 = 3.0;
/// The render's targets are half floats: the edge distance `R16Float`, the
/// layer `Rgba16Float` (`notele-render` `draw.rs`). An 11-bit significand
/// keeps a stored value within 2^-11 of its own size.
const HALF_REL: f64 = 1.0 / 2048.0;
/// A sample's crossing is measured only when the render's half floats alone
/// cannot move it by more than this, px: a tenth of the 0.1 px edge limit
/// (review R2-N1).
const CONDITION_PX: f64 = 0.01;

/// One measure (texels, edges or fiducials) of one graphic in one pose
/// family: every sample attempted is excluded (from the analytic geometry,
/// before the render is read, with its reason), missing (measurable by the
/// geometry, not found in the render: a failure) or measured.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Coverage {
    pub attempted: usize,
    pub excluded: BTreeMap<&'static str, usize>,
    pub missing: usize,
    pub measured: usize,
    /// Worst measured error, px.
    pub max_px: f64,
}

impl Coverage {
    fn exclude(&mut self, why: &'static str) {
        self.attempted += 1;
        *self.excluded.entry(why).or_default() += 1;
    }

    fn miss(&mut self) {
        self.attempted += 1;
        self.missing += 1;
    }

    fn measure(&mut self, err: f64) {
        self.attempted += 1;
        self.measured += 1;
        self.max_px = self.max_px.max(err);
    }

    fn add(&mut self, o: &Coverage) {
        self.attempted += o.attempted;
        for (k, v) in &o.excluded {
            *self.excluded.entry(k).or_default() += v;
        }
        self.missing += o.missing;
        self.measured += o.measured;
        self.max_px = self.max_px.max(o.max_px);
    }

    pub fn excluded_total(&self) -> usize {
        self.excluded.values().sum()
    }

    fn line(&self) -> String {
        let why: Vec<String> = self
            .excluded
            .iter()
            .map(|(k, v)| format!("{v} {k}"))
            .collect();
        format!(
            "{} measured, {} missing, {} excluded ({}) of {}; max {:.4} px",
            self.measured,
            self.missing,
            self.excluded_total(),
            if why.is_empty() {
                "none".to_owned()
            } else {
                why.join(", ")
            },
            self.attempted,
            self.max_px
        )
    }
}

/// One graphic in one pose family (`far`, `near`, `head_on`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ItemCoverage {
    /// Poses aimed at it that the geometry put in view.
    pub poses: usize,
    pub edges: Coverage,
    pub texels: Coverage,
    pub fiducials: Coverage,
    /// Image pixels whose GPU texel was compared (all of them, not the
    /// grid), information.
    pub texel_pixels: usize,
}

impl ItemCoverage {
    fn add(&mut self, o: &ItemCoverage) {
        self.poses += o.poses;
        self.edges.add(&o.edges);
        self.texels.add(&o.texels);
        self.fiducials.add(&o.fiducials);
        self.texel_pixels += o.texel_pixels;
    }
}

/// Everything [`judge`] needs.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlaneCounts {
    /// Every graphic on a plane the sport (and graphics) file promises.
    pub promised: BTreeSet<String>,
    /// Those that are image areas.
    pub image_items: BTreeSet<String>,
    /// Per (graphic, family).
    pub items: BTreeMap<(String, &'static str), ItemCoverage>,
    /// Poses wanted per plane and family, and the fewest any got.
    pub poses_wanted: usize,
    pub poses_fewest: usize,
    pub planes_measured: usize,
    pub chord_max_px: f64,
    pub depth_capped: u32,
    /// Graphics refused on a pose in front of their plane (must be none).
    pub front_refusals: usize,
    pub backface_items: usize,
    pub backface_refused: usize,
    pub backface_pixels: usize,
    /// The off-plane fixture was refused at load with a located error.
    pub extent_refused_located: bool,
    pub images_named: usize,
    pub images_loaded: usize,
}

impl PlaneCounts {
    fn total(&self, f: impl Fn(&ItemCoverage) -> &Coverage) -> Coverage {
        let mut c = Coverage::default();
        for i in self.items.values() {
            c.add(f(i));
        }
        c
    }
}

/// A metric name part: lowercase, `[a-z0-9_]`.
fn slug(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

/// The T-PLANE judgement (ACCEPTANCE §11.4): every measure is judged, none
/// is information only, and every promised graphic has its own coverage
/// floor in every pose family; excluded samples are reported by reason.
/// Returns the metrics and the violations.
pub fn judge(c: &PlaneCounts) -> (Vec<Metric>, Vec<String>) {
    let (edges, texels, fids) = (
        c.total(|i| &i.edges),
        c.total(|i| &i.texels),
        c.total(|i| &i.fiducials),
    );
    let mut judged: Vec<(String, f64, &str, Op, f64)> = vec![
        (
            "planes_measured".into(),
            c.planes_measured as f64,
            "count",
            Op::Ge,
            1.0,
        ),
        (
            "poses_per_plane_and_family".into(),
            c.poses_fewest as f64,
            "count",
            Op::Ge,
            c.poses_wanted as f64,
        ),
        (
            "edge_placement_max".into(),
            edges.max_px,
            "px",
            Op::Le,
            FIDUCIAL_LIMIT_PX,
        ),
        (
            "edges_missing".into(),
            edges.missing as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "chord_max".into(),
            c.chord_max_px,
            "px",
            Op::Le,
            TESSELLATION_LIMIT_PX,
        ),
        (
            "depth_capped".into(),
            f64::from(c.depth_capped),
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "front_refusals".into(),
            c.front_refusals as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "backface_pixels_drawn".into(),
            c.backface_pixels as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "backface_refusals".into(),
            c.backface_refused as f64,
            "count",
            Op::Eq,
            c.backface_items as f64,
        ),
        (
            "backface_items".into(),
            c.backface_items as f64,
            "count",
            Op::Ge,
            1.0,
        ),
        (
            "extent_refused_at_load".into(),
            f64::from(u8::from(c.extent_refused_located)),
            "bool",
            Op::Eq,
            1.0,
        ),
        (
            "images_loaded".into(),
            c.images_loaded as f64,
            "count",
            Op::Eq,
            c.images_named as f64,
        ),
    ];
    if !c.image_items.is_empty() {
        judged.extend([
            (
                "texel_placement_max".into(),
                texels.max_px,
                "px",
                Op::Le,
                TEXEL_LIMIT_PX,
            ),
            (
                "texels_missing".into(),
                texels.missing as f64,
                "count",
                Op::Eq,
                0.0,
            ),
            (
                "fiducial_centroid_max".into(),
                fids.max_px,
                "px",
                Op::Le,
                FIDUCIAL_LIMIT_PX,
            ),
            (
                "fiducials_missing".into(),
                fids.missing as f64,
                "count",
                Op::Eq,
                0.0,
            ),
        ]);
    }
    let get = |name: &str, family: &'static str| c.items.get(&(name.to_owned(), family));
    for name in &c.promised {
        for family in FAMILIES {
            let n = get(name, family).map_or(0, |i| i.edges.measured);
            judged.push((
                format!("edges_measured_{}_{family}", slug(name)),
                n as f64,
                "count",
                Op::Ge,
                EDGE_FLOOR as f64,
            ));
        }
        if c.image_items.contains(name) {
            for family in FAMILIES {
                let n = get(name, family).map_or(0, |i| i.texels.measured);
                judged.push((
                    format!("texels_measured_{}_{family}", slug(name)),
                    n as f64,
                    "count",
                    Op::Ge,
                    TEXEL_FLOOR as f64,
                ));
            }
            let n: usize = c
                .items
                .iter()
                .filter(|((n, _), _)| n == name)
                .map(|(_, i)| i.fiducials.measured)
                .sum();
            judged.push((
                format!("fiducials_measured_{}", slug(name)),
                n as f64,
                "count",
                Op::Ge,
                FIDUCIAL_FLOOR as f64,
            ));
        }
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
        metrics.push(Metric::judged(&name, value, unit, op, limit));
    }
    // Exclusions by measure and reason, reported (their bound is the
    // per-graphic floor above).
    for (what, cov) in [("edges", &edges), ("texels", &texels), ("fiducials", &fids)] {
        metrics.push(Metric::info(
            &format!("{what}_measured"),
            cov.measured as f64,
            "count",
        ));
        for (why, n) in &cov.excluded {
            metrics.push(Metric::info(
                &format!("{what}_excluded_{}", slug(why)),
                *n as f64,
                "count",
            ));
        }
    }
    (metrics, violations)
}

/// A graphic on a plane, with its plane.
struct OnPlane<'a> {
    graphic: Graphic,
    name: String,
    plane: &'a SurfacePlane,
}

/// A deliberate error for the negative controls: the named graphic's
/// reference (edges, texels and fiducials) moved by `shift_px` px along
/// image `u` or the edge normal, so a correct render must fail.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Injection {
    pub graphic: Option<String>,
    pub shift_px: f64,
}

impl Injection {
    fn shift(&self, name: &str) -> f64 {
        if self.graphic.as_deref() == Some(name) {
            self.shift_px
        } else {
            0.0
        }
    }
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

/// Whether the geometry puts `g` in view of `cam`: every outline point
/// projects and the outline's image box covers at least
/// [`MIN_POSE_PIXELS`] of the raster.
fn in_view(cam: &CameraModel, pl: &SurfacePlane, g: &Graphic) -> bool {
    let Ok(o) = shape_outline(&g.anchor, &g.shape) else {
        return false;
    };
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for p in &o.xy {
        let Some(q) = cam.project(pl.point(*p)) else {
            return false;
        };
        b = [b[0].min(q.u), b[1].min(q.v), b[2].max(q.u), b[3].max(q.v)];
    }
    let (w, h) = (f64::from(cam.raster.width), f64::from(cam.raster.height));
    let area = (b[2].min(w) - b[0].max(0.0)).max(0.0) * (b[3].min(h) - b[1].max(0.0)).max(0.0);
    area >= MIN_POSE_PIXELS as f64
}

/// The shader's cover of one graphic, modelled on the CPU from the
/// geometry alone (`field.wgsl`, `draw.rs`): a pixel's coverage is
/// `clamp(0.5 + sd / edge_px, 0, 1)` times the opacity, with `sd` the
/// image distance from its centre to the projected outline (outline edges,
/// not seams), positive inside the shape (the pixel's ray meets the plane
/// from its front inside the shape, f64) and the pixel unpainted without a
/// front-side hit. Read bilinearly like `Layer::bilinear_alpha`.
struct CoverModel<'a> {
    cam: &'a CameraModel,
    plane: &'a SurfacePlane,
    graphic: &'a Graphic,
    outline_band: Option<notele_core::field::OutlineBand>,
    /// Projected outline edges, about 1 px pieces along the true curves.
    segs: Vec<(ImagePoint, ImagePoint)>,
    edge_px: f64,
    opacity: f64,
}

impl<'a> CoverModel<'a> {
    fn new(cam: &'a CameraModel, plane: &'a SurfacePlane, graphic: &'a Graphic) -> Option<Self> {
        let o = shape_outline(&graphic.anchor, &graphic.shape).ok()?;
        let n = o.xy.len();
        let mut segs = Vec::new();
        for i in 0..n {
            if o.kinds[i] != EdgeKind::Outline {
                continue;
            }
            let (a, b) = (o.xy[i], o.xy[(i + 1) % n]);
            let at = |t: f64| match o.curves[i] {
                EdgeCurve::Line => SurfacePoint::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y)),
                EdgeCurve::Arc { centre, radius_m } => {
                    let pa = (a.y - centre.y).atan2(a.x - centre.x);
                    let pb = (b.y - centre.y).atan2(b.x - centre.x);
                    let mut d = (pb - pa).rem_euclid(std::f64::consts::TAU);
                    if d > std::f64::consts::PI {
                        d -= std::f64::consts::TAU;
                    }
                    let m = pa + t * d;
                    SurfacePoint::new(centre.x + radius_m * m.cos(), centre.y + radius_m * m.sin())
                }
            };
            let (qa, qb) = (cam.project(plane.point(a))?, cam.project(plane.point(b))?);
            let k = (qa.distance(qb).ceil() as usize).clamp(1, 4096);
            let mut prev = qa;
            for j in 1..=k {
                let q = cam.project(plane.point(at(j as f64 / k as f64)))?;
                segs.push((prev, q));
                prev = q;
            }
        }
        let outline_band = match &graphic.shape {
            Shape::Outline { vertices, width_m } => {
                Some(notele_core::field::OutlineBand::new(vertices, *width_m).ok()?)
            }
            _ => None,
        };
        Some(CoverModel {
            cam,
            plane,
            graphic,
            outline_band,
            segs,
            edge_px: f64::from(EDGE_MEASURE_PX),
            opacity: f64::from(graphic.style.opacity),
        })
    }

    /// The local point under a pixel, `None` without a front-side hit.
    fn local(&self, px: ImagePoint) -> Option<SurfacePoint> {
        let ray = self.cam.pixel_ray(px)?;
        let (uv, _) = self.plane.intersect(&ray)?;
        let notele_core::scene::Anchor::Field {
            origin,
            heading_rad,
            ..
        } = self.graphic.anchor
        else {
            return None;
        };
        let (dx, dy) = (uv.x - origin.x, uv.y - origin.y);
        let (s, c) = heading_rad.sin_cos();
        Some(SurfacePoint::new(c * dx + s * dy, -s * dx + c * dy))
    }

    fn contains(&self, p: SurfacePoint) -> bool {
        match &self.graphic.shape {
            Shape::Stripe { a, b, width_m } => {
                let (dx, dy) = (b.x - a.x, b.y - a.y);
                let l2 = dx * dx + dy * dy;
                let t = ((p.x - a.x) * dx + (p.y - a.y) * dy) / l2;
                let off = ((p.x - a.x) * dy - (p.y - a.y) * dx).abs() / l2.sqrt();
                (0.0..=1.0).contains(&t) && off <= 0.5 * width_m
            }
            Shape::Area { vertices, .. } => {
                let n = vertices.len();
                let mut inside = false;
                for k in 0..n {
                    let (a, b) = (vertices[k], vertices[(k + 1) % n]);
                    if (a.y > p.y) != (b.y > p.y) {
                        let x = a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y);
                        if p.x < x {
                            inside = !inside;
                        }
                    }
                }
                inside
            }
            Shape::Arc { .. } => self
                .graphic
                .shape
                .arc_band()
                .and_then(Result::ok)
                .is_some_and(|b| b.contains(p)),
            Shape::Outline { .. } => self.outline_band.as_ref().is_some_and(|b| b.contains(p)),
        }
    }

    /// Whether `px` sees an image area's interior: its ray meets the face
    /// inside the area and the fill rectangle, more than `margin_px` (in
    /// the local scale there) from the polygon's and the rectangle's edges.
    fn interior(
        &self,
        px: ImagePoint,
        fill: &notele_core::scene::AreaImage,
        margin_px: f64,
    ) -> bool {
        let (Some(l), Some(lx), Some(ly)) = (
            self.local(px),
            self.local(ImagePoint::new(px.u + 1.0, px.v)),
            self.local(ImagePoint::new(px.u, px.v + 1.0)),
        ) else {
            return false;
        };
        let m_per_px = l.distance(lx).max(l.distance(ly));
        let Shape::Area { vertices, .. } = &self.graphic.shape else {
            return false;
        };
        if !self.contains(l) {
            return false;
        }
        let edge = |a: SurfacePoint, b: SurfacePoint| {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let l2 = dx * dx + dy * dy;
            let t = (((l.x - a.x) * dx + (l.y - a.y) * dy) / l2).clamp(0.0, 1.0);
            (l.x - a.x - t * dx).hypot(l.y - a.y - t * dy)
        };
        let n = vertices.len();
        let to_polygon = (0..n)
            .map(|k| edge(vertices[k], vertices[(k + 1) % n]))
            .fold(f64::INFINITY, f64::min);
        let to_rect = (l.x - fill.x_min_m)
            .min(fill.x_max_m - l.x)
            .min(l.y - fill.y_min_m)
            .min(fill.y_max_m - l.y);
        to_polygon > margin_px * m_per_px && to_rect > margin_px * m_per_px
    }

    /// Image distance from `px` to the nearest of `segs`.
    fn distance(px: ImagePoint, segs: &[(ImagePoint, ImagePoint)]) -> f64 {
        segs.iter()
            .map(|(a, b)| notele_render::drape::segment_distance(px, *a, *b))
            .fold(f64::INFINITY, f64::min)
    }

    fn pixel(&self, i: i64, j: i64, segs: &[(ImagePoint, ImagePoint)]) -> f64 {
        let px = ImagePoint::new(i as f64 + 0.5, j as f64 + 0.5);
        let Some(local) = self.local(px) else {
            return 0.0;
        };
        let d = Self::distance(px, segs);
        let sd = if self.contains(local) { d } else { -d };
        (0.5 + sd / self.edge_px).clamp(0.0, 1.0) * self.opacity
    }

    /// Bilinear alpha at `p` from pixel centres, as `Layer::bilinear_alpha`.
    fn alpha(&self, p: ImagePoint, segs: &[(ImagePoint, ImagePoint)]) -> f64 {
        let (x, y) = (p.u - 0.5, p.v - 0.5);
        let (i, j) = (x.floor(), y.floor());
        let (fx, fy) = (x - i, y - j);
        let (i, j) = (i as i64, j as i64);
        self.pixel(i, j, segs) * (1.0 - fx) * (1.0 - fy)
            + self.pixel(i + 1, j, segs) * fx * (1.0 - fy)
            + self.pixel(i, j + 1, segs) * (1.0 - fx) * fy
            + self.pixel(i + 1, j + 1, segs) * fx * fy
    }

    /// The outline pieces within `reach` px of `q`.
    fn near(&self, q: ImagePoint, reach: f64) -> Vec<(ImagePoint, ImagePoint)> {
        self.segs
            .iter()
            .filter(|(a, b)| notele_render::drape::segment_distance(q, *a, *b) <= reach)
            .copied()
            .collect()
    }
}

/// The crossing of `half` along `-PROFILE_PX..PROFILE_PX` nearest 0, from
/// `at(s)`.
fn crossing(at: &dyn Fn(f64) -> Option<f64>, half: f64) -> Option<f64> {
    let lo = at(-PROFILE_PX)?;
    let steps = (2.0 * PROFILE_PX / 0.05).round() as i32;
    let mut best: Option<f64> = None;
    let mut prev = (-PROFILE_PX, lo);
    for k in 1..=steps {
        let s = -PROFILE_PX + 0.05 * f64::from(k);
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

/// The alpha error the render's half floats allow at a crossing `s` px
/// from the edge: the layer's alpha within 2^-11 (alpha <= 1), plus the
/// cover moved by the rounding of the stored edge distance (2^-11 of a
/// distance of at most `|s| + 1.5` px at the bilinear read's pixel centres)
/// through the ramp (`opacity / edge_px` per px).
fn alpha_budget(s: f64, opacity: f64, edge_px: f64) -> f64 {
    HALF_REL * (1.0 + opacity * (s.abs() + 1.5) / edge_px)
}

/// Whether the modelled profile `at` crosses at `s` steeply enough that
/// the render's precision moves the crossing by at most [`CONDITION_PX`]:
/// its slope there (central difference over 0.2 px) is at least
/// [`alpha_budget`] / [`CONDITION_PX`]. A flat crossing (near a thin
/// band's peak, say) is excluded from the geometry, before the render is
/// read: the precision, not the placement, would dominate its residual.
fn well_conditioned(at: &dyn Fn(f64) -> Option<f64>, s: f64, opacity: f64, edge_px: f64) -> bool {
    let (Some(lo), Some(hi)) = (at(s - 0.1), at(s + 0.1)) else {
        return false;
    };
    let slope = ((hi - lo) / 0.2).abs();
    slope * CONDITION_PX >= alpha_budget(s, opacity, edge_px)
}

/// One edge sample: the point in plane coordinates, the outward normal, the
/// edge's direction there, and for an arc edge its circle `(centre, radius,
/// angle of the point)`.
type EdgeSample = (
    SurfacePoint,
    (f64, f64),
    (f64, f64),
    Option<(SurfacePoint, f64, f64)>,
);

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
        let (along, normal) = ((dx / len, dy / len), (dy / len, -dx / len));
        match o.curves[i] {
            EdgeCurve::Line => {
                for t in [0.25, 0.5, 0.75] {
                    out.push((
                        SurfacePoint::new(a.x + t * dx, a.y + t * dy),
                        normal,
                        along,
                        None,
                    ));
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
                    along,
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

/// Edge samples of one graphic on one pose. Each sample is first
/// classified from the geometry alone (projectable, inside the raster with
/// the profile's margin, an image normal, the image curvature, and the
/// modelled cover's profile clean and crossing near the edge); only then is
/// the render read, and a measurable sample without a crossing there is a
/// miss. The error is the render's crossing against the modelled one (the
/// analytic edge through the same estimator), plus any injected shift.
#[allow(clippy::too_many_arguments)]
fn measure_edges(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    field: &FieldModel,
    item: &OnPlane<'_>,
    shift: f64,
    cov: &mut ItemCoverage,
    counts: &mut PlaneCounts,
) -> Result<(), String> {
    let mut g = item.graphic.clone();
    g.style.edge_px = EDGE_MEASURE_PX;
    if let Shape::Area { image, .. } = &mut g.shape {
        *image = None;
    }
    let samples = edge_samples(&g);
    let Some(model) = CoverModel::new(cam, item.plane, &g) else {
        for _ in &samples {
            cov.edges.exclude("not projectable");
        }
        return Ok(());
    };
    // Classification first, from the geometry alone.
    if model.opacity <= 0.0 {
        for _ in &samples {
            cov.edges.exclude("transparent (opacity 0)");
        }
        return Ok(());
    }
    let (w, h) = (f64::from(cam.raster.width), f64::from(cam.raster.height));
    let margin = PROFILE_PX + 3.0;
    let half = 0.5 * model.opacity;
    let mut measurable = Vec::new();
    for (p, n, along, arc) in samples {
        let Some(q) = cam.project(item.plane.point(p)) else {
            cov.edges.exclude("not projectable");
            continue;
        };
        if !(q.u > margin && q.u < w - margin && q.v > margin && q.v < h - margin) {
            cov.edges.exclude("outside the raster");
            continue;
        }
        if let Some((c, rr, m)) = arc
            && image_radius(cam, item.plane, c, rr, m).is_none_or(|x| x < MIN_EDGE_RADIUS_PX)
        {
            cov.edges.exclude("image curvature under 20 px");
            continue;
        }
        let step = |k: f64, d: (f64, f64)| {
            cam.project(
                item.plane
                    .point(SurfacePoint::new(p.x + k * d.0, p.y + k * d.1)),
            )
        };
        let (Some(t0), Some(t1), Some(out)) =
            (step(-1e-4, along), step(1e-4, along), step(1e-4, n))
        else {
            cov.edges.exclude("no image normal");
            continue;
        };
        let (tu, tv) = (t1.u - t0.u, t1.v - t0.v);
        let tl = tu.hypot(tv);
        if tl.is_nan() || tl <= 0.0 {
            cov.edges.exclude("no image normal");
            continue;
        }
        let mut d = (-tv / tl, tu / tl);
        if d.0 * (out.u - q.u) + d.1 * (out.v - q.v) < 0.0 {
            d = (-d.0, -d.1);
        }
        let segs = model.near(q, PROFILE_PX + 2.0 * model.edge_px + 4.0);
        let at = |s: f64| Some(model.alpha(ImagePoint::new(q.u + s * d.0, q.v + s * d.1), &segs));
        // Measurable when the modelled profile is clear outside this edge,
        // crosses half the opacity within 0.5 px of it (a band thinner
        // than the window is fine: its far edge is in the model too) and
        // crosses steeply enough for the render's half floats.
        if at(PROFILE_PX).is_none_or(|hi| hi > 0.002) {
            cov.edges.exclude("another edge outside the profile window");
            continue;
        }
        match crossing(&at, half) {
            Some(s_model) if s_model.abs() <= 0.5 => {
                if well_conditioned(&at, s_model, model.opacity, model.edge_px) {
                    measurable.push((q, d, s_model));
                } else {
                    cov.edges
                        .exclude("crossing too flat for the half-float render");
                }
            }
            _ => cov.edges.exclude("band too thin for the profile window"),
        }
    }
    // Then the render.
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
        counts.front_refusals += 1;
    }
    counts.chord_max_px = counts.chord_max_px.max(st.drape.chord_max_px);
    counts.depth_capped += st.drape.depth_capped;
    for (q, d, s_model) in measurable {
        let at = |s: f64| layer.bilinear_alpha(ImagePoint::new(q.u + s * d.0, q.v + s * d.1));
        match crossing(&at, half) {
            Some(s_gpu) => cov.edges.measure((s_gpu - s_model - shift).abs()),
            None => cov.edges.miss(),
        }
    }
    Ok(())
}

/// Texel placement of an image area (T-LOGO (a) on a plane): every pixel
/// the GPU filled, its texel mapped back through the plane against the
/// pixel centre; and an interior grid classified from the geometry (the
/// pixel's ray meets the face inside the area and the fill rectangle, more
/// than 2 px from the outline) that the GPU must have filled, else a miss.
#[allow(clippy::too_many_arguments)]
fn measure_texels(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    field: &FieldModel,
    item: &OnPlane<'_>,
    store: &ImageStore,
    shift: f64,
    cov: &mut ItemCoverage,
    counts: &mut PlaneCounts,
) -> Result<(), String> {
    let g = &item.graphic;
    let Some(fill) = g.shape.image() else {
        return Ok(());
    };
    let Some(tex) = store.get(fill.image) else {
        return Ok(());
    };
    let (iw, ih) = (tex.width, tex.height);
    // The interior grid, from the geometry.
    let mut grid = Vec::new();
    if let Some(model) = CoverModel::new(cam, item.plane, g) {
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        for (a, c) in &model.segs {
            for p in [a, c] {
                b = [b[0].min(p.u), b[1].min(p.v), b[2].max(p.u), b[3].max(p.v)];
            }
        }
        let (w, h) = (cam.raster.width, cam.raster.height);
        let (i0, j0) = (b[0].max(0.0) as u32, b[1].max(0.0) as u32);
        let (i1, j1) = (b[2].min(f64::from(w)) as u32, b[3].min(f64::from(h)) as u32);
        let mut j = j0 - j0 % TEXEL_GRID_PX;
        while j < j1 {
            let mut i = i0 - i0 % TEXEL_GRID_PX;
            while i < i1 {
                let px = ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
                if model.interior(px, fill, 2.0) {
                    grid.push((i, j));
                }
                i += TEXEL_GRID_PX;
            }
            j += TEXEL_GRID_PX;
        }
    }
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
        counts.front_refusals += 1;
    }
    let error_at = |i: u32, j: u32| -> Option<f64> {
        let x = map.at(i, j)?;
        if x[3] < 1.0 || x[2] < 0.5 {
            return None;
        }
        let px = ImagePoint::new(f64::from(i) + 0.5 + shift, f64::from(j) + 0.5);
        let s = f64::from(x[0]) / f64::from(iw);
        let v = f64::from(x[1]) / f64::from(ih);
        let local = SurfacePoint::new(
            fill.x_min_m + s * (fill.x_max_m - fill.x_min_m),
            fill.y_max_m - v * (fill.y_max_m - fill.y_min_m),
        );
        let p = local_to_point(field, &g.anchor, local).and_then(|f| cam.project(f))?;
        texel_under_pixel(cam, field, &g.anchor, fill, iw, ih, px)?;
        Some((p.u - px.u).hypot(p.v - px.v))
    };
    for (i, j) in grid {
        match error_at(i, j) {
            Some(e) if e.is_finite() => cov.texels.measure(e),
            _ => cov.texels.miss(),
        }
    }
    // Every other filled pixel is compared too (information count; its
    // worst error joins the judged maximum).
    let mut extra_max = 0.0f64;
    for j in 0..map.raster.height {
        for i in 0..map.raster.width {
            if let Some(e) = error_at(i, j) {
                extra_max = extra_max.max(e);
                cov.texel_pixels += 1;
            }
        }
    }
    cov.texels.max_px = cov.texels.max_px.max(extra_max);
    Ok(())
}

/// Fiducial centroids of an image area (module docs). A fiducial is
/// classified from the geometry first (it projects, a texel covers at
/// least 3 px along both texel axes, its window is inside the raster);
/// only then is the render read, and a measurable fiducial whose centroid
/// cannot be formed is a miss.
#[allow(clippy::too_many_arguments)]
fn measure_fiducials(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    field: &FieldModel,
    item: &OnPlane<'_>,
    store: &ImageStore,
    image: &TestImage,
    shift: f64,
    cov: &mut ItemCoverage,
    counts: &mut PlaneCounts,
) -> Result<(), String> {
    let g = &item.graphic;
    let Some(fill) = g.shape.image() else {
        return Ok(());
    };
    let (iw, ih) = (f64::from(image.width), f64::from(image.height));
    let to_point = |tx: f64, ty: f64| {
        let local = SurfacePoint::new(
            fill.x_min_m + tx / iw * (fill.x_max_m - fill.x_min_m),
            fill.y_max_m - ty / ih * (fill.y_max_m - fill.y_min_m),
        );
        local_to_point(field, &g.anchor, local).and_then(|f| cam.project(f))
    };
    let (w, h) = (i64::from(cam.raster.width), i64::from(cam.raster.height));
    let mut measurable = Vec::new();
    for (c, _) in &image.fiducials {
        let (Some(q), Some(qx), Some(qy)) = (
            to_point(c[0], c[1]),
            to_point(c[0] + 1.0, c[1]),
            to_point(c[0], c[1] + 1.0),
        ) else {
            cov.fiducials.exclude("not projectable");
            continue;
        };
        let (jx, jy) = ((qx.u - q.u, qx.v - q.v), (qy.u - q.u, qy.v - q.v));
        let det = jx.0 * jy.1 - jy.0 * jx.1;
        if jx.0.hypot(jx.1) < 3.0 || jy.0.hypot(jy.1) < 3.0 || det.abs() < 1e-9 {
            cov.fiducials.exclude("under 3 px per texel");
            continue;
        }
        let reach = 5.2 * jx.0.hypot(jx.1).max(jy.0.hypot(jy.1));
        let (i0, i1) = ((q.u - reach).floor() as i64, (q.u + reach).ceil() as i64);
        let (j0, j1) = ((q.v - reach).floor() as i64, (q.v + reach).ceil() as i64);
        if i0 < 0 || j0 < 0 || i1 >= w || j1 >= h {
            cov.fiducials.exclude("outside the raster");
            continue;
        }
        measurable.push((q, jx, jy, det, (i0, i1, j0, j1)));
    }
    if measurable.is_empty() {
        return Ok(());
    }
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
        counts.front_refusals += 1;
    }
    let lum = |i: i64, j: i64| {
        let p = layer.rgba[(j * w + i) as usize];
        f64::from(p[0] + p[1] + p[2]) / 3.0
    };
    for (q, jx, jy, det, (i0, i1, j0, j1)) in measurable {
        let texel = |u: f64, v: f64| {
            let (du, dv) = (u - q.u, v - q.v);
            (
                (jy.1 * du - jy.0 * dv) / det,
                (-jx.1 * du + jx.0 * dv) / det,
            )
        };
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
            cov.fiducials.miss();
            continue;
        };
        let (mut su, mut sv, mut sw) = (0.0, 0.0, 0.0);
        for (pu, pv, l) in window {
            let wgt = (l - (bg[0] + bg[1] * (pu - q.u) + bg[2] * (pv - q.v))).abs();
            su += wgt * pu;
            sv += wgt * pv;
            sw += wgt;
        }
        // A fiducial with no contrast against its background was not drawn.
        if sw.is_nan() || sw <= 1e-3 {
            cov.fiducials.miss();
            continue;
        }
        cov.fiducials
            .measure((su / sw - q.u - shift).hypot(sv / sw - q.v));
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
        "format = \"notele-graphics\"\nschema_version = 2\nsport = \"{}\"\n\n[[graphic]]\nid = 4000000000\nname = \"off_plane_fixture\"\nplane = \"over_all\"\nvisible = true\ntake_fade_frames = 1\nsurface = \"{}\"\nshape = \"area\"\nvertices = [{{ x = \"{:?} m\", y = \"{:?} m\" }}, {{ x = \"{:?} m\", y = \"{:?} m\" }}, {{ x = \"{:?} m\", y = \"{:?} m\" }}]\ncolour = [1, 1, 1]\nopacity = 1\ntexture_through = 0\nedge_px = 1\n",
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
    run(args, &Injection::default())
}

/// [`eval_main`] with a deliberate reference error (the negative controls).
pub(crate) fn run(args: &[String], injection: &Injection) -> Result<bool, String> {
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
    let planes: Vec<&SurfacePlane> = {
        let mut seen = BTreeSet::new();
        items
            .iter()
            .filter(|i| seen.insert(i.plane.id))
            .map(|i| i.plane)
            .collect()
    };
    let mut counts = PlaneCounts {
        promised: items.iter().map(|i| i.name.clone()).collect(),
        image_items: items
            .iter()
            .filter(|i| i.graphic.shape.image().is_some())
            .map(|i| i.name.clone())
            .collect(),
        poses_wanted: a.poses,
        poses_fewest: usize::MAX,
        planes_measured: planes.len(),
        images_named: file.as_ref().map_or(0, |f| f.images().len()),
        images_loaded: loaded,
        ..Default::default()
    };
    // Measures every graphic on the plane on one pose into `counts`.
    let measure_all = |cam: &CameraModel,
                       family: &'static str,
                       on: &[&OnPlane<'_>],
                       counts: &mut PlaneCounts|
     -> Result<Vec<(String, ItemCoverage)>, String> {
        let mut out = Vec::new();
        for item in on {
            let shift = injection.shift(&item.name);
            let mut cov = ItemCoverage::default();
            measure_edges(&gpu, &r, cam, &field, item, shift, &mut cov, counts)?;
            measure_texels(&gpu, &r, cam, &field, item, &store, shift, &mut cov, counts)?;
            if let Some(img) = image_of(&item.graphic) {
                measure_fiducials(
                    &gpu, &r, cam, &field, item, &store, img, shift, &mut cov, counts,
                )?;
            }
            counts
                .items
                .entry((item.name.clone(), family))
                .or_default()
                .add(&cov);
            out.push((item.name.clone(), cov));
        }
        Ok(out)
    };
    for pl in &planes {
        let on: Vec<&OnPlane<'_>> = items.iter().filter(|i| i.plane.id == pl.id).collect();
        // Every graphic is aimed at in every family at least once.
        let wanted = a.poses.max(on.len());
        for family in [Family::Far, Family::Near] {
            let (mut poses, mut tries) = (0usize, 0usize);
            while poses < wanted && tries < wanted * 40 {
                let aim = on[poses % on.len()];
                tries += 1;
                let Some(c) = centre(&aim.graphic) else { break };
                let Some(cam) = pose(&mut rng, family, pl, pl.point(c)) else {
                    continue;
                };
                // Accepted from the geometry, not from the render.
                if !in_view(&cam, pl, &aim.graphic) {
                    continue;
                }
                poses += 1;
                counts
                    .items
                    .entry((aim.name.clone(), family.name()))
                    .or_default()
                    .poses += 1;
                let got = measure_all(&cam, family.name(), &on, &mut counts)?;
                println!(
                    "eval plane: {} {} pose {poses} (aimed at '{}'): focal {:.0} px, centre ({:.1}, {:.1}, {:.1})",
                    pl.id,
                    family.name(),
                    aim.name,
                    cam.pose.ptz.focal_px,
                    cam.centre().x,
                    cam.centre().y,
                    cam.centre().z
                );
                for (name, cov) in got {
                    println!("  '{name}': edges {}", cov.edges.line());
                    if counts.image_items.contains(&name) {
                        println!("  '{name}': texels {}", cov.texels.line());
                        println!("  '{name}': fiducials {}", cov.fiducials.line());
                    }
                }
            }
            counts.poses_fewest = counts.poses_fewest.min(poses);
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
            let got = measure_all(&cam, "head_on", &[*item], &mut counts)?;
            for (name, cov) in got {
                println!(
                    "eval plane: {} head-on '{name}': fiducials {}; texels {}",
                    pl.id,
                    cov.fiducials.line(),
                    cov.texels.line()
                );
            }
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
    for ((name, family), cov) in &counts.items {
        println!(
            "eval plane: coverage '{name}' {family}: {} poses aimed; edges {}",
            cov.poses,
            cov.edges.line()
        );
        if counts.image_items.contains(name) {
            println!(
                "eval plane: coverage '{name}' {family}: texels {} ({} pixels compared); fiducials {}",
                cov.texels.line(),
                cov.texel_pixels,
                cov.fiducials.line()
            );
        }
    }
    let (mut metrics, judged_violations) = judge(&counts);
    violations.extend(judged_violations);
    // Per graphic and family, the worst values (information beside the
    // judged totals and floors above).
    for ((name, family), cov) in &counts.items {
        let key = format!("{}_{family}", slug(name));
        for (what, v, unit) in [
            ("edge_max", cov.edges.max_px, "px"),
            ("texel_max", cov.texels.max_px, "px"),
            ("fiducial_max", cov.fiducials.max_px, "px"),
            ("poses", cov.poses as f64, "count"),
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
    if let Some(g) = &injection.graphic {
        notes.push(format!(
            "NEGATIVE CONTROL: the reference of '{g}' moved by {} px",
            injection.shift_px
        ));
    }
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

    /// Review R2-N1 (MB-01 round 3): a crossing near a thin band's flat
    /// peak is excluded before the render is read; an ordinary 3 px ramp
    /// is measured. The review's diagnostic sample: alpha slope 0.003165
    /// per px at a crossing 0.479 px inside the edge (its 0.0472 px
    /// residual came from an alpha difference of 0.000205), here as a band
    /// whose peak is just above half the opacity.
    #[test]
    fn a_flat_crossing_near_a_thin_band_peak_is_excluded() {
        let edge = f64::from(EDGE_MEASURE_PX);
        let ramp = |s: f64| Some((0.5 - s / edge).clamp(0.0, 1.0));
        let s = crossing(&ramp, 0.5).unwrap();
        assert!(s.abs() < 1e-9);
        assert!(well_conditioned(&ramp, s, 1.0, edge));
        // The ramp at 20 % opacity is still well conditioned.
        let faint = |s: f64| ramp(s).map(|a| 0.2 * a);
        assert!(well_conditioned(
            &faint,
            crossing(&faint, 0.1).unwrap(),
            0.2,
            edge
        ));
        // Peak 0.000475 above half at -0.779 px, so the crossing nearest
        // the edge is at -0.479 px with slope 2 sqrt(0.000475 x 0.005275).
        let band = |s: f64| Some(0.5 + 0.000475 - 0.005275 * (s + 0.779).powi(2));
        let s = crossing(&band, 0.5).unwrap();
        assert!((s + 0.479).abs() < 0.01, "crossing {s}");
        let slope = (band(s + 0.1).unwrap() - band(s - 0.1).unwrap()) / 0.2;
        assert!((slope.abs() - 0.003165).abs() < 0.0005, "slope {slope}");
        assert!(!well_conditioned(&band, s, 1.0, edge));
        // The budget: an alpha error of 2^-11 (1 + (|s| + 1.5) / 3) moves a
        // crossing with that slope by about 0.2 px, not under 0.01.
        assert!(alpha_budget(s, 1.0, edge) / slope.abs() > 0.1);
    }

    fn cov(measured: usize, max_px: f64) -> Coverage {
        let mut c = Coverage::default();
        for _ in 0..measured {
            c.measure(max_px);
        }
        c.exclude("band too thin for the profile window");
        c
    }

    fn good() -> PlaneCounts {
        let mut items = BTreeMap::new();
        for name in ["outline", "logo"] {
            for family in ["far", "near", "head_on"] {
                items.insert(
                    (name.to_owned(), family),
                    ItemCoverage {
                        poses: 1,
                        edges: cov(10, 0.03),
                        texels: if name == "logo" {
                            cov(500, 0.002)
                        } else {
                            Coverage::default()
                        },
                        fiducials: if name == "logo" {
                            cov(4, 0.02)
                        } else {
                            Coverage::default()
                        },
                        texel_pixels: 1000,
                    },
                );
            }
        }
        PlaneCounts {
            promised: ["outline".to_owned(), "logo".to_owned()].into(),
            image_items: ["logo".to_owned()].into(),
            items,
            poses_wanted: 2,
            poses_fewest: 2,
            planes_measured: 1,
            chord_max_px: 0.009,
            depth_capped: 0,
            front_refusals: 0,
            backface_items: 2,
            backface_refused: 2,
            backface_pixels: 0,
            extent_refused_located: true,
            images_named: 1,
            images_loaded: 1,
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
            "edges_missing",
            "texels_missing",
            "fiducials_missing",
            "chord_max",
            "backface_pixels_drawn",
            "backface_refusals",
            "extent_refused_at_load",
            "poses_per_plane_and_family",
            "edges_measured_outline_far",
            "edges_measured_logo_near",
            "texels_measured_logo_far",
            "fiducials_measured_logo",
        ] {
            assert!(
                m.iter().any(|x| x.name == name && x.threshold.is_some()),
                "{name} is judged"
            );
        }
        // Exclusions are reported with their reason, not judged.
        assert!(m.iter().any(
            |x| x.name == "edges_excluded_band_too_thin_for_the_profile_window"
                && x.threshold.is_none()
        ));
    }

    type Mutate = Box<dyn Fn(&mut PlaneCounts)>;

    fn item<'a>(c: &'a mut PlaneCounts, name: &str, family: &'static str) -> &'a mut ItemCoverage {
        c.items.get_mut(&(name.to_owned(), family)).unwrap()
    }

    #[test]
    fn each_failure_is_a_violation() {
        let cases: Vec<(&str, Mutate)> = vec![
            (
                "texel_placement_max",
                Box::new(|c| item(c, "logo", "far").texels.max_px = 0.051),
            ),
            (
                "fiducial_centroid_max",
                Box::new(|c| item(c, "logo", "head_on").fiducials.max_px = 0.11),
            ),
            (
                "edge_placement_max",
                Box::new(|c| item(c, "outline", "near").edges.max_px = 0.2),
            ),
            (
                "edges_missing",
                Box::new(|c| item(c, "outline", "far").edges.miss()),
            ),
            (
                "texels_missing",
                Box::new(|c| item(c, "logo", "near").texels.miss()),
            ),
            (
                "fiducials_missing",
                Box::new(|c| item(c, "logo", "far").fiducials.miss()),
            ),
            ("chord_max", Box::new(|c| c.chord_max_px = 0.03)),
            ("depth_capped", Box::new(|c| c.depth_capped = 1)),
            ("front_refusals", Box::new(|c| c.front_refusals = 1)),
            ("backface_pixels_drawn", Box::new(|c| c.backface_pixels = 1)),
            ("backface_refusals", Box::new(|c| c.backface_refused = 1)),
            (
                "extent_refused_at_load",
                Box::new(|c| c.extent_refused_located = false),
            ),
            (
                "poses_per_plane_and_family",
                Box::new(|c| c.poses_fewest = 1),
            ),
            ("images_loaded", Box::new(|c| c.images_loaded = 0)),
            // A promised graphic with nothing measured in one family fails
            // its own floor, whatever the others measured.
            (
                "edges_measured_outline_far",
                Box::new(|c| item(c, "outline", "far").edges = Coverage::default()),
            ),
            (
                "texels_measured_logo_near",
                Box::new(|c| item(c, "logo", "near").texels = cov(99, 0.0)),
            ),
            (
                "fiducials_measured_logo",
                Box::new(|c| {
                    for f in ["far", "near", "head_on"] {
                        item(c, "logo", f).fiducials = cov(2, 0.0);
                    }
                }),
            ),
            (
                "edges_measured_logo_far",
                Box::new(|c| {
                    c.items.remove(&("logo".to_owned(), "far"));
                }),
            ),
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
        c.promised.remove("logo");
        c.image_items.clear();
        c.items.retain(|(n, _), _| n != "logo");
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

    /// The review's zero-opacity wall outline (S1): the outline is promised
    /// by the sport file but nothing of it can be measured, so the reduced
    /// set must FAIL. A committed negative control (GPU; scripts/ci-local.sh
    /// part unit runs `--ignored plane::`).
    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn negative_control_an_unmeasurable_promised_graphic_fails() {
        let root = crate::workspace::root().unwrap();
        let toy = std::fs::read_to_string(root.join("data/sports/toy.toml")).unwrap();
        let needle = "wrong_limit = \"7.62 cm\"\ncolour = [1.0, 1.0, 1.0]\nopacity = 1\n";
        assert_eq!(toy.matches(needle).count(), 1);
        let fixture = toy.replace(needle, &needle.replace("opacity = 1\n", "opacity = 0\n"));
        let dir = std::env::temp_dir().join(format!("notele-plane-neg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("zero-outline.toml");
        std::fs::write(&path, fixture).unwrap();
        let graphics = root.join("data/graphics/toy-planes.toml");
        let args: Vec<String> = [
            "--sport",
            path.to_str().unwrap(),
            "--graphics",
            graphics.to_str().unwrap(),
            "--reduced",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let ok = eval_main(&args).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            !ok,
            "a promised graphic with nothing measured passed T-PLANE"
        );
    }

    /// A whole graphic displaced by 0.2 px (its reference moved, the render
    /// unchanged) must FAIL, for an outline and for an image area; the same
    /// run without the shift passes. A committed negative control (GPU; run
    /// by ci-local's part unit).
    #[test]
    #[ignore = "needs a GPU adapter (lavapipe in CI)"]
    fn negative_control_a_displaced_graphic_fails() {
        let root = crate::workspace::root().unwrap();
        let args: Vec<String> = [
            "--sport",
            root.join("data/sports/toy.toml").to_str().unwrap(),
            "--reduced",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        for name in ["wall_frame", "bank_logo"] {
            let shifted = Injection {
                graphic: Some(name.to_owned()),
                shift_px: 0.2,
            };
            assert!(
                !run(&args, &shifted).unwrap(),
                "{name} moved by 0.2 px passed T-PLANE"
            );
        }
        assert!(
            run(&args, &Injection::default()).unwrap(),
            "the unshifted control"
        );
    }
}
