//! Checks of an annotation file: against the clip and the sport's marking
//! ids ([`validate`]), and, for a synthetic clip, against its ground truth
//! ([`SynthTruth`], docs/PLAN.md M2-02: "annotation of a synthetic frame
//! reproduces ground truth within 0.5 px").
//!
//! Markings with a centre line are straight stripes and arcs
//! ([`CentreLine`], card M2-13a). A crossing names two of them; where an
//! arc is involved the two centre lines can meet twice, and the crossing's
//! `which` picks one (see [`FieldIndex::crossing_candidates`]).

use super::format::{Annotations, Feature, OccluderMask, Placed};
use crate::synth::truth;
use notele_core::camera::{CameraModel, CameraPose, Projection};
use notele_core::field::{
    ArcBand, CrownProfile, FieldModel, MarkingClass, MarkingGeometry, Surface, SurfaceModel,
};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use std::f64::consts::TAU;
use std::path::Path;

/// The ground-truth limit of docs/PLAN.md M2-02, pixels.
pub const TRUTH_LIMIT_PX: f64 = 0.5;
/// Two stripes closer to parallel than this (sine of the angle) have no
/// usable crossing.
const MIN_CROSSING_SIN: f64 = 0.05;
/// A crossing that involves an arc is a feature only where the two centre
/// lines meet at this angle or more, degrees: a tangent junction (the
/// three-point arc into its straight, the free-throw circle touching a
/// lane line) has no sharp point to click. Card M2-13a starts this at 30.
pub const MIN_ARC_CROSSING_DEG: f64 = 30.0;
/// A crossing with an arc counts as painted (the two paints meet) when it
/// lies within the other marking's half width plus this of each marking's
/// painted extent, metres (the same slack `simulate` uses for stripes).
pub const CROSSING_SEGMENT_SLACK_M: f64 = 0.05;
/// Two annotated points whose field positions are closer than this are
/// one feature annotated twice, metres.
const SAME_FEATURE_M: f64 = 1e-6;

/// A stripe marking's centre line on the surface, metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stripe {
    pub a: (f64, f64),
    pub b: (f64, f64),
    pub width_m: f64,
}

/// A marking's painted centre line: a straight stripe or an arc.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CentreLine {
    Stripe(Stripe),
    Arc(ArcBand),
}

impl CentreLine {
    pub fn width_m(&self) -> f64 {
        match self {
            CentreLine::Stripe(s) => s.width_m,
            CentreLine::Arc(a) => a.width_m,
        }
    }

    pub fn is_curved(&self) -> bool {
        matches!(self, CentreLine::Arc(_))
    }

    /// The point at parameter `t` in `[0, 1]` along the painted extent.
    pub fn point(&self, t: f64) -> (f64, f64) {
        match self {
            CentreLine::Stripe(s) => (s.a.0 + t * (s.b.0 - s.a.0), s.a.1 + t * (s.b.1 - s.a.1)),
            CentreLine::Arc(a) => {
                let p = a.centre_point(a.start_rad + t * a.sweep_rad);
                (p.x, p.y)
            }
        }
    }

    /// The unit tangent at `xy` (which should lie on the centre line's
    /// supporting line or circle).
    fn tangent_at(&self, xy: (f64, f64)) -> (f64, f64) {
        match self {
            CentreLine::Stripe(s) => {
                let d = (s.b.0 - s.a.0, s.b.1 - s.a.1);
                let l = d.0.hypot(d.1);
                (d.0 / l, d.1 / l)
            }
            CentreLine::Arc(a) => {
                let t = (xy.1 - a.centre.y).atan2(xy.0 - a.centre.x);
                (-t.sin(), t.cos())
            }
        }
    }

    /// Whether `xy` (on the supporting line or circle) is within the
    /// painted extent, extended by `slack_m` at each end.
    fn covers(&self, xy: (f64, f64), slack_m: f64) -> bool {
        match self {
            CentreLine::Stripe(s) => segment_distance(xy, s.a, s.b) <= slack_m,
            CentreLine::Arc(a) => {
                if a.is_full() {
                    return true;
                }
                let t = (xy.1 - a.centre.y).atan2(xy.0 - a.centre.x);
                let u = (t - a.start_rad).rem_euclid(TAU);
                let slack = slack_m / a.radius_m;
                u <= a.sweep_rad + slack || u >= TAU - slack
            }
        }
    }
}

