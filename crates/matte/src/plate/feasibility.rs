//! Competing clean-subset feasibility, not another robust point estimate.
//!
//! Observation-residual certification and conservative plate-colour prediction
//! bounds. Output confidence is propagated by the checked-fit caller.
//!
//! The search domain is the D-055 lighting family: one gain shared by all
//! three channels, a pivot per channel and a bounded shift about it.
use super::{MIN_PATCHES, NOISE_FLOOR_CODES, NORMAL_MAD, Summary};
use crate::plate::{Correction, FAMILY_GAIN, FAMILY_PIVOT, FAMILY_SHIFT};

const MAX_SUBSETS: usize = 65_536;

#[cfg(test)]
#[path = "feasibility_tests.rs"]
mod tests;

pub(super) enum Decision {
    Clear,
    Conflict(Correction),
    Exhausted,
}

/// Intersect a closed gain interval with a*g <= b. Round outwards so a
/// boundary explanation is not lost to f64 arithmetic. A conservative false
/// conflict costs availability; a false infeasibility would cost safety.
fn constrain(gain: &mut [f64; 2], a: f64, b: f64) -> bool {
    let outward = 64.0 * f64::EPSILON * (1.0 + a.abs() + b.abs());
    let b = b + outward;
    if a > 0.0 {
        gain[1] = gain[1].min(b / a);
    } else if a < 0.0 {
        gain[0] = gain[0].max(b / a);
    } else if b < 0.0 {
        return false;
    }
    gain[0] <= gain[1]
}

/// The shared-gain interval over which exactly these four patch identities
/// have an in-family explanation in all three channels at once, or `None`.
/// For one channel and gain g, patch i admits shifts
/// `[y_i - b_i - g x_i, y_i + b_i - g x_i]` (x, y about the pivot), and the
/// family admits `[-sigma, sigma]`; every lower end <= every upper end is
/// necessary and sufficient for a common shift. Each is linear in g.
fn joint_gain(summaries: &[Summary], subset: [usize; MIN_PATCHES]) -> Option<[f64; 2]> {
    let mut gain = FAMILY_GAIN;
    for ch in 0..3 {
        let (pivot, sigma) = (FAMILY_PIVOT[ch], FAMILY_SHIFT[ch]);
        for i in subset {
            let a = &summaries[i];
            let budget_a = NOISE_FLOOR_CODES + NORMAL_MAD * a.mad[ch];
            let (xa, ya) = (a.p[ch] - pivot, a.f[ch] - pivot);
            // lower_i(g) <= +sigma and -sigma <= upper_i(g).
            if !constrain(&mut gain, -xa, sigma - ya + budget_a)
                || !constrain(&mut gain, xa, ya + budget_a + sigma)
            {
                return None;
            }
            for j in subset {
                let b = &summaries[j];
                let budget_b = NOISE_FLOOR_CODES + NORMAL_MAD * b.mad[ch];
                // lower_i(g) <= upper_j(g), including equality. The pivot
                // cancels between two patches of one channel.
                if !constrain(
                    &mut gain,
                    b.p[ch] - a.p[ch],
                    b.f[ch] + budget_b - a.f[ch] + budget_a,
                ) {
                    return None;
                }
            }
        }
    }
    Some(gain)
}

/// One in-family correction explaining exactly these four patch identities.
/// Diagnostic witness only; it is NEVER used as the applied correction.
fn witness(summaries: &[Summary], subset: [usize; MIN_PATCHES]) -> Option<Correction> {
    let gain = joint_gain(summaries, subset)?;
    let g = (gain[0] + gain[1]) * 0.5;
    let mut correction = Correction::IDENTITY;
    for ch in 0..3 {
        let (pivot, sigma) = (FAMILY_PIVOT[ch], FAMILY_SHIFT[ch]);
        let mut shift = [-sigma, sigma];
        for i in subset {
            let s = &summaries[i];
            let budget = NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch];
            let (x, y) = (s.p[ch] - pivot, s.f[ch] - pivot);
            shift[0] = shift[0].max(y - budget - g * x);
            shift[1] = shift[1].min(y + budget - g * x);
        }
        // The outward-rounded gain constraints may meet at a numerically
        // touching shift boundary. Still return a conservative witness.
        correction.gain[ch] = g as f32;
        correction.offset[ch] = (pivot * (1.0 - g) + (shift[0] + shift[1]) * 0.5) as f32;
    }
    Some(correction)
}

