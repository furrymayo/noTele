//! Checks of an annotation file: against the clip and the sport's marking
//! ids ([`validate`]), and, for a synthetic clip, against its ground truth
//! ([`SynthTruth`], docs/PLAN.md M2-02: "annotation of a synthetic frame
//! reproduces ground truth within 0.5 px").

use super::format::{Annotations, Feature, Placed};
use crate::synth::truth;
use notele_core::camera::{CameraModel, CameraPose, Projection};
use notele_core::field::{
    CrownProfile, FieldModel, MarkingClass, MarkingGeometry, Surface, SurfaceModel,
};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// The ground-truth limit of docs/PLAN.md M2-02, pixels.
pub const TRUTH_LIMIT_PX: f64 = 0.5;
/// Two stripes closer to parallel than this (sine of the angle) have no
/// usable crossing.
const MIN_CROSSING_SIN: f64 = 0.05;

/// A stripe marking's centre line on the surface, metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stripe {
    pub a: (f64, f64),
    pub b: (f64, f64),
    pub width_m: f64,
}

/// What the annotator needs to know about one marking.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkingInfo {
    pub id: String,
    pub label: String,
    pub class: MarkingClass,
    pub ordinal: Option<i32>,
    pub stripe: Option<Stripe>,
    /// Polygon outline (glyphs, regions), for the field map only.
    pub outline: Vec<(f64, f64)>,
}

/// The markings of a sport's nominal layout by id.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldIndex {
    pub sport_id: String,
    pub markings: Vec<MarkingInfo>,
    pub extent: (f64, f64, f64, f64),
    by_id: BTreeMap<String, usize>,
}

pub fn class_name(c: MarkingClass) -> &'static str {
    match c {
        MarkingClass::Line => "line",
        MarkingClass::ShortMark => "short_mark",
        MarkingClass::Glyph => "glyph",
        MarkingClass::Region => "region",
    }
}

impl FieldIndex {
    pub fn new(model: &FieldModel) -> FieldIndex {
        let mut markings = Vec::new();
        let mut by_id = BTreeMap::new();
        for m in &model.markings {
            let (stripe, outline) = match &m.geometry {
                MarkingGeometry::Stripe { a, b, width_m } => (
                    Some(Stripe {
                        a: (a.x, a.y),
                        b: (b.x, b.y),
                        width_m: *width_m,
                    }),
                    Vec::new(),
                ),
                MarkingGeometry::Polygon { vertices } => {
                    (None, vertices.iter().map(|p| (p.x, p.y)).collect())
                }
                // arcs are not intersection points
                MarkingGeometry::Arc { .. } => (None, Vec::new()),
            };
            by_id.insert(m.id.clone(), markings.len());
            markings.push(MarkingInfo {
                id: m.id.clone(),
                label: m.label.clone(),
                class: m.class,
                ordinal: m.ordinal,
                stripe,
                outline,
            });
        }
        let e = &model.extent;
        FieldIndex {
            sport_id: model.sport.clone(),
            markings,
            extent: (e.x_min_m, e.x_max_m, e.y_min_m, e.y_max_m),
            by_id,
        }
    }

    pub fn get(&self, id: &str) -> Option<&MarkingInfo> {
        self.by_id.get(id).map(|&i| &self.markings[i])
    }

    /// The stripe of marking `id`, or why there is none.
    pub fn stripe(&self, id: &str) -> Result<Stripe, String> {
        let m = self
            .get(id)
            .ok_or_else(|| format!("unknown marking id `{id}`"))?;
        m.stripe.ok_or_else(|| {
            format!(
                "marking `{id}` is not a stripe (it is a {})",
                class_name(m.class)
            )
        })
    }

    /// The nominal surface position `(x, y)` of a feature, metres.
    pub fn feature_xy(&self, f: &Feature) -> Result<(f64, f64), String> {
        match f {
            Feature::Centre { marking } => {
                let s = self.stripe(marking)?;
                Ok((0.5 * (s.a.0 + s.b.0), 0.5 * (s.a.1 + s.b.1)))
            }
            Feature::Crossing { a, b } => {
                if a == b {
                    return Err(format!(
                        "a crossing needs two different markings, got `{a}` twice"
                    ));
                }
                let (s, t) = (self.stripe(a)?, self.stripe(b)?);
                crossing_xy(&s, &t)
                    .ok_or_else(|| format!("`{a}` and `{b}` are parallel: they have no crossing"))
            }
        }
    }
}

