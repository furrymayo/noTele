//! `annotate simulate`: annotation of a synthetic clip by simulated clicks
//! through the same snap and file path a person uses, then the ground-truth
//! comparison (docs/PLAN.md M2-02, "annotation of a synthetic frame
//! reproduces ground truth within 0.5 px").
//!
//! A simulated click is the true image position of a feature plus an
//! offset drawn uniformly from a disc of `--click-error` pixels (seeded,
//! deterministic). Features are those a person would pick: crossings of
//! long lines (stripes and arcs, card M2-13a) inside the paint, whole
//! short marks, and line samples away from crossings and junctions, all
//! fully visible and clear of occluders.

use super::check::{self, CentreLine, FieldIndex, SynthTruth};
use super::clip::{self, ClipSource};
use super::format::{Annotations, Feature, FrameAnn, Placed, Spot, Trace};
use super::snap::{self, Luma};
use notele_core::camera::Projection;
use notele_core::field::MarkingClass;
use notele_core::geometry::ImagePoint;
use std::path::Path;

/// Margin from the raster edge for simulated features, pixels.
const EDGE_MARGIN_PX: f64 = 48.0;
/// Line samples stay this far from any crossing of their line, pixels.
const CROSSING_CLEARANCE_PX: f64 = 40.0;
/// Radius around a feature that must be free of occluders, pixels.
const MATTE_CLEARANCE_PX: i64 = 16;
/// A crossing of two stripes counts as painted (the two paints meet) when
/// it is within the other stripe's half width plus this of each stripe's
/// segment, metres (crossings with an arc are restricted the same way by
/// `check::meetings`).
const CROSSING_SEGMENT_SLACK_M: f64 = check::CROSSING_SEGMENT_SLACK_M;
const MAX_CROSSINGS: usize = 12;
const MAX_CENTRES: usize = 12;
const MAX_TRACES: usize = 8;
const SAMPLES_PER_TRACE: usize = 3;
/// Debug switch: with this environment variable set, `simulate` keeps a
/// line's lone sample (normally dropped: a line needs two samples that
/// agree, D-028) and its run is scored with it, so that what a single
/// hintless click places can be measured against the truth.
pub const KEEP_LONE_ENV: &str = "NOTELE_ANNOTATE_KEEP_LONE";

/// splitmix64.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    /// A uniform offset in a disc of radius `r`.
    fn disc(&mut self, r: f64) -> (f64, f64) {
        let a = std::f64::consts::TAU * self.unit();
        let d = r * self.unit().sqrt();
        (d * a.cos(), d * a.sin())
    }
}

/// The occluder matte of one synthetic frame (binary PGM, 16-bit).
struct Matte {
    w: usize,
    h: usize,
    v: Vec<u16>,
}

fn read_matte(dir: &Path, n: u32) -> Option<Matte> {
    let bytes = std::fs::read(dir.join(format!("matte/{n:06}.pgm"))).ok()?;
    // Header: "P5" w h maxval, whitespace separated, one byte after maxval.
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 && i < bytes.len() {
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let s = i;
        while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(String::from_utf8_lossy(&bytes[s..i]).into_owned());
    }
    if fields.first().map(String::as_str) != Some("P5") {
        return None;
    }
    let w: usize = fields.get(1)?.parse().ok()?;
    let h: usize = fields.get(2)?.parse().ok()?;
    let data = bytes.get(i + 1..)?;
    if data.len() != 2 * w * h {
        return None;
    }
    let v = data
        .as_chunks::<2>()
        .0
        .iter()
        .map(|c| u16::from_be_bytes(*c))
        .collect();
    Some(Matte { w, h, v })
}

impl Matte {
    /// `true` when no occluder touches the square around `p`.
    fn clear(&self, p: ImagePoint) -> bool {
        let (ci, cj) = (p.u.floor() as i64, p.v.floor() as i64);
        for j in cj - MATTE_CLEARANCE_PX..=cj + MATTE_CLEARANCE_PX {
            for i in ci - MATTE_CLEARANCE_PX..=ci + MATTE_CLEARANCE_PX {
                if i < 0 || j < 0 || i as usize >= self.w || j as usize >= self.h {
                    continue;
                }
                if self.v[j as usize * self.w + i as usize] != 0 {
                    return false;
                }
            }
        }
        true
    }
}

