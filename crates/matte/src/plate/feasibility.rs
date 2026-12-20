//! Competing clean-subset feasibility, not another robust point estimate.
//!
//! Observation-residual certification and conservative plate-colour prediction
//! bounds. Output confidence is propagated by the checked-fit caller.
use super::{MIN_PATCHES, NOISE_FLOOR_CODES, NORMAL_MAD, Summary};
use crate::plate::Correction;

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

/// Shared affine correction for exactly these four patch identities. Each
/// channel is independent, but a different subset per channel is forbidden.
fn witness(summaries: &[Summary], subset: [usize; MIN_PATCHES]) -> Option<Correction> {
    let mut correction = Correction::IDENTITY;
    for ch in 0..3 {
        let mut gain = [0.5, 2.0];
        for i in subset {
            let a = &summaries[i];
            let budget_a = NOISE_FLOOR_CODES + NORMAL_MAD * a.mad[ch];
            if ch != 0 {
                // lower_i(g) <= +24 and -24 <= upper_i(g).
                if !constrain(&mut gain, -a.p[ch], 24.0 - a.f[ch] + budget_a)
                    || !constrain(&mut gain, a.p[ch], a.f[ch] + budget_a + 24.0)
                {
                    return None;
                }
            }
            for j in subset {
                let b = &summaries[j];
                let budget_b = NOISE_FLOOR_CODES + NORMAL_MAD * b.mad[ch];
                // lower_i(g) <= upper_j(g), including equality. This is
                // necessary and sufficient for the offset intervals to meet.
                if !constrain(
                    &mut gain,
                    b.p[ch] - a.p[ch],
                    b.f[ch] + budget_b - a.f[ch] + budget_a,
                ) {
                    return None;
                }
            }
        }
        let g = (gain[0] + gain[1]) * 0.5;
        let mut offset = if ch == 0 {
            [f64::NEG_INFINITY, f64::INFINITY]
        } else {
            [-24.0, 24.0]
        };
        for i in subset {
            let s = &summaries[i];
            let budget = NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch];
            offset[0] = offset[0].max(s.f[ch] - budget - g * s.p[ch]);
            offset[1] = offset[1].min(s.f[ch] + budget - g * s.p[ch]);
        }
        // The outward-rounded gain constraints may meet at a numerically
        // touching offset boundary. Still return a conservative witness; it
        // is diagnostic only and is NEVER used as the applied correction.
        correction.gain[ch] = g as f32;
        correction.offset[ch] = ((offset[0] + offset[1]) * 0.5) as f32;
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

/// Linear constraints a*gain + b*offset <= c, rounded outwards. A bounded
/// nonempty strip intersection has vertices, including degenerate boundaries.
fn vertices(summaries: &[Summary], subset: [usize; 4], ch: usize) -> Option<Vec<[f64; 2]>> {
    let mut planes = vec![[1.0, 0.0, 2.0], [-1.0, 0.0, -0.5]];
    if ch != 0 {
        planes.extend([[0.0, 1.0, 24.0], [0.0, -1.0, 24.0]]);
    }
    for i in subset {
        let s = summaries[i];
        let budget = NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch];
        planes.extend([
            [s.p[ch], 1.0, s.f[ch] + budget],
            [-s.p[ch], -1.0, -s.f[ch] + budget],
        ]);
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

pub(super) fn prediction_reason(
    summaries: &[Summary],
    admitted: &[bool],
    candidate: Correction,
    ranges: [[f64; 2]; 3],
    params: &crate::plate::DifferenceParams,
) -> &'static str {
    if ranges
        .iter()
        .any(|r| r.iter().any(|v| !v.is_finite()) || r[0] > r[1])
    {
        return "unbounded_plate_prediction";
    }
    let indices: Vec<_> = admitted
        .iter()
        .enumerate()
        .filter_map(|(i, a)| a.then_some(i))
        .collect();
    let n = indices.len();
    let mut examined = 0;
    let mut uncertainty = [0.0_f64; 3];
    for a in 0..n {
        for b in a + 1..n {
            for c in b + 1..n {
                for d in c + 1..n {
                    if examined == MAX_SUBSETS {
                        return "feasibility_budget_exhausted";
                    }
                    examined += 1;
                    let subset = [indices[a], indices[b], indices[c], indices[d]];
                    // All three channels must admit the very same clean subset.
                    if witness(summaries, subset).is_none() {
                        continue;
                    }
                    for ch in 0..3 {
                        let Some(points) = vertices(summaries, subset, ch) else {
                            return "unbounded_plate_prediction";
                        };
                        for point in points {
                            for value in ranges[ch] {
                                let proposed = f64::from(candidate.gain[ch]) * value
                                    + f64::from(candidate.offset[ch]);
                                let other = point[0] * value + point[1];
                                let difference = (other - proposed).abs();
                                if !difference.is_finite() {
                                    return "unbounded_plate_prediction";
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
                    if !distance.is_finite() || distance > f64::from(params.d_lo) {
                        return "unbounded_plate_prediction";
                    }
                }
            }
        }
    }
    ""
}