/// Where the centre lines of two stripes (extended) cross.
pub fn crossing_xy(s: &Stripe, t: &Stripe) -> Option<(f64, f64)> {
    let d1 = (s.b.0 - s.a.0, s.b.1 - s.a.1);
    let d2 = (t.b.0 - t.a.0, t.b.1 - t.a.1);
    let den = d1.0 * d2.1 - d1.1 * d2.0;
    let l1 = d1.0.hypot(d1.1);
    let l2 = d2.0.hypot(d2.1);
    if !(l1 > 0.0 && l2 > 0.0) || (den / (l1 * l2)).abs() < MIN_CROSSING_SIN {
        return None;
    }
    let w = (t.a.0 - s.a.0, t.a.1 - s.a.1);
    let k = (w.0 * d2.1 - w.1 * d2.0) / den;
    Some((s.a.0 + k * d1.0, s.a.1 + k * d1.1))
}

fn placed_problems(p: &Placed, w: f64, h: f64, at: &str, out: &mut Vec<String>) {
    let inside = |u: f64, v: f64| (0.0..=w).contains(&u) && (0.0..=h).contains(&v);
    if !inside(p.u, p.v) {
        out.push(format!(
            "{at}: ({}, {}) is outside the {w} x {h} raster",
            p.u, p.v
        ));
    }
    if !inside(p.click_u, p.click_v) {
        out.push(format!(
            "{at}: click ({}, {}) is outside the {w} x {h} raster",
            p.click_u, p.click_v
        ));
    }
}