/// Distance from `p` to the segment `a`-`b`.
pub fn segment_distance(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let d = (b.0 - a.0, b.1 - a.1);
    let l2 = d.0 * d.0 + d.1 * d.1;
    let t = if l2 > 0.0 {
        (((p.0 - a.0) * d.0 + (p.1 - a.1) * d.1) / l2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (p.0 - a.0 - t * d.0).hypot(p.1 - a.1 - t * d.1)
}

/// What the annotator needs to know about one marking.
#[derive(Clone, Debug, PartialEq)]
pub struct MarkingInfo {
    pub id: String,
    pub label: String,
    pub class: MarkingClass,
    pub ordinal: Option<i32>,
    pub stripe: Option<Stripe>,
    /// The arc band of an arc marking (card M2-13a).
    pub arc: Option<ArcBand>,
    /// Polygon outline (glyphs, regions), for the field map only.
    pub outline: Vec<(f64, f64)>,
}

impl MarkingInfo {
    pub fn centre_line(&self) -> Option<CentreLine> {
        self.stripe
            .map(CentreLine::Stripe)
            .or(self.arc.map(CentreLine::Arc))
    }
}

/// The markings of a sport's nominal layout by id.
#[derive(Clone, Debug, PartialEq)]
pub struct FieldIndex {
    pub sport_id: String,
    pub markings: Vec<MarkingInfo>,
    pub extent: (f64, f64, f64, f64),
    by_id: BTreeMap<String, usize>,
    /// Polygon markings by id, on the ground (`None`) or on a plane (in its
    /// `(u, v)`), for the feature curves `vertex:` and `edge:` (card MB-04).
    /// Snapping and the ground index above never see plane markings.
    pub polygons: BTreeMap<String, Polygon>,
}

pub use notele_core::field::digest::class_name;

/// A polygon marking: its plane (`None` on the ground) and its vertices.
pub type Polygon = (Option<notele_core::field::PlaneId>, Vec<(f64, f64)>);

/// One place where the supporting curves of two centre lines meet.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Meeting {
    pub xy: (f64, f64),
    /// Angle between the two centre lines there, degrees (0 to 90).
    pub angle_deg: f64,
    /// Within both markings' painted extents (with the slack).
    pub painted: bool,
    /// Ordering key: the angle along the first arc's sweep from its start
    /// (radians, slightly negative just before the start); 0 for two
    /// stripes.
    pub key: f64,
}

/// Every meeting of two centre lines' supporting curves (the extended
/// line, the whole circle), in the order of `key`. Two stripes meet at
/// most once (none when nearly parallel, `MIN_CROSSING_SIN`); a stripe
/// and a circle, or two circles, up to twice. Concentric circles never
/// meet.
pub fn meetings(a: &CentreLine, b: &CentreLine) -> Vec<Meeting> {
    // Painted: within the other marking's half width plus the slack of
    // each marking's own extent.
    let slack_for = |other: &CentreLine| other.width_m() / 2.0 + CROSSING_SEGMENT_SLACK_M;
    let points: Vec<(f64, f64)> = match (a, b) {
        (CentreLine::Stripe(s), CentreLine::Stripe(t)) => crossing_xy(s, t).into_iter().collect(),
        (CentreLine::Stripe(s), CentreLine::Arc(c))
        | (CentreLine::Arc(c), CentreLine::Stripe(s)) => line_circle(s, c),
        (CentreLine::Arc(c), CentreLine::Arc(d)) => circle_circle(c, d),
    };
    let first_arc = match (a, b) {
        (CentreLine::Arc(c), _) | (_, CentreLine::Arc(c)) => Some(c),
        _ => None,
    };
    let mut out: Vec<Meeting> = points
        .into_iter()
        .map(|xy| {
            let (ta, tb) = (a.tangent_at(xy), b.tangent_at(xy));
            let sin = (ta.0 * tb.1 - ta.1 * tb.0).abs().clamp(0.0, 1.0);
            let painted = a.covers(xy, slack_for(b)) && b.covers(xy, slack_for(a));
            let key = first_arc.map_or(0.0, |c| {
                let t = (xy.1 - c.centre.y).atan2(xy.0 - c.centre.x);
                let u = (t - c.start_rad).rem_euclid(TAU);
                let slack = slack_for(a).max(slack_for(b)) / c.radius_m;
                if u > TAU - slack { u - TAU } else { u }
            });
            Meeting {
                xy,
                angle_deg: sin.asin().to_degrees(),
                painted,
                key,
            }
        })
        .collect();
    out.sort_by(|x, y| x.key.total_cmp(&y.key));
    out
}

/// Where a stripe's extended centre line meets a circle: none, one
/// (tangent) or two points.
fn line_circle(s: &Stripe, c: &ArcBand) -> Vec<(f64, f64)> {
    let d = (s.b.0 - s.a.0, s.b.1 - s.a.1);
    let l = d.0.hypot(d.1);
    if l <= 0.0 || !l.is_finite() {
        return Vec::new();
    }
    let d = (d.0 / l, d.1 / l);
    let w = (s.a.0 - c.centre.x, s.a.1 - c.centre.y);
    let t0 = -(w.0 * d.0 + w.1 * d.1);
    let dist2 = w.0 * w.0 + w.1 * w.1 - t0 * t0;
    let h2 = c.radius_m * c.radius_m - dist2;
    if h2 < 0.0 {
        return Vec::new();
    }
    let h = h2.sqrt();
    let at = |t: f64| (s.a.0 + t * d.0, s.a.1 + t * d.1);
    if h < 1e-9 * c.radius_m {
        vec![at(t0)]
    } else {
        vec![at(t0 - h), at(t0 + h)]
    }
}

/// Where two circles meet: none (apart, nested or concentric), one
/// (tangent) or two points.
fn circle_circle(c: &ArcBand, d: &ArcBand) -> Vec<(f64, f64)> {
    let (r1, r2) = (c.radius_m, d.radius_m);
    let e = (d.centre.x - c.centre.x, d.centre.y - c.centre.y);
    let dist = e.0.hypot(e.1);
    if dist <= 1e-9 || !dist.is_finite() || dist > r1 + r2 || dist < (r1 - r2).abs() {
        return Vec::new();
    }
    let e = (e.0 / dist, e.1 / dist);
    let a = (r1 * r1 - r2 * r2 + dist * dist) / (2.0 * dist);
    let h2 = r1 * r1 - a * a;
    let mid = (c.centre.x + a * e.0, c.centre.y + a * e.1);
    if h2 <= 1e-12 * r1 * r1 {
        return vec![mid];
    }
    let h = h2.sqrt();
    let n = (-e.1, e.0);
    vec![
        (mid.0 - h * n.0, mid.1 - h * n.1),
        (mid.0 + h * n.0, mid.1 + h * n.1),
    ]
}

impl FieldIndex {
    pub fn new(model: &FieldModel) -> FieldIndex {
        let mut markings = Vec::new();
        let mut by_id = BTreeMap::new();
        // Card MB-01: annotation, snapping and the calibration solve are on
        // the ground; markings on surface planes (`plane_markings`, or one
        // put in `markings` by mistake) are never indexed as ground.
        for m in model.markings.iter().filter(|m| m.surface.is_ground()) {
            let (stripe, arc, outline) = match &m.geometry {
                MarkingGeometry::Stripe { a, b, width_m } => (
                    Some(Stripe {
                        a: (a.x, a.y),
                        b: (b.x, b.y),
                        width_m: *width_m,
                    }),
                    None,
                    Vec::new(),
                ),
                MarkingGeometry::Polygon { vertices } => {
                    (None, None, vertices.iter().map(|p| (p.x, p.y)).collect())
                }
                // A field model stores arcs normalised, so the band builds;
                // one that does not is left without a centre line and the
                // marking cannot be annotated (validation says so).
                MarkingGeometry::Arc { .. } => {
                    (None, m.geometry.arc_band().and_then(Result::ok), Vec::new())
                }
            };
            by_id.insert(m.id.clone(), markings.len());
            markings.push(MarkingInfo {
                id: m.id.clone(),
                label: m.label.clone(),
                class: m.class,
                ordinal: m.ordinal,
                stripe,
                arc,
                outline,
            });
        }
        let mut polygons = BTreeMap::new();
        for m in model.markings.iter().chain(&model.plane_markings) {
            if let MarkingGeometry::Polygon { vertices } = &m.geometry {
                polygons.insert(
                    m.id.clone(),
                    (
                        m.surface.plane().copied(),
                        vertices.iter().map(|p| (p.x, p.y)).collect(),
                    ),
                );
            }
        }
        let e = &model.extent;
        FieldIndex {
            sport_id: model.sport.clone(),
            markings,
            extent: (e.x_min_m, e.x_max_m, e.y_min_m, e.y_max_m),
            by_id,
            polygons,
        }
    }

    /// The same index with each listed stripe's geometry replaced by its
    /// realised one (card MB-04: a synthetic ballpark's truth records the
    /// chalk as drawn, box lines off the book; annotation simulation aims
    /// at what was rendered, the calibration solves against the book).
    pub fn with_realised(&self, stripes: &BTreeMap<String, Stripe>) -> FieldIndex {
        let mut out = self.clone();
        for m in &mut out.markings {
            if let (Some(_), Some(r)) = (m.stripe, stripes.get(&m.id)) {
                m.stripe = Some(*r);
            }
        }
        out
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
            if m.arc.is_some() {
                format!("marking `{id}` is an arc, not a straight stripe")
            } else {
                format!(
                    "marking `{id}` is not a stripe (it is a {})",
                    class_name(m.class)
                )
            }
        })
    }

    /// The centre line (stripe or arc) of marking `id`, or why there is
    /// none.
    pub fn centre_line(&self, id: &str) -> Result<CentreLine, String> {
        let m = self
            .get(id)
            .ok_or_else(|| format!("unknown marking id `{id}`"))?;
        m.centre_line().ok_or_else(|| {
            format!(
                "marking `{id}` has no centre line (it is a {})",
                class_name(m.class)
            )
        })
    }

    /// Every meeting of two markings' centre lines (see [`meetings`]),
    /// painted or not, tangent or not.
    pub fn meetings(&self, a: &str, b: &str) -> Result<Vec<Meeting>, String> {
        if a == b {
            return Err(format!(
                "a crossing needs two different markings, got `{a}` twice"
            ));
        }
        Ok(meetings(&self.centre_line(a)?, &self.centre_line(b)?))
    }

    /// A third marking whose painted centre line passes within its half
    /// width plus the slack of `xy` (card M2-13a round 1): three markings
    /// meeting at one point (the free-throw circle, the free-throw line
    /// and the lane line tangent to the circle at the lane corner) make no
    /// clean crossing of any two of them.
    fn third_marking_at(&self, a: &str, b: &str, xy: (f64, f64)) -> Option<&str> {
        self.markings
            .iter()
            .filter(|m| m.id != a && m.id != b && m.class == MarkingClass::Line)
            .find(|m| {
                m.centre_line().is_some_and(|c| {
                    let slack = c.width_m() / 2.0 + CROSSING_SEGMENT_SLACK_M;
                    let d = match c {
                        CentreLine::Stripe(s) => segment_distance(xy, s.a, s.b),
                        CentreLine::Arc(band) => {
                            band.distance_to_centre_line(SurfacePoint::new(xy.0, xy.1))
                        }
                    };
                    d <= slack
                })
            })
            .map(|m| m.id.as_str())
    }

    /// The crossings of markings `a` and `b` a `which` indexes, in order:
    /// two stripes cross once, on their extended centre lines (as D-028);
    /// with an arc involved, the meetings inside both painted extents at
    /// `MIN_ARC_CROSSING_DEG` or more, ordered by angle along the first
    /// arc's sweep from its start. A meeting a third marking passes
    /// through is not a crossing (`third_marking_at`). Empty = no crossing
    /// (the error says why).
    pub fn crossing_candidates(&self, a: &str, b: &str) -> Result<Vec<(f64, f64)>, String> {
        let all = self.meetings(a, b)?;
        let curved = self.centre_line(a)?.is_curved() || self.centre_line(b)?.is_curved();
        if !curved {
            let m = all
                .first()
                .ok_or_else(|| format!("`{a}` and `{b}` are parallel: they have no crossing"))?;
            if let Some(third) = self.third_marking_at(a, b, m.xy) {
                return Err(format!(
                    "`{a}` and `{b}` meet where `{third}` also passes (three markings at one point): that is not a crossing to annotate"
                ));
            }
            return Ok(vec![m.xy]);
        }
        let mut third: Option<String> = None;
        let out: Vec<(f64, f64)> = all
            .iter()
            .filter(|m| m.painted && m.angle_deg >= MIN_ARC_CROSSING_DEG)
            .filter(|m| match self.third_marking_at(a, b, m.xy) {
                Some(t) => {
                    third.get_or_insert_with(|| t.to_owned());
                    false
                }
                None => true,
            })
            .map(|m| m.xy)
            .collect();
        if out.is_empty() {
            if let Some(t) = third {
                return Err(format!(
                    "`{a}` and `{b}` meet where `{t}` also passes (three markings at one point): that is not a crossing to annotate"
                ));
            }
            let painted = all.iter().filter(|m| m.painted).count();
            return Err(if all.is_empty() {
                format!("`{a}` and `{b}` do not meet: they have no crossing")
            } else if painted == 0 {
                format!(
                    "`{a}` and `{b}` meet only beyond their painted ends: they have no crossing"
                )
            } else {
                format!(
                    "`{a}` and `{b}` meet at under {MIN_ARC_CROSSING_DEG:.0} degrees (a tangent junction): that is not a crossing to annotate"
                )
            });
        }
        Ok(out)
    }

    /// The nominal surface position `(x, y)` of a feature, metres.
    pub fn feature_xy(&self, f: &Feature) -> Result<(f64, f64), String> {
        match f {
            Feature::Centre { marking } => {
                let m = self
                    .get(marking)
                    .ok_or_else(|| format!("unknown marking id `{marking}`"))?;
                if m.arc.is_some() {
                    // Card M2-13a (D6): the centroid snap would place a
                    // curved mark's centroid, which lies inside its chord,
                    // not at its mid-sweep point; the two differ by well
                    // over the limit, so curved marks have no centre
                    // feature.
                    return Err(format!(
                        "marking `{marking}` is an arc: the centre of a curved mark is not supported (its centroid is not its mid-sweep point); annotate it as a line"
                    ));
                }
                let s = self.stripe(marking)?;
                Ok((0.5 * (s.a.0 + s.b.0), 0.5 * (s.a.1 + s.b.1)))
            }
            Feature::Crossing { a, b, which } => {
                let c = self.crossing_candidates(a, b)?;
                match (c.len(), which) {
                    (1, None) => Ok(c[0]),
                    (1, Some(_)) => Err(format!(
                        "`{a}` and `{b}` cross once, so `which` must not be given"
                    )),
                    (n, None) => Err(format!(
                        "`{a}` and `{b}` cross {n} times; `which` (0 to {}) says which",
                        n - 1
                    )),
                    (n, Some(k)) => c.get(*k as usize).copied().ok_or_else(|| {
                        format!(
                            "`which` is {k} but `{a}` and `{b}` cross {n} times (0 to {})",
                            n - 1
                        )
                    }),
                }
            }
        }
    }
}