/// Up to `k` items spread evenly over `v`.
fn spread<T: Clone>(v: &[T], k: usize) -> Vec<T> {
    if v.len() <= k {
        return v.to_vec();
    }
    (0..k).map(|i| v[i * v.len() / k].clone()).collect()
}

use check::segment_distance;

/// What to click on one frame: `(feature, true image position)` for
/// points, and `(marking, curved, true positions)` for line samples.
type Plan = (
    Vec<(Feature, ImagePoint)>,
    Vec<(String, bool, Vec<ImagePoint>)>,
);

fn plan_frame(
    truth: &SynthTruth,
    idx: &FieldIndex,
    n: u32,
    matte: Option<&Matte>,
    w: f64,
    h: f64,
    dense: bool,
) -> Plan {
    let ok =
        |p: ImagePoint| check::inside(p, w, h, EDGE_MARGIN_PX) && matte.is_none_or(|m| m.clear(p));
    let lines: Vec<(String, CentreLine)> = idx
        .markings
        .iter()
        .filter(|m| m.class == MarkingClass::Line)
        .filter_map(|m| m.centre_line().map(|c| (m.id.clone(), c)))
        .collect();
    let mut crossings = Vec::new();
    // Every meeting's image position per line, painted or not, tangent
    // junctions included, so line samples keep clear of them.
    let mut crossing_px: Vec<(String, ImagePoint)> = Vec::new();
    for (i, (ia, ca)) in lines.iter().enumerate() {
        for (ib, cb) in &lines[i + 1..] {
            for m in check::meetings(ca, cb) {
                if let Some(p) = truth.project_xy(n, m.xy) {
                    crossing_px.push((ia.clone(), p));
                    crossing_px.push((ib.clone(), p));
                }
            }
            let Ok(cands) = idx.crossing_candidates(ia, ib) else {
                continue;
            };
            let visible =
                truth.visible_fraction(n, ia) >= 0.98 && truth.visible_fraction(n, ib) >= 0.98;
            for (k, xy) in cands.iter().enumerate() {
                let Some(p) = truth.project_xy(n, *xy) else {
                    continue;
                };
                // Two stripes cross on their extended centre lines; the
                // paint must meet there to be clickable.
                let painted = match (ca, cb) {
                    (CentreLine::Stripe(sa), CentreLine::Stripe(sb)) => {
                        segment_distance(*xy, sa.a, sa.b)
                            <= sb.width_m / 2.0 + CROSSING_SEGMENT_SLACK_M
                            && segment_distance(*xy, sb.a, sb.b)
                                <= sa.width_m / 2.0 + CROSSING_SEGMENT_SLACK_M
                    }
                    _ => true,
                };
                if painted && visible && ok(p) {
                    crossings.push((
                        Feature::Crossing {
                            a: ia.clone(),
                            b: ib.clone(),
                            which: (cands.len() >= 2).then_some(k as u32),
                        },
                        p,
                    ));
                }
            }
        }
    }
    let mut centres = Vec::new();
    for m in idx
        .markings
        .iter()
        .filter(|m| m.class == MarkingClass::ShortMark)
    {
        let Some(s) = m.stripe else { continue };
        let f = Feature::Centre {
            marking: m.id.clone(),
        };
        let (Some(p), Some(pa), Some(pb)) = (
            idx.feature_xy(&f)
                .ok()
                .and_then(|xy| truth.project_xy(n, xy)),
            truth.project_xy(n, s.a),
            truth.project_xy(n, s.b),
        ) else {
            continue;
        };
        let long = (pa.u - pb.u).hypot(pa.v - pb.v) >= 4.0;
        if long && ok(p) && truth.visible_fraction(n, &m.id) >= 0.98 {
            centres.push((f, p));
        }
    }
    let mut traces = Vec::new();
    for (id, c) in &lines {
        if truth.visible_fraction(n, id) < 0.5 {
            continue;
        }
        let mut cands = Vec::new();
        // Card MB-04: a ballpark's long lines (foul lines) run far out of a
        // long-lens frame, so their in-frame part is scanned finely.
        let steps = if dense { 800 } else { 25 };
        for k in 1..steps {
            let t = f64::from(k) / f64::from(steps);
            let Some(p) = truth.project_xy(n, c.point(t)) else {
                continue;
            };
            let clear = crossing_px
                .iter()
                .filter(|(cid, _)| cid == id)
                .all(|(_, c)| (c.u - p.u).hypot(c.v - p.v) >= CROSSING_CLEARANCE_PX);
            if clear && ok(p) {
                cands.push(p);
            }
        }
        if cands.len() >= SAMPLES_PER_TRACE {
            traces.push((id.clone(), c.is_curved(), spread(&cands, SAMPLES_PER_TRACE)));
        }
    }
    let mut spots = spread(&crossings, MAX_CROSSINGS);
    spots.extend(spread(&centres, MAX_CENTRES));
    (spots, spread(&traces, MAX_TRACES))
}