pub(super) fn competing(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
) -> Decision {
    let indices: Vec<_> = admitted
        .iter()
        .enumerate()
        .filter_map(|(i, admitted)| admitted.then_some(i))
        .collect();
    let violated: Vec<_> = summaries
        .iter()
        .map(|s| {
            (0..3).any(|ch| {
                (s.f[ch]
                    - (f64::from(candidate.gain[ch]) * s.p[ch] + f64::from(candidate.offset[ch])))
                .abs()
                    > NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch]
            })
        })
        .collect();
    let n = indices.len();
    let mut examined = 0;
    for a in 0..n {
        for b in a + 1..n {
            for c in b + 1..n {
                for d in c + 1..n {
                    if examined == MAX_SUBSETS {
                        return Decision::Exhausted;
                    }
                    examined += 1;
                    let subset = [indices[a], indices[b], indices[c], indices[d]];
                    if !subset.iter().any(|i| violated[*i]) {
                        continue;
                    }
                    if let Some(alternative) = witness(summaries, subset) {
                        return Decision::Conflict(alternative);
                    }
                }
            }
        }
    }
    Decision::Clear
}

/// The shifts this subset admits in one channel at ONE shared gain `g`:
/// `[max(-sigma, max_i lower_i(g)), min(sigma, min_i upper_i(g))]`, rounded
/// outwards. At an outward-rounded end of the joint gain interval the two
/// envelopes may touch or cross by roundoff; both are then covered.
fn shift_interval(
    summaries: &[Summary],
    subset: [usize; MIN_PATCHES],
    ch: usize,
    g: f64,
) -> [f64; 2] {
    let (pivot, sigma) = (FAMILY_PIVOT[ch], FAMILY_SHIFT[ch]);
    let (mut lo, mut hi) = (-sigma, sigma);
    let mut scale = sigma;
    for i in subset {
        let s = &summaries[i];
        let budget = NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch];
        let (x, y) = (s.p[ch] - pivot, s.f[ch] - pivot);
        lo = lo.max(y - budget - g * x);
        hi = hi.min(y + budget - g * x);
        scale = scale.max(y.abs() + budget + (g * x).abs());
    }
    let margin = 256.0 * f64::EPSILON * (1.0 + scale);
    [lo.min(hi) - margin, hi.max(lo) + margin]
}

/// The shared gains at which one explanation's weighted plate-range distance
/// can peak: the ends of the subset's joint gain interval plus every point
/// inside it where some channel's lower or upper shift envelope changes its
/// active line (a superset: every pairwise crossing of the envelope's lines,
/// the shift bound included).
///
/// Why this is exact: between consecutive candidates both envelopes of every
/// channel are linear in g, so each (plate corner, envelope) difference is
/// linear in g, a channel's largest |difference| is a maximum of absolute
/// linear functions (convex, non-negative), its square is convex, and the
/// weighted sum of squares is convex. A convex function on an interval peaks
/// at an end.
fn candidate_gains(
    summaries: &[Summary],
    subset: [usize; MIN_PATCHES],
    gain: [f64; 2],
) -> Vec<f64> {
    let mut gains = vec![gain[0], gain[1]];
    for ch in 0..3 {
        let (pivot, sigma) = (FAMILY_PIVOT[ch], FAMILY_SHIFT[ch]);
        for side in [-1.0, 1.0] {
            // Envelope lines c - g x: the shift bound, then one per patch.
            let mut lines = vec![(side * sigma, 0.0)];
            for i in subset {
                let s = &summaries[i];
                let budget = NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch];
                lines.push((s.f[ch] - pivot + side * budget, s.p[ch] - pivot));
            }
            for (k, a) in lines.iter().enumerate() {
                for b in &lines[k + 1..] {
                    if a.1 != b.1 {
                        let g = (a.0 - b.0) / (a.1 - b.1);
                        if g > gain[0] && g < gain[1] {
                            gains.push(g);
                        }
                    }
                }
            }
        }
    }
    gains
}