/// Every problem of a parsed annotation file against the sport's markings
/// (marking ids, kinds, crossings) and its own clip description (frame
/// numbers, raster bounds). Empty = valid.
pub fn validate(a: &Annotations, idx: &FieldIndex) -> Vec<String> {
    let mut out = Vec::new();
    if a.sport.id != idx.sport_id {
        out.push(format!(
            "sport.id `{}` is not the loaded sport `{}`",
            a.sport.id, idx.sport_id
        ));
    }
    let c = &a.clip;
    if c.width == 0 || c.height == 0 || c.frames == 0 || c.rate_num == 0 || c.rate_den == 0 {
        out.push("clip: frames, width, height and frame rate must be non-zero".into());
    }
    let (w, h) = (f64::from(c.width), f64::from(c.height));
    for (&n, f) in &a.frames {
        let at = format!("frame {n}");
        if n >= c.frames {
            out.push(format!(
                "{at}: the clip has {} frames (0 to {})",
                c.frames,
                c.frames.saturating_sub(1)
            ));
        }
        let mut seen = BTreeSet::new();
        for (i, s) in f.spots.iter().enumerate() {
            let at = format!("{at} point {i} ({})", s.feature.describe());
            if let Err(e) = idx.feature_xy(&s.feature) {
                out.push(format!("{at}: {e}"));
            }
            if !seen.insert(s.feature.canonical()) {
                out.push(format!("{at}: annotated more than once on this frame"));
            }
            placed_problems(&s.at, w, h, &at, &mut out);
        }
        let mut traced = BTreeSet::new();
        for (i, t) in f.traces.iter().enumerate() {
            let at = format!("{at} line {i} ({})", t.marking);
            if let Err(e) = idx.stripe(&t.marking) {
                out.push(format!("{at}: {e}"));
            }
            if !traced.insert(t.marking.clone()) {
                out.push(format!("{at}: traced more than once on this frame"));
            }
            if t.samples.len() < 2 {
                out.push(format!(
                    "{at}: {} sample(s); {}",
                    t.samples.len(),
                    super::LONE_SAMPLE
                ));
            }
            for (k, p) in t.samples.iter().enumerate() {
                placed_problems(p, w, h, &format!("{at} sample {k}"), &mut out);
            }
        }
        for (i, o) in f.occluders.iter().enumerate() {
            if o.vertices.len() < 3 {
                out.push(format!(
                    "{at} occluder {i}: a polygon needs at least 3 vertices, has {}",
                    o.vertices.len()
                ));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Ground truth of a synthetic clip
// ---------------------------------------------------------------------------

fn surface_from_json(v: &Value) -> Option<SurfaceModel> {
    match v["model"].as_str()? {
        "flat" => Some(SurfaceModel::Flat),
        "crown" => Some(SurfaceModel::Crown(CrownProfile {
            crown_height_m: v["crown_height_m"].as_f64()?,
            half_width_m: v["half_width_m"].as_f64()?,
        })),
        _ => None,
    }
}

/// The ground truth of a synthetic clip directory (`notele-tools synth`):
/// the surface and every frame's true camera.
pub struct SynthTruth {
    pub preset: String,
    pub surface: SurfaceModel,
    cameras: Vec<Option<CameraModel>>,
    /// Per frame: marking id -> visible fraction (from `truth.jsonl`).
    visible: Vec<BTreeMap<String, f64>>,
}

/// One feature's distance from the truth.
#[derive(Clone, Debug, PartialEq)]
pub struct Miss {
    pub frame: u32,
    pub what: String,
    pub error_px: f64,
    pub snapped: bool,
}

impl SynthTruth {
    /// A truth from its parts (tests that render in-process).
    #[cfg(test)]
    pub fn from_parts(
        preset: &str,
        surface: SurfaceModel,
        cameras: Vec<Option<CameraModel>>,
        visible: Vec<BTreeMap<String, f64>>,
    ) -> SynthTruth {
        SynthTruth {
            preset: preset.to_owned(),
            surface,
            cameras,
            visible,
        }
    }

    /// `None` when `dir` is not a synthetic clip directory.
    pub fn open(dir: &Path) -> Result<Option<SynthTruth>, String> {
        let clip_json = dir.join("clip.json");
        let truth_path = dir.join("truth.jsonl");
        if !clip_json.is_file() || !truth_path.is_file() {
            return Ok(None);
        }
        let text = std::fs::read_to_string(&clip_json)
            .map_err(|e| format!("{}: {e}", clip_json.display()))?;
        let clip: Value =
            serde_json::from_str(&text).map_err(|e| format!("{}: {e}", clip_json.display()))?;
        if clip["format"].as_str() != Some("notele-synth") {
            return Ok(None);
        }
        let bad = |what: &str| format!("{}: unreadable {what}", clip_json.display());
        let optics = truth::optics_from_json(&clip["optics"]).ok_or_else(|| bad("optics"))?;
        let surface = surface_from_json(&clip["surface"]).ok_or_else(|| bad("surface"))?;
        let preset = clip["preset"]["name"]
            .as_str()
            .ok_or_else(|| bad("preset"))?
            .to_owned();
        let lines = std::fs::read_to_string(&truth_path)
            .map_err(|e| format!("{}: {e}", truth_path.display()))?;
        let mut cameras = Vec::new();
        let mut visible = Vec::new();
        for (n, line) in lines.lines().enumerate() {
            let v: Value = serde_json::from_str(line)
                .map_err(|e| format!("{} line {}: {e}", truth_path.display(), n + 1))?;
            let cam = (|| {
                Some(CameraModel {
                    mount: truth::mount_from_json(&v["mount"])?,
                    raster: optics.raster,
                    principal_point: optics.principal_point,
                    max_valid_radius: optics.max_valid_radius,
                    pose: CameraPose {
                        ptz: truth::ptz_from_json(&v["ptz"])?,
                        distortion: truth::distortion_from_json(&v["distortion"])?,
                    },
                })
            })();
            cameras.push(cam);
            let mut vis = BTreeMap::new();
            for m in v["markings"].as_array().into_iter().flatten() {
                if let (Some(id), Some(f)) = (m["id"].as_str(), m["visible_fraction"].as_f64()) {
                    vis.insert(id.to_owned(), f);
                }
            }
            visible.push(vis);
        }
        Ok(Some(SynthTruth {
            preset,
            surface,
            cameras,
            visible,
        }))
    }

    pub fn frames(&self) -> usize {
        self.cameras.len()
    }

    pub fn camera(&self, n: u32) -> Option<&CameraModel> {
        self.cameras.get(n as usize).and_then(Option::as_ref)
    }

    /// Visible fraction of a marking on frame `n` (0 when not listed).
    pub fn visible_fraction(&self, n: u32, id: &str) -> f64 {
        self.visible
            .get(n as usize)
            .and_then(|m| m.get(id))
            .copied()
            .unwrap_or(0.0)
    }

    /// The true image position of a surface point on frame `n`.
    pub fn project_xy(&self, n: u32, xy: (f64, f64)) -> Option<ImagePoint> {
        let p = self.surface.point(SurfacePoint::new(xy.0, xy.1));
        self.camera(n)?.project(p)
    }

    /// Distance from `q` to the projected centre line of a stripe.
    pub fn distance_to_stripe(&self, n: u32, s: &Stripe, q: (f64, f64)) -> Option<f64> {
        let at = |t: f64| {
            self.project_xy(
                n,
                (s.a.0 + t * (s.b.0 - s.a.0), s.a.1 + t * (s.b.1 - s.a.1)),
            )
            .map(|p| (p.u - q.0).hypot(p.v - q.1))
        };
        const N: usize = 2000;
        let mut best: Option<(usize, f64)> = None;
        for i in 0..=N {
            if let Some(d) = at(i as f64 / N as f64)
                && best.is_none_or(|(_, b)| d < b)
            {
                best = Some((i, d));
            }
        }
        let (i, _) = best?;
        // Refine the closest parameter by ternary search around the best
        // sample (the projected line is smooth there).
        let mut lo = (i.saturating_sub(1)) as f64 / N as f64;
        let mut hi = ((i + 1).min(N)) as f64 / N as f64;
        for _ in 0..80 {
            let m1 = lo + (hi - lo) / 3.0;
            let m2 = hi - (hi - lo) / 3.0;
            match (at(m1), at(m2)) {
                (Some(a), Some(b)) if a <= b => hi = m2,
                (Some(_), Some(_)) => lo = m1,
                _ => break,
            }
        }
        at(0.5 * (lo + hi))
    }

    /// Every annotated position's distance from the truth: points against
    /// the projected feature, line samples against the projected centre
    /// line. Errors list features that cannot be checked.
    pub fn compare(&self, a: &Annotations, idx: &FieldIndex) -> (Vec<Miss>, Vec<String>) {
        let mut misses = Vec::new();
        let mut errors = Vec::new();
        for (&n, f) in &a.frames {
            if self.camera(n).is_none() {
                errors.push(format!("frame {n}: no ground-truth camera"));
                continue;
            }
            for s in &f.spots {
                let what = s.feature.describe();
                match idx
                    .feature_xy(&s.feature)
                    .ok()
                    .and_then(|xy| self.project_xy(n, xy))
                {
                    Some(t) => misses.push(Miss {
                        frame: n,
                        what,
                        error_px: (s.at.u - t.u).hypot(s.at.v - t.v),
                        snapped: s.at.snapped,
                    }),
                    None => errors.push(format!(
                        "frame {n}: {what}: not projectable with the true camera"
                    )),
                }
            }
            for t in &f.traces {
                let Ok(stripe) = idx.stripe(&t.marking) else {
                    errors.push(format!("frame {n}: line {}: not a stripe", t.marking));
                    continue;
                };
                for (k, p) in t.samples.iter().enumerate() {
                    match self.distance_to_stripe(n, &stripe, (p.u, p.v)) {
                        Some(d) => misses.push(Miss {
                            frame: n,
                            what: format!("line {} sample {k}", t.marking),
                            error_px: d,
                            snapped: p.snapped,
                        }),
                        None => errors.push(format!(
                            "frame {n}: line {} sample {k}: not projectable",
                            t.marking
                        )),
                    }
                }
            }
        }
        (misses, errors)
    }
}

/// Summary statistics of a set of errors.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct MissStats {
    pub count: usize,
    pub max: f64,
    pub rms: f64,
    pub p95: f64,
}

pub fn stats(errors: &[f64]) -> MissStats {
    if errors.is_empty() {
        return MissStats::default();
    }
    let mut v = errors.to_vec();
    v.sort_by(f64::total_cmp);
    let n = v.len();
    let p95 = v[((n as f64 * 0.95).ceil() as usize).clamp(1, n) - 1];
    MissStats {
        count: n,
        max: v[n - 1],
        rms: (v.iter().map(|e| e * e).sum::<f64>() / n as f64).sqrt(),
        p95,
    }
}

/// `true` when the image point is inside the raster with `margin` pixels
/// to spare.
pub fn inside(p: ImagePoint, w: f64, h: f64, margin: f64) -> bool {
    p.u >= margin && p.v >= margin && p.u <= w - margin && p.v <= h - margin
}