/// Result counts of one simulated annotation run.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SimCounts {
    pub frames: usize,
    pub features: usize,
    pub snap_failures: Vec<String>,
    /// Card MB-04, ballpark clips only: refused features placed unsnapped at
    /// their true position plus the placement error.
    pub unsnapped: usize,
}

/// Annotates the chosen frames by simulated clicks. A feature whose snap is
/// refused is skipped, as in the page ("Nothing placed"), and counted.
#[allow(clippy::too_many_arguments, reason = "one simulated session's inputs")]
pub fn simulate(
    clip: &ClipSource,
    truth: &SynthTruth,
    idx: &FieldIndex,
    base: Annotations,
    frames: &[u32],
    lumas: &[Luma],
    click_error: f64,
    seed: u64,
    fallback_px: Option<f64>,
) -> (Annotations, SimCounts) {
    let mut a = base;
    let mut counts = SimCounts::default();
    let mut rng = Rng(seed);
    let mut fallback_rng = Rng(seed ^ 0x756e_736e_6170);
    let (w, h) = (f64::from(clip.width), f64::from(clip.height));
    let mut place = |rng: &mut Rng,
                     counts: &mut SimCounts,
                     what: &str,
                     n: u32,
                     t: ImagePoint,
                     snapper: &dyn Fn((f64, f64)) -> Result<snap::Snapped, String>|
     -> Option<Placed> {
        let (du, dv) = rng.disc(click_error);
        let click = ((t.u + du).clamp(0.0, w), (t.v + dv).clamp(0.0, h));
        counts.features += 1;
        match snapper(click) {
            Ok(s) => {
                if std::env::var_os("NOTELE_ANNOTATE_DEBUG").is_some() {
                    eprintln!(
                        "debug frame {n} {what}: truth ({:.2},{:.2}) click ({:.2},{:.2}) -> ({:.2},{:.2}) {}",
                        t.u, t.v, click.0, click.1, s.u, s.v, s.detail
                    );
                }
                Some(Placed {
                    u: s.u,
                    v: s.v,
                    click_u: click.0,
                    click_v: click.1,
                    snapped: true,
                })
            }
            Err(e) => {
                if let Some(sigma) = fallback_px {
                    // Card MB-04 (ballpark clips): placed where it truly is,
                    // plus a normal placement error, and marked unsnapped.
                    counts.unsnapped += 1;
                    let gauss = |rng: &mut Rng| {
                        let u1 = rng.unit().max(f64::MIN_POSITIVE);
                        let u2 = rng.unit();
                        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
                    };
                    let (gu, gv) = (gauss(&mut fallback_rng), gauss(&mut fallback_rng));
                    return Some(Placed {
                        u: t.u + sigma * gu,
                        v: t.v + sigma * gv,
                        click_u: click.0,
                        click_v: click.1,
                        snapped: false,
                    });
                }
                counts.snap_failures.push(format!("frame {n}: {what}: {e}"));
                None
            }
        }
    };
    // Card MB-04: on a ballpark clip the clicks aim at the chalk as
    // rendered (its truth's realised stripes); the features keep the book's
    // names.
    let realised = truth
        .ballpark
        .as_ref()
        .map(|b| idx.with_realised(&realised_stripes(&b.venue)));
    let plan_idx = realised.as_ref().unwrap_or(idx);
    for (&n, img) in frames.iter().zip(lumas) {
        let matte = clip.synth_dir.as_deref().and_then(|d| read_matte(d, n));
        let (spots, traces) = plan_frame(
            truth,
            plan_idx,
            n,
            matte.as_ref(),
            w,
            h,
            fallback_px.is_some(),
        );
        let mut fa = FrameAnn::default();
        for (f, t) in spots {
            let what = f.describe();
            let at = match &f {
                Feature::Crossing { a, b, .. } => {
                    let curved = [a, b]
                        .iter()
                        .any(|id| idx.get(id).is_some_and(|m| m.arc.is_some()));
                    place(&mut rng, &mut counts, &what, n, t, &|c| {
                        snap::snap_crossing(img, c, curved)
                    })
                }
                Feature::Centre { .. } => place(&mut rng, &mut counts, &what, n, t, &|c| {
                    snap::snap_centre(img, c)
                }),
            };
            if let Some(at) = at {
                fa.spots.push(Spot { feature: f, at });
            }
        }
        for (id, curved, pts) in traces {
            let mut samples: Vec<Placed> = Vec::new();
            for t in pts {
                // As in the page: the first and last placed samples (one
                // and the same after the first) are the hint for the next.
                let hint = match (samples.first(), samples.last()) {
                    (Some(a), Some(b)) => Some(snap::LineHint {
                        a: (a.u, a.v),
                        b: (b.u, b.v),
                    }),
                    _ => None,
                };
                let what = format!("line {id}");
                if let Some(p) = place(&mut rng, &mut counts, &what, n, t, &|c| {
                    snap::snap_line(img, c, hint, curved)
                }) {
                    samples.push(p);
                }
            }
            // As in the page: a line needs two samples that agree (the
            // second is checked against the first); a lone sample cannot
            // be told from a click on other paint, and is not kept. The
            // debug switch NOTELE_ANNOTATE_KEEP_LONE keeps it, so that
            // what single clicks place can be measured.
            let keep_lone = std::env::var_os(KEEP_LONE_ENV).is_some();
            if samples.len() == 1 && !keep_lone {
                counts
                    .snap_failures
                    .push(format!("frame {n}: line {id}: {}", super::LONE_SAMPLE));
            } else if !samples.is_empty() {
                fa.traces.push(Trace {
                    marking: id,
                    samples,
                });
            }
        }
        counts.frames += 1;
        // An empty frame is not written (the format omits it), so it is not
        // kept either; the file then reads back equal.
        if !fa.is_empty() {
            a.frames.insert(n, fa);
        }
    }
    (a, counts)
}