/// Absolute allowance (codes) for evaluating the distance at a computed
/// rather than exact envelope breakpoint. The distance is Lipschitz in g with
/// a constant below 4096 codes per unit gain, and a crossing's computed gain
/// is off by about `eps * |c| / |dx|`; for nearly parallel lines (small dx)
/// the envelope instead differs from either line by at most `|dx|` times the
/// interval width. The worse of the two is below 1e-4 codes for 10-bit
/// inputs; 1e-3 codes leaves a factor of ten and is invisible next to `d_lo`.
const BREAKPOINT_ALLOWANCE_CODES: f64 = 1e-3;

/// One explanation (subset, shared g) against the proposal, per channel:
/// `difference(v) = slope * v + mid +/- half` over the shift interval, so the
/// largest |difference| at plate value v is `|slope * v + mid| + half`.
/// `slack` covers floating-point evaluation, the computed-breakpoint
/// allowance and the support's per-vertex margin (times |slope|).
struct Explanation {
    slope: [f64; 3],
    mid: [f64; 3],
    half: [f64; 3],
    slack: [f64; 3],
}
impl Explanation {
    fn new(
        summaries: &[Summary],
        subset: [usize; MIN_PATCHES],
        g: f64,
        candidate: Correction,
        margin: f64,
    ) -> Self {
        let mut e = Self {
            slope: [0.0; 3],
            mid: [0.0; 3],
            half: [0.0; 3],
            slack: [0.0; 3],
        };
        for ch in 0..3 {
            let pivot = FAMILY_PIVOT[ch];
            let [lo, hi] = shift_interval(summaries, subset, ch, g);
            let (gp, op) = (
                f64::from(candidate.gain[ch]),
                f64::from(candidate.offset[ch]),
            );
            e.slope[ch] = g - gp;
            e.mid[ch] = pivot * (1.0 - g) + (lo + hi) * 0.5 - op;
            e.half[ch] = (hi - lo) * 0.5;
            // |values| stay below a few thousand codes; 512 ulps of 4096 is
            // under 1e-9 codes, so 1e-6 is a generous evaluation allowance.
            e.slack[ch] = 1e-6 + BREAKPOINT_ALLOWANCE_CODES + margin * e.slope[ch].abs();
        }
        e
    }
    fn channel(&self, ch: usize, value: f64) -> f64 {
        (self.slope[ch] * value + self.mid[ch]).abs() + self.half[ch] + self.slack[ch]
    }
    fn distance(&self, colour: [f64; 3], w_c: f64) -> f64 {
        let e: [f64; 3] = std::array::from_fn(|ch| self.channel(ch, colour[ch]));
        (e[0].powi(2) + (w_c * e[1]).powi(2) + (w_c * e[2]).powi(2)).sqrt()
    }
}

