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
        for k in 1..25 {
            let t = f64::from(k) / 25.0;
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
) -> (Annotations, SimCounts) {
    let mut a = base;
    let mut counts = SimCounts::default();
    let mut rng = Rng(seed);
    let (w, h) = (f64::from(clip.width), f64::from(clip.height));
    let place = |rng: &mut Rng,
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
                counts.snap_failures.push(format!("frame {n}: {what}: {e}"));
                None
            }
        }
    };
    for (&n, img) in frames.iter().zip(lumas) {
        let matte = clip.synth_dir.as_deref().and_then(|d| read_matte(d, n));
        let (spots, traces) = plan_frame(truth, idx, n, matte.as_ref(), w, h);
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