/// Evidence switch (card M3-07): adds a shared bias to every placed
/// position, one 2D offset per marking (traces) or per feature (crossings,
/// centres), the same in every frame and in every file made with the same
/// `bias_seed`, normal with `sigma_px` per axis. This is how a snap bias
/// that does not average out over a locked shot (D-049's between-cluster
/// term) is put into synthetic evidence; real annotations never use it.
pub fn add_marking_bias(a: &mut Annotations, sigma_px: f64, bias_seed: u64) {
    if sigma_px <= 0.0 {
        return;
    }
    let offset = |key: &str| {
        let d = notele_core::hash::sha256(key.as_bytes());
        let mut rng =
            Rng(bias_seed ^ u64::from_be_bytes([d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]));
        let gauss = |rng: &mut Rng| {
            let u1 = rng.unit().max(f64::MIN_POSITIVE);
            let u2 = rng.unit();
            (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
        };
        (sigma_px * gauss(&mut rng), sigma_px * gauss(&mut rng))
    };
    for fa in a.frames.values_mut() {
        for s in &mut fa.spots {
            let (du, dv) = offset(&s.feature.describe());
            s.at.u += du;
            s.at.v += dv;
        }
        for t in &mut fa.traces {
            let (du, dv) = offset(&t.marking);
            for p in &mut t.samples {
                p.u += du;
                p.v += dv;
            }
        }
        // Card MB-04: one offset per feature curve label, as per marking.
        for c in &mut fa.curves {
            let (du, dv) = offset(&c.label);
            for p in &mut c.samples {
                p.u += du;
                p.v += dv;
            }
        }
    }
}

/// Tag every annotated frame before writing the simulated file.
pub fn set_shot(a: &mut Annotations, shot: Option<super::format::Shot>) {
    if let Some(shot) = shot {
        for frame in a.frames.values_mut() {
            frame.shot = Some(shot);
        }
    }
}

/// Decodes the frames and returns their luma planes.
pub fn load_lumas(clip: &ClipSource, frames: &[u32]) -> Result<Vec<Luma>, String> {
    Ok(clip::decode(clip, frames)?
        .iter()
        .map(clip::luma_of)
        .collect())
}

// ---------------------------------------------------------------------------
// Ballpark clips (card MB-04): feature curves from the venue's truth, the
// injected model errors, the frames inside holds
// ---------------------------------------------------------------------------

/// Evidence switches of ACCEPTANCE §11.2a (card MB-04; diagnostic only, as
/// `--marking-bias`, D-054 e): every placed position is moved by the
/// difference between where a perturbed world shows its field point and
/// where the rendered world does. The rendered images are not changed.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Injection {
    /// The true camera's `k1` replaced by this.
    pub k1: Option<f64>,
    /// The true camera's nodal offset, metres.
    pub nodal_m: Option<f64>,
    /// A polygon marking rotated about its first vertex so that its
    /// farthest vertex moves by this many metres.
    pub rotate: Option<(String, f64)>,
    /// Planes attached to the rotated marking (the plate's front plane to
    /// the plate), which turn with it in the perturbed world: evaluation
    /// takes them as turned.
    pub rotate_planes: Vec<String>,
}