/// Offline diagnostic (R15 review F1's "actual colour support" alternative;
/// not a decision): bounds on the plate-range distance if the check covered
/// only the drawn plate's actual colours instead of its per-channel box.
/// Returns `(lower, upper)`:
/// - `upper` takes, per channel and plate value, the worst |difference| over
///   every explanation, then the worst colour of that per-channel envelope.
///   It is sound (never below the joint support distance): it lets channels
///   pick different explanations, and it reads the envelope on a grid of
///   `SUPPORT_GRID_CODES` (each explanation's per-channel |difference| is a
///   maximum of absolute linear functions of the plate value, hence convex,
///   and so is the envelope: inside a grid cell it never exceeds the larger
///   end).
/// - `lower` is the exact joint distance (one explanation, all channels) at
///   the `probe` colours ranking highest under `upper`.
pub(super) fn support_bounds(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
    colours: &[[f64; 3]],
    w_c: f64,
    probe: usize,
) -> Option<(f64, f64)> {
    const SUPPORT_GRID_CODES: usize = 4;
    const NODES: usize = 1024 / SUPPORT_GRID_CODES + 1;
    let indices: Vec<_> = admitted
        .iter()
        .enumerate()
        .filter_map(|(i, a)| a.then_some(i))
        .collect();
    let n = indices.len();
    if colours.is_empty() || n < MIN_PATCHES {
        return None;
    }
    // Calls `visit(g, shifts)` for every explanation the decision examines.
    let each = |visit: &mut dyn FnMut(f64, &[[f64; 2]; 3])| -> usize {
        let mut count = 0;
        let mut examined = 0;
        for a in 0..n {
            for b in a + 1..n {
                for c in b + 1..n {
                    for d in c + 1..n {
                        if examined == MAX_SUBSETS {
                            return usize::MAX;
                        }
                        examined += 1;
                        let subset = [indices[a], indices[b], indices[c], indices[d]];
                        let Some(gain) = joint_gain(summaries, subset) else {
                            continue;
                        };
                        for g in candidate_gains(summaries, subset, gain) {
                            let shifts: [[f64; 2]; 3] =
                                std::array::from_fn(|ch| shift_interval(summaries, subset, ch, g));
                            visit(g, &shifts);
                            count += 1;
                        }
                    }
                }
            }
        }
        count
    };
    let worst = |ch: usize, g: f64, shifts: &[f64; 2], value: f64| -> f64 {
        let proposed = f64::from(candidate.gain[ch]) * value + f64::from(candidate.offset[ch]);
        shifts
            .iter()
            .map(|shift| {
                let other = FAMILY_PIVOT[ch] + g * (value - FAMILY_PIVOT[ch]) + shift;
                (other - proposed).abs() + BREAKPOINT_ALLOWANCE_CODES
            })
            .fold(0.0, f64::max)
    };
    let mut envelope = [[0.0_f64; NODES]; 3];
    let count = each(&mut |g, shifts| {
        for (ch, nodes) in envelope.iter_mut().enumerate() {
            for (k, node) in nodes.iter_mut().enumerate() {
                let value = (k * SUPPORT_GRID_CODES) as f64;
                *node = node.max(worst(ch, g, &shifts[ch], value));
            }
        }
    });
    if count == 0 || count == usize::MAX {
        return None;
    }
    let bound = |ch: usize, value: f64| -> f64 {
        if !(0.0..=1024.0).contains(&value) {
            return f64::INFINITY;
        }
        let lo = (value / SUPPORT_GRID_CODES as f64).floor() as usize;
        let hi = ((value / SUPPORT_GRID_CODES as f64).ceil() as usize).min(NODES - 1);
        envelope[ch][lo].max(envelope[ch][hi])
    };
    let weights = [1.0, w_c, w_c];
    let combine = |e: [f64; 3]| -> f64 {
        e.iter()
            .zip(weights)
            .map(|(v, w)| (w * v).powi(2))
            .sum::<f64>()
            .sqrt()
    };
    let mut ranked: Vec<(f64, usize)> = colours
        .iter()
        .enumerate()
        .map(|(i, colour)| {
            let e: [f64; 3] = std::array::from_fn(|ch| bound(ch, colour[ch]));
            (combine(e), i)
        })
        .collect();
    ranked.sort_by(|a, b| b.0.total_cmp(&a.0));
    let upper = ranked[0].0;
    let probes: Vec<[f64; 3]> = ranked
        .iter()
        .take(probe.max(1))
        .map(|(_, i)| colours[*i])
        .collect();
    let mut lower = 0.0_f64;
    each(&mut |g, shifts| {
        for colour in &probes {
            let e: [f64; 3] = std::array::from_fn(|ch| worst(ch, g, &shifts[ch], colour[ch]));
            lower = lower.max(combine(e));
        }
    });
    Some((lower, upper))
}

