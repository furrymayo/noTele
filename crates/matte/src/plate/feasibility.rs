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

/// Linear constraints a*gain + b*shift <= c, rounded outwards, for one
/// channel over the joint (all-channel) gain interval. A bounded nonempty
/// intersection has vertices, including degenerate boundaries.
fn vertices(
    summaries: &[Summary],
    subset: [usize; 4],
    ch: usize,
    gain: [f64; 2],
) -> Option<Vec<[f64; 2]>> {
    let (pivot, sigma) = (FAMILY_PIVOT[ch], FAMILY_SHIFT[ch]);
    let mut planes = vec![
        [1.0, 0.0, gain[1]],
        [-1.0, 0.0, -gain[0]],
        [0.0, 1.0, sigma],
        [0.0, -1.0, sigma],
    ];
    for i in subset {
        let s = summaries[i];
        let budget = NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch];
        let (x, y) = (s.p[ch] - pivot, s.f[ch] - pivot);
        planes.extend([[x, 1.0, y + budget], [-x, -1.0, -y + budget]]);
    }
    for plane in &mut planes {
        let margin = 256.0 * f64::EPSILON * (1.0 + plane[0].abs() + plane[2].abs());
        plane[2] += margin;
    }
    let mut result = Vec::new();
    for (i, a) in planes.iter().enumerate() {
        for b in &planes[i + 1..] {
            let determinant = a[0] * b[1] - b[0] * a[1];
            if determinant == 0.0 {
                continue;
            }
            let point = [
                (a[2] * b[1] - b[2] * a[1]) / determinant,
                (a[0] * b[2] - b[0] * a[2]) / determinant,
            ];
            if point.iter().any(|v| !v.is_finite()) {
                return None;
            }
            if planes.iter().all(|p| {
                let roundoff = 256.0
                    * f64::EPSILON
                    * (1.0 + (p[0] * point[0]).abs() + (p[1] * point[1]).abs() + p[2].abs());
                p[0] * point[0] + p[1] * point[1] <= p[2] + roundoff
            }) {
                result.push(point);
            }
        }
    }
    (!result.is_empty()).then_some(result)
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
/// the proposal (diagnostic: which channel drives a refusal).
pub(super) struct Prediction {
    pub reason: &'static str,
    /// Per channel, the largest |explanation - proposal| over the drawn
    /// plate's range and every admitted four-patch subset examined.
    pub spread: [f64; 3],
    /// The weighted distance compared with `d_lo`.
    pub distance: f64,
}

/// Decision identical to stopping at the first refusal (the per-channel
/// maxima only grow), but every subset within the work bound is examined so
/// the reported spread is complete. A work-bound refusal only wins when no
/// range refusal was found first, as before.
pub(super) fn prediction(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
    ranges: [[f64; 2]; 3],
    params: &crate::plate::DifferenceParams,
) -> Prediction {
    let unbounded = Prediction {
        reason: "unbounded_plate_prediction",
        spread: [f64::INFINITY; 3],
        distance: f64::INFINITY,
    };
    if ranges
        .iter()
        .any(|r| r.iter().any(|v| !v.is_finite()) || r[0] > r[1])
    {
        return unbounded;
    }
    let mut reason = "";
    let indices: Vec<_> = admitted
        .iter()
        .enumerate()
        .filter_map(|(i, a)| a.then_some(i))
        .collect();
    let n = indices.len();
    let mut examined = 0;
    let mut uncertainty = [0.0_f64; 3];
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
                    for ch in 0..3 {
                        let Some(points) = vertices(summaries, subset, ch, gain) else {
                            return unbounded;
                        };
                        let pivot = FAMILY_PIVOT[ch];
                        for point in points {
                            for value in ranges[ch] {
                                let proposed = f64::from(candidate.gain[ch]) * value
                                    + f64::from(candidate.offset[ch]);
                                let other = pivot + point[0] * (value - pivot) + point[1];
                                let difference = (other - proposed).abs();
                                if !difference.is_finite() {
                                    return unbounded;
                                }
                                // Account for evaluating a linear extremum in floating point.
                                let rounding =
                                    512.0 * f64::EPSILON * (1.0 + other.abs() + proposed.abs());
                                uncertainty[ch] = uncertainty[ch].max(difference + rounding);
                            }
                        }
                    }
                    let distance = (uncertainty[0].powi(2)
                        + (f64::from(params.w_c) * uncertainty[1]).powi(2)
                        + (f64::from(params.w_c) * uncertainty[2]).powi(2))
                    .sqrt();
                    if !distance.is_finite() {
                        return unbounded;
                    }
                    if distance > f64::from(params.d_lo) && reason.is_empty() {
                        reason = "unbounded_plate_prediction";
                    }
                }
            }
        }
    }
    let distance = (uncertainty[0].powi(2)
        + (f64::from(params.w_c) * uncertainty[1]).powi(2)
        + (f64::from(params.w_c) * uncertainty[2]).powi(2))
    .sqrt();
    Prediction {
        reason,
        spread: uncertainty,
        distance,
    }
}