impl Injection {
    pub fn is_none(&self) -> bool {
        self.k1.is_none() && self.nodal_m.is_none() && self.rotate.is_none()
    }

    /// The perturbed true camera of a frame.
    pub fn camera(
        &self,
        cam: &notele_core::camera::CameraModel,
    ) -> notele_core::camera::CameraModel {
        let mut c = cam.clone();
        if let Some(k1) = self.k1 {
            c.pose.distortion.k1 = k1;
            c.max_valid_radius = c
                .max_valid_radius
                .min(c.pose.distortion.conditioned_radius());
        }
        if let Some(n) = self.nodal_m {
            c.mount.nodal_offset_m = n;
        }
        c
    }

    /// The sidecar JSON `eval confcal` reads to rebuild the true camera.
    pub fn to_json(&self, idx: &FieldIndex) -> serde_json::Value {
        let rotate = self.rotate.as_ref().map(|(m, d)| {
            let pivot = idx
                .polygons
                .get(m)
                .and_then(|(_, v)| v.first().copied())
                .unwrap_or((0.0, 0.0));
            serde_json::json!({
                "marking": m,
                "farthest_vertex_moves_m": d,
                "angle_rad": rotation_angle(idx, m, *d),
                "pivot_m": [pivot.0, pivot.1],
                "planes": self.rotate_planes,
            })
        });
        serde_json::json!({
            "format": "notele-annotate-injection",
            "format_version": 1,
            "k1": self.k1,
            "nodal_offset_m": self.nodal_m,
            "rotate": rotate,
            "note": "diagnostic evidence switches (card MB-04, D-054 e): placed positions moved by the perturbed world's image of their field point; the rendered images are unchanged",
        })
    }

    /// Reads a sidecar written by [`Injection::to_json`].
    pub fn from_json(v: &serde_json::Value) -> Option<Injection> {
        if v["format"].as_str() != Some("notele-annotate-injection") {
            return None;
        }
        Some(Injection {
            k1: v["k1"].as_f64(),
            nodal_m: v["nodal_offset_m"].as_f64(),
            rotate: v["rotate"]["marking"].as_str().map(|m| {
                (
                    m.to_owned(),
                    v["rotate"]["farthest_vertex_moves_m"]
                        .as_f64()
                        .unwrap_or(0.0),
                )
            }),
            rotate_planes: v["rotate"]["planes"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|p| p.as_str().map(str::to_owned))
                .collect(),
        })
    }