#[cfg(test)]
pub(super) fn prediction_reason(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
    ranges: [[f64; 2]; 3],
    params: &crate::plate::DifferenceParams,
) -> &'static str {
    prediction(summaries, admitted, candidate, ranges, params).reason
}

/// The plate-range decision plus how far in-family explanations spread from
/// the proposal.
pub(super) struct Prediction {
    pub reason: &'static str,
    /// Diagnostic only, never compared with `d_lo`: per channel, the largest
    /// |explanation - proposal| over the colours, every shared gain and every
    /// admitted four-patch subset examined. Different channels' maxima may
    /// come from different explanations.
    pub spread: [f64; 3],
    /// The weighted distance compared with `d_lo`: the largest over single
    /// explanations (one subset, one g, its shifts) and over the colours of
    /// the weighted distance (R15 review F1; R16 decision 1).
    pub distance: f64,
}

/// The same check over a per-channel colour box: its eight corners, no
/// margin. Kept for diagnostics (the R15/R16 box decision) and box fixtures.
pub(super) fn prediction(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
    ranges: [[f64; 2]; 3],
    params: &crate::plate::DifferenceParams,
) -> Prediction {
    if ranges
        .iter()
        .any(|r| r.iter().any(|v| !v.is_finite()) || r[0] > r[1])
    {
        return Prediction::UNBOUNDED;
    }
    let corners: Vec<[f64; 3]> = (0..8)
        .map(|k| std::array::from_fn(|ch| ranges[ch][(k >> ch) & 1]))
        .collect();
    prediction_over(summaries, admitted, candidate, &corners, 0.0, params)
}

impl Prediction {
    const UNBOUNDED: Self = Self {
        reason: "unbounded_plate_prediction",
        spread: [f64::INFINITY; 3],
        distance: f64::INFINITY,
    };
}

/// The plate-range decision over a colour point set (the plate's colour
/// support, R16 decision 1), each point standing for a cube of half-width
/// `margin` codes per channel.
///
/// Exact for the point set: for one explanation the weighted distance is a
/// norm of an affine function of the colour, so a box bound over the set's
/// per-channel range is an upper bound, and the exact maximum is taken over
/// the points only when that bound could raise the running maximum. Per
/// channel the |difference| depends on that channel's value alone and is
/// convex, so the spread over the set's range ends is the set's spread (the
/// range ends are attained by points of the set).
///
/// Every subset within the work bound is examined so the reported spread and
/// distance are complete. A work-bound refusal only wins when no range
/// refusal was found first, as before.
pub(super) fn prediction_over(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
    colours: &[[f64; 3]],
    margin: f64,
    params: &crate::plate::DifferenceParams,
) -> Prediction {
    if colours.is_empty()
        || !margin.is_finite()
        || margin < 0.0
        || colours.iter().any(|c| c.iter().any(|v| !v.is_finite()))
    {
        return Prediction::UNBOUNDED;
    }
    let mut bounds = [[f64::INFINITY, f64::NEG_INFINITY]; 3];
    for colour in colours {
        for ch in 0..3 {
            bounds[ch][0] = bounds[ch][0].min(colour[ch]);
            bounds[ch][1] = bounds[ch][1].max(colour[ch]);
        }
    }
    let w_c = f64::from(params.w_c);
    let mut reason = "";
    let indices: Vec<_> = admitted
        .iter()
        .enumerate()
        .filter_map(|(i, a)| a.then_some(i))
        .collect();
    let n = indices.len();
    let mut examined = 0;
    let mut spread = [0.0_f64; 3];
    let mut distance = 0.0_f64;
    'subsets: for a in 0..n {
        for b in a + 1..n {
            for c in b + 1..n {
                for d in c + 1..n {
                    if examined == MAX_SUBSETS {
                        if reason.is_empty() {
                            reason = "feasibility_budget_exhausted";
                        }
                        break 'subsets;
                    }
                    examined += 1;
                    let subset = [indices[a], indices[b], indices[c], indices[d]];
                    // All three channels must admit the very same clean subset
                    // at one shared gain.
                    let Some(gain) = joint_gain(summaries, subset) else {
                        continue;
                    };
                    for g in candidate_gains(summaries, subset, gain) {
                        let e = Explanation::new(summaries, subset, g, candidate, margin);
                        let channel: [f64; 3] = std::array::from_fn(|ch| {
                            e.channel(ch, bounds[ch][0])
                                .max(e.channel(ch, bounds[ch][1]))
                        });
                        let upper = (channel[0].powi(2)
                            + (w_c * channel[1]).powi(2)
                            + (w_c * channel[2]).powi(2))
                        .sqrt();
                        if !upper.is_finite() {
                            // f64::max would drop a NaN; refuse instead.
                            return Prediction::UNBOUNDED;
                        }
                        for (worst, value) in spread.iter_mut().zip(channel) {
                            *worst = worst.max(value);
                        }
                        if upper <= distance {
                            continue;
                        }
                        for colour in colours {
                            distance = distance.max(e.distance(*colour, w_c));
                        }
                    }
                    if distance > f64::from(params.d_lo) && reason.is_empty() {
                        reason = "unbounded_plate_prediction";
                    }
                }
            }
        }
    }
    Prediction {
        reason,
        spread,
        distance,
    }
}