/// The canonical text of a field model's geometry, and its digest
/// (D-043, `sport.field_digest`); in the core since card M4-04 so the render
/// process checks a venue's sport the same way.
pub use notele_core::field::digest::field_digest;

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
/// (marking ids, kinds, crossings and their `which`) and its own clip
/// description (frame numbers, raster bounds). Empty = valid.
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
        let mut seen_xy: Vec<(f64, f64)> = Vec::new();
        for (i, s) in f.spots.iter().enumerate() {
            let at = format!("{at} point {i} ({})", s.feature.describe());
            let mut twice = !seen.insert(s.feature.canonical());
            match idx.feature_xy(&s.feature) {
                Ok(xy) => {
                    twice |= seen_xy
                        .iter()
                        .any(|q| (q.0 - xy.0).hypot(q.1 - xy.1) < SAME_FEATURE_M);
                    seen_xy.push(xy);
                }
                Err(e) => out.push(format!("{at}: {e}")),
            }
            if twice {
                out.push(format!("{at}: annotated more than once on this frame"));
            }
            placed_problems(&s.at, w, h, &at, &mut out);
        }
        let mut traced = BTreeSet::new();
        for (i, t) in f.traces.iter().enumerate() {
            let at = format!("{at} line {i} ({})", t.marking);
            if let Err(e) = idx.centre_line(&t.marking) {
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
        let mut labels = BTreeSet::new();
        for (i, c) in f.curves.iter().enumerate() {
            let at = format!("{at} curve {i} ({})", c.label);
            if let Err(e) = super::curves::check(c, idx) {
                out.push(format!("{at}: {e}"));
            }
            if !labels.insert(c.label.clone()) {
                out.push(format!("{at}: annotated more than once on this frame"));
            }
            for (k, p) in c.samples.iter().enumerate() {
                placed_problems(p, w, h, &format!("{at} sample {k}"), &mut out);
            }
        }
        let masks: [(&str, &[OccluderMask]); 2] =
            [("occluder", &f.occluders), ("reflection", &f.reflections)];
        for (what, list) in masks {
            for (i, o) in list.iter().enumerate() {
                if o.vertices.len() < 3 {
                    out.push(format!(
                        "{at} {what} {i}: a polygon needs at least 3 vertices, has {}",
                        o.vertices.len()
                    ));
                }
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
    /// The clip's `--param` overrides, as recorded in `clip.json`.
    pub params: Vec<(String, String)>,
    pub surface: SurfaceModel,
    cameras: Vec<Option<CameraModel>>,
    /// Per frame: marking id -> visible fraction (from `truth.jsonl`).
    visible: Vec<BTreeMap<String, f64>>,
    /// A ballpark clip (card MB-03a; read since MB-04): its venue's
    /// `venue.json` (the clip directory's parent) and per frame whether the
    /// operated camera holds (`opcam.label == "hold"`).
    pub ballpark: Option<BallparkTruth>,
}

/// The parts of a ballpark clip's truth annotation simulation and
/// evaluation use (card MB-04): truth is allowed in evaluation and in
/// synthetic evidence, never in calibration.
#[derive(Clone, Debug, PartialEq)]
pub struct BallparkTruth {
    pub venue: Value,
    pub hold: Vec<bool>,
    /// Per frame, the game time since the references (s), when recorded.
    pub time_since_references_s: Vec<Option<f64>>,
}

/// One feature's distance from the truth.
#[derive(Clone, Debug, PartialEq)]
pub struct Miss {
    pub frame: u32,
    pub what: String,
    /// `crossing`, `arc crossing`, `centre`, `line sample` or `arc
    /// sample` (card M2-13a: the report counts each kind).
    pub kind: &'static str,
    pub error_px: f64,
    pub snapped: bool,
}

/// The report kinds, in the order they are printed.
pub const MISS_KINDS: [&str; 5] = [
    "crossing",
    "arc crossing",
    "centre",
    "line sample",
    "arc sample",
];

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
            params: Vec::new(),
            surface,
            cameras,
            visible,
            ballpark: None,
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
        let ballpark = match clip["format"].as_str() {
            Some("notele-synth") => false,
            Some("notele-synth-ballpark") => true,
            _ => return Ok(None),
        };
        let bad = |what: &str| format!("{}: unreadable {what}", clip_json.display());
        let optics = truth::optics_from_json(&clip["optics"]).ok_or_else(|| bad("optics"))?;
        // A ballpark's ground is flat (MB-03a: the mound is surface planes).
        let surface = if ballpark && clip.get("surface").is_none() {
            SurfaceModel::Flat
        } else {
            surface_from_json(&clip["surface"]).ok_or_else(|| bad("surface"))?
        };
        let preset = clip["preset"]["name"]
            .as_str()
            .ok_or_else(|| bad("preset"))?
            .to_owned();
        let params: Vec<(String, String)> = clip["preset"]["params"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                Some((
                    p["name"].as_str()?.to_owned(),
                    p["value"].as_str()?.to_owned(),
                ))
            })
            .collect();
        let lines = std::fs::read_to_string(&truth_path)
            .map_err(|e| format!("{}: {e}", truth_path.display()))?;
        let mut cameras = Vec::new();
        let mut visible = Vec::new();
        let mut hold = Vec::new();
        let mut since = Vec::new();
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
                } else if let (true, Some(id), Some(_)) =
                    (ballpark, m["id"].as_str(), m["coverage_px"].as_f64())
                {
                    // MB-03a draws no occluder: a listed marking is in view
                    // and unoccluded.
                    vis.insert(id.to_owned(), 1.0);
                }
            }
            visible.push(vis);
            hold.push(v["opcam"]["label"].as_str() == Some("hold"));
            since.push(v["light"]["time_since_references_s"].as_f64());
        }
        let ballpark = if ballpark {
            let path = dir
                .parent()
                .map(|p| p.join("venue.json"))
                .ok_or_else(|| bad("venue directory"))?;
            let text =
                std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
            let venue: Value =
                serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
            Some(BallparkTruth {
                venue,
                hold,
                time_since_references_s: since,
            })
        } else {
            None
        };
        Ok(Some(SynthTruth {
            preset,
            params,
            surface,
            cameras,
            visible,
            ballpark,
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

    /// Distance from `q` to the projected centre line of a marking (a
    /// stripe or an arc, over its painted extent), through the true
    /// camera of frame `n`.
    pub fn distance_to_centre_line(&self, n: u32, c: &CentreLine, q: (f64, f64)) -> Option<f64> {
        let at = |t: f64| {
            self.project_xy(n, c.point(t))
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
        let curved = |id: &str| idx.get(id).is_some_and(|m| m.arc.is_some());
        for (&n, f) in &a.frames {
            if self.camera(n).is_none() {
                errors.push(format!("frame {n}: no ground-truth camera"));
                continue;
            }
            for s in &f.spots {
                let what = s.feature.describe();
                let kind = match &s.feature {
                    Feature::Crossing { a, b, .. } if curved(a) || curved(b) => "arc crossing",
                    Feature::Crossing { .. } => "crossing",
                    Feature::Centre { .. } => "centre",
                };
                match idx
                    .feature_xy(&s.feature)
                    .ok()
                    .and_then(|xy| self.project_xy(n, xy))
                {
                    Some(t) => misses.push(Miss {
                        frame: n,
                        what,
                        kind,
                        error_px: (s.at.u - t.u).hypot(s.at.v - t.v),
                        snapped: s.at.snapped,
                    }),
                    None => errors.push(format!(
                        "frame {n}: {what}: not projectable with the true camera"
                    )),
                }
            }
            for t in &f.traces {
                let Ok(line) = idx.centre_line(&t.marking) else {
                    errors.push(format!(
                        "frame {n}: line {}: not a stripe or an arc",
                        t.marking
                    ));
                    continue;
                };
                let kind = if line.is_curved() {
                    "arc sample"
                } else {
                    "line sample"
                };
                for (k, p) in t.samples.iter().enumerate() {
                    match self.distance_to_centre_line(n, &line, (p.u, p.v)) {
                        Some(d) => misses.push(Miss {
                            frame: n,
                            what: format!("line {} sample {k}", t.marking),
                            kind,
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

#[cfg(test)]
mod mb01_tests {
    use super::*;

    /// A flat field with three line markings: one ordinary, one
    /// `verify = false`, one marked as on a plane (put in the ground list
    /// on purpose, to exercise the explicit filter).
    fn mb01_field() -> notele_core::field::FieldModel {
        use notele_core::field::{
            FieldExtent, FieldModel, Marking, MarkingClass, MarkingGeometry, PlaneId, SurfaceModel,
            SurfaceRef,
        };
        use notele_core::geometry::SurfacePoint;
        let line = |id: &str, x: f64, surface: SurfaceRef, verify: bool| Marking {
            id: id.into(),
            class: MarkingClass::Line,
            label: id.into(),
            ordinal: None,
            surface,
            verify,
            geometry: MarkingGeometry::Stripe {
                a: SurfacePoint::new(x, -5.0),
                b: SurfacePoint::new(x, 5.0),
                width_m: 0.1,
            },
        };
        FieldModel {
            sport: "test".into(),
            venue_revision: 1,
            extent: FieldExtent {
                x_min_m: -10.0,
                x_max_m: 10.0,
                y_min_m: -10.0,
                y_max_m: 10.0,
            },
            surface: SurfaceModel::Flat,
            markings: vec![
                line("kept", -2.0, SurfaceRef::Ground, true),
                line("worn", 0.0, SurfaceRef::Ground, false),
                line(
                    "on_face",
                    2.0,
                    SurfaceRef::Plane(PlaneId::new("face").unwrap()),
                    true,
                ),
            ],
            planes: Vec::new(),
            plane_markings: Vec::new(),
        }
    }

    /// Card MB-01: annotation, snapping and the calibration solve index the
    /// ground only; a marking on a plane is never indexed as ground.
    #[test]
    fn plane_markings_are_not_indexed_as_ground() {
        let idx = FieldIndex::new(&mb01_field());
        let ids: Vec<&str> = idx.markings.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["kept", "worn"], "verify = false still calibrates");
    }
}