    /// The rotation of the sidecar `v` as `(pivot, angle)`, when present.
    pub fn rotation(v: &serde_json::Value) -> Option<([f64; 2], f64)> {
        let p = v["rotate"]["pivot_m"].as_array()?;
        Some((
            [p.first()?.as_f64()?, p.get(1)?.as_f64()?],
            v["rotate"]["angle_rad"].as_f64()?,
        ))
    }
}

/// The rotation angle that moves a polygon marking's farthest vertex from
/// its first by `d` metres.
fn rotation_angle(idx: &FieldIndex, marking: &str, d: f64) -> f64 {
    let Some((_, v)) = idx.polygons.get(marking) else {
        return 0.0;
    };
    let o = v.first().copied().unwrap_or((0.0, 0.0));
    let r = v
        .iter()
        .map(|p| (p.0 - o.0).hypot(p.1 - o.1))
        .fold(0.0, f64::max);
    if r > 0.0 { d / r } else { 0.0 }
}

/// Every `step`-th frame of each run of hold frames in a ballpark clip's
/// truth, from the run's first frame.
pub fn frames_in_holds(truth: &SynthTruth, step: u32) -> Vec<u32> {
    let Some(b) = &truth.ballpark else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut run = 0u32;
    for (i, h) in b.hold.iter().enumerate() {
        if *h {
            if run.is_multiple_of(step.max(1)) {
                out.push(i as u32);
            }
            run += 1;
        } else {
            run = 0;
        }
    }
    out
}

fn plane_from_json(v: &serde_json::Value) -> Option<notele_core::field::SurfacePlane> {
    let p = |k: &str| -> Option<notele_core::geometry::SurfacePoint> {
        let a = v[k].as_array()?;
        Some(notele_core::geometry::SurfacePoint::new(
            a.first()?.as_f64()?,
            a.get(1)?.as_f64()?,
        ))
    };
    let plane = notele_core::field::SurfacePlane {
        id: notele_core::field::PlaneId::new(v["id"].as_str()?)?,
        base_a: p("base_a")?,
        base_b: p("base_b")?,
        base_z_m: v["base_z_m"].as_f64()?,
        tilt_rad: v["tilt_rad"].as_f64()?,
        v_min_m: v["v_min_m"].as_f64()?,
        v_max_m: v["v_max_m"].as_f64()?,
    };
    plane.check().ok().map(|_| plane)
}

/// The true planes of a ballpark venue by id: the sport's faces (as
/// rendered, the back slope the venue's), the pad.
pub fn venue_planes(venue: &serde_json::Value) -> Vec<notele_core::field::SurfacePlane> {
    let g = &venue["geometry"];
    let mut out: Vec<notele_core::field::SurfacePlane> = g["faces"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| plane_from_json(&f["plane"]))
        .collect();
    if let Some(p) = plane_from_json(&g["pad_face"])
        && !out.iter().any(|q| q.id == p.id)
    {
        out.push(p);
    }
    out
}

type Placement = (notele_core::geometry::FieldPoint, Option<String>);