/// Weighted distance between two corrections over a colour point set
/// (diagnostic): the largest over the points.
pub(super) fn correction_distance_over(
    a: Correction,
    b: Correction,
    colours: &[[f64; 3]],
    w_c: f64,
) -> f64 {
    colours
        .iter()
        .map(|v| {
            let e: [f64; 3] = std::array::from_fn(|ch| {
                ((f64::from(a.gain[ch]) - f64::from(b.gain[ch])) * v[ch] + f64::from(a.offset[ch])
                    - f64::from(b.offset[ch]))
                .abs()
            });
            (e[0].powi(2) + (w_c * e[1]).powi(2) + (w_c * e[2]).powi(2)).sqrt()
        })
        .fold(0.0, f64::max)
}

/// Offline mechanism of a plate-range refusal (R24, rayleigh's R23 item 1):
/// for every admitted four-patch subset with a joint in-family explanation,
/// the explanation and support colour where that subset's weighted distance
/// from the proposal peaks, with its per-channel terms. Mirrors
/// `prediction_over` (same subsets in the same order, same work bound, same
/// candidate gains, same margin) but evaluates every colour without the
/// pruning, so the largest entry equals the decision's distance. Never read
/// by a decision.
pub(super) fn subset_distances(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
    colours: &[[f64; 3]],
    margin: f64,
    w_c: f64,
) -> Vec<crate::plate::SubsetDistanceDiagnostic> {
    let indices: Vec<_> = admitted
        .iter()
        .enumerate()
        .filter_map(|(i, a)| a.then_some(i))
        .collect();
    let n = indices.len();
    let mut out = Vec::new();
    let mut examined = 0;
    for a in 0..n {
        for b in a + 1..n {
            for c in b + 1..n {
                for d in c + 1..n {
                    if examined == MAX_SUBSETS {
                        return out;
                    }
                    examined += 1;
                    let subset = [indices[a], indices[b], indices[c], indices[d]];
                    let Some(gain) = joint_gain(summaries, subset) else {
                        continue;
                    };
                    let mut best = crate::plate::SubsetDistanceDiagnostic {
                        patch_indices: subset,
                        gain_interval: gain,
                        ..Default::default()
                    };
                    for g in candidate_gains(summaries, subset, gain) {
                        let e = Explanation::new(summaries, subset, g, candidate, margin);
                        for colour in colours {
                            let distance = e.distance(*colour, w_c);
                            if distance > best.distance {
                                best.distance = distance;
                                best.gain = g;
                                best.colour = *colour;
                                best.channel_codes =
                                    std::array::from_fn(|ch| e.channel(ch, colour[ch]));
                                best.slope = e.slope;
                                best.half_width_codes = e.half;
                            }
                        }
                    }
                    out.push(best);
                }
            }
        }
    }
    out
}