/// The feature curves of one ballpark frame: every field point of a curve
/// and, for a vertex or edge, the marking it belongs to (for the rotation
/// switch).
fn ballpark_features(venue: &serde_json::Value, idx: &FieldIndex) -> Vec<(String, Vec<Placement>)> {
    use notele_core::geometry::{FieldPoint, SurfacePoint};
    let planes = venue_planes(venue);
    let plane = |id: &str| planes.iter().find(|p| p.id.as_str() == id);
    let mut out = Vec::new();
    let lerp =
        |a: [f64; 2], b: [f64; 2], t: f64| [a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])];
    for (id, (surface, vertices)) in &idx.polygons {
        let at = |p: [f64; 2]| -> Option<FieldPoint> {
            match surface {
                None => Some(FieldPoint::new(p[0], p[1], 0.0)),
                Some(s) => plane(s.as_str()).map(|pl| pl.point(SurfacePoint::new(p[0], p[1]))),
            }
        };
        let n = vertices.len();
        for k in 0..n {
            let a = [vertices[k].0, vertices[k].1];
            let b = [vertices[(k + 1) % n].0, vertices[(k + 1) % n].1];
            if let Some(p) = at(a) {
                out.push((format!("vertex:{id}#{k}"), vec![(p, Some(id.clone()))]));
            }
            let pts: Vec<Placement> = [0.2, 0.4, 0.6, 0.8]
                .iter()
                .filter_map(|t| at(lerp(a, b, *t)).map(|p| (p, Some(id.clone()))))
                .collect();
            out.push((format!("edge:{id}#{k}"), pts));
        }
    }
    // The pad: foot, top, seams (its vertical venue markings).
    if let Some(pad) = plane_from_json(&venue["geometry"]["pad_face"]) {
        let id = pad.id.as_str().to_owned();
        let len = pad.length_m();
        let us: Vec<f64> = (1..48).map(|i| f64::from(i) / 48.0 * len).collect();
        out.push((
            format!("plane_foot:{id}"),
            us.iter()
                .map(|u| (pad.point(SurfacePoint::new(*u, 0.0)), None))
                .collect(),
        ));
        out.push((
            format!("plane_top:{id}"),
            us.iter()
                .map(|u| (pad.point(SurfacePoint::new(*u, pad.v_max_m)), None))
                .collect(),
        ));
        for s in venue["geometry"]["stripes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let (Some(sid), Some(surface)) = (s["id"].as_str(), s["surface"].as_str()) else {
                continue;
            };
            let (Some(a), Some(b)) = (s["a"].as_array(), s["b"].as_array()) else {
                continue;
            };
            let (ax, bx) = (
                a.first().and_then(|v| v.as_f64()),
                b.first().and_then(|v| v.as_f64()),
            );
            let Some(k) = sid
                .rsplit_once('#')
                .and_then(|(_, k)| k.parse::<u32>().ok())
            else {
                continue;
            };
            if surface == id && ax.is_some() && ax == bx {
                let u = ax.unwrap_or(0.0);
                let pts = [0.25, 0.45, 0.65, 0.85]
                    .iter()
                    .map(|t| (pad.point(SurfacePoint::new(u, t * pad.v_max_m)), None))
                    .collect();
                out.push((format!("plane_edge:{id}#{k}"), pts));
            }
        }
    }
    // The back slope (the venue's): its foot on the ground and the level
    // face's back edge it hangs from.
    if let Some(slope) = plane_from_json(&venue["geometry"]["back_slope_override"]) {
        let id = slope.id.as_str().to_owned();
        let len = slope.length_m();
        out.push((
            format!("plane_foot:{id}"),
            (1..8)
                .map(|i| {
                    (
                        slope.point(SurfacePoint::new(f64::from(i) / 8.0 * len, 0.0)),
                        None,
                    )
                })
                .collect(),
        ));
        out.push((
            format!("plane_hinge:{id}"),
            (1..8)
                .map(|i| {
                    (
                        slope.point(SurfacePoint::new(f64::from(i) / 8.0 * len, slope.v_max_m)),
                        None,
                    )
                })
                .collect(),
        ));
    }
    out
}

/// The ground stripes of a ballpark venue's truth as drawn, by id.
pub fn realised_stripes(
    venue: &serde_json::Value,
) -> std::collections::BTreeMap<String, check::Stripe> {
    let mut out = std::collections::BTreeMap::new();
    for s in venue["geometry"]["stripes"]
        .as_array()
        .into_iter()
        .flatten()
    {
        if s["surface"].as_str() != Some("ground") {
            continue;
        }
        let pair = |k: &str| -> Option<(f64, f64)> {
            let a = s[k].as_array()?;
            Some((a.first()?.as_f64()?, a.get(1)?.as_f64()?))
        };
        if let (Some(id), Some(a), Some(b), Some(w)) = (
            s["id"].as_str(),
            pair("a"),
            pair("b"),
            s["width_m"].as_f64(),
        ) {
            out.insert(id.to_owned(), check::Stripe { a, b, width_m: w });
        }
    }
    out
}

/// Adds the feature curves of one ballpark frame: each curve's true image
/// positions inside the raster margin (at most five, spread), each moved by
/// the injection and by a normal placement error of `sigma_px` per axis
/// (seeded). A line needs two such positions, a vertex one.
#[allow(clippy::too_many_arguments, reason = "one simulated frame's inputs")]
pub fn ballpark_curves(
    truth: &SynthTruth,
    idx: &FieldIndex,
    n: u32,
    w: f64,
    h: f64,
    sigma_px: f64,
    injection: &Injection,
    seed: u64,
) -> Vec<super::format::Curve> {
    let Some(b) = &truth.ballpark else {
        return Vec::new();
    };
    let Some(cam) = truth.camera(n) else {
        return Vec::new();
    };
    let inj = injection.camera(cam);
    let angle = injection
        .rotate
        .as_ref()
        .map(|(m, d)| (m.clone(), rotation_angle(idx, m, *d)));
    let mut rng = Rng(seed ^ (u64::from(n) << 32) ^ 0x6d62_3034);
    let gauss = |rng: &mut Rng| {
        let u1 = rng.unit().max(f64::MIN_POSITIVE);
        let u2 = rng.unit();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    };
    let mut out = Vec::new();
    for (label, points) in ballpark_features(&b.venue, idx) {
        let mut placed = Vec::new();
        for (p, marking) in points {
            let Some(q) = cam.project(p) else { continue };
            if !check::inside(q, w, h, EDGE_MARGIN_PX) {
                continue;
            }
            // The perturbed world's image of the same field point.
            let p2 = match (&angle, &marking) {
                (Some((m, a)), Some(id)) if m == id => {
                    let o = idx
                        .polygons
                        .get(m)
                        .and_then(|(_, v)| v.first().copied())
                        .unwrap_or((0.0, 0.0));
                    let (s, c) = a.sin_cos();
                    let (dx, dy) = (p.x - o.0, p.y - o.1);
                    notele_core::geometry::FieldPoint::new(
                        o.0 + c * dx - s * dy,
                        o.1 + s * dx + c * dy,
                        p.z,
                    )
                }
                _ => p,
            };
            let Some(q2) = inj.project(p2) else { continue };
            placed.push(super::format::Placed {
                u: q2.u + sigma_px * gauss(&mut rng),
                v: q2.v + sigma_px * gauss(&mut rng),
                click_u: q.u,
                click_v: q.v,
                snapped: false,
            });
        }
        let Ok(l) = super::curves::parse(&label) else {
            continue;
        };
        let (lo, _) = super::curves::samples_needed(l.kind);
        let spread_pts = spread_ends(&placed, 5);
        if spread_pts.len() >= lo {
            let samples = if lo == 1 {
                spread_pts[..1].to_vec()
            } else {
                spread_pts
            };
            out.push(super::format::Curve { label, samples });
        }
    }
    out
}

/// Up to `k` items spread over `v`, its first and last included.
fn spread_ends<T: Clone>(v: &[T], k: usize) -> Vec<T> {
    if v.len() <= k || k < 2 {
        return v.iter().take(k.max(v.len().min(k))).cloned().collect();
    }
    (0..k)
        .map(|i| v[i * (v.len() - 1) / (k - 1)].clone())
        .collect()
}

/// Moves every snapped spot and trace sample of a ground frame by the
/// injection: the true camera's ray through the placed position meets the
/// ground, and the perturbed camera's image of that point replaces it.
pub fn inject_ground(truth: &SynthTruth, n: u32, fa: &mut FrameAnn, injection: &Injection) {
    if injection.k1.is_none() && injection.nodal_m.is_none() {
        return;
    }
    let Some(cam) = truth.camera(n) else { return };
    let inj = injection.camera(cam);
    let mv = |p: &mut Placed| {
        let Some(ray) = cam.pixel_ray(ImagePoint::new(p.u, p.v)) else {
            return;
        };
        if ray.direction.z >= -1e-12 {
            return;
        }
        let x = ray.at(-ray.origin.z / ray.direction.z);
        if let (Some(a), Some(b)) = (cam.project(x), inj.project(x)) {
            p.u += b.u - a.u;
            p.v += b.v - a.v;
        }
    };
    for s in &mut fa.spots {
        mv(&mut s.at);
    }
    for t in &mut fa.traces {
        for p in &mut t.samples {
            mv(p);
        }
    }
}
