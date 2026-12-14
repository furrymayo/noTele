//! Dense, diagonally scaled Levenberg–Marquardt (M2-03).
//!
//! Central differences retain a fixed row shape for one solve. A problem may
//! reuse baseline rows not touched by `changed`; the numerical method does not
//! know about cameras. Zero difference steps fix parameters (the flat refit).

pub(super) trait Problem {
    fn residuals(&self, x: &[f64], changed: Option<usize>, baseline: &[f64]) -> Vec<f64>;

    /// Optional offline diagnostics; never changes the fitted problem.
    fn parameter_names(&self) -> Option<Vec<String>> {
        None
    }
}

fn trace_end(trace: bool, x: &[f64], j: &[Vec<f64>]) {
    if trace {
        eprintln!("CAL_END x={x:?}");
        for row in j {
            eprintln!("CAL_J {row:?}");
        }
    }
}

pub(super) struct Fit {
    pub x: Vec<f64>,
    pub residuals: Vec<f64>,
    /// Row-major, columns only for non-fixed parameters, in parameter order.
    pub jacobian: Vec<Vec<f64>>,
    pub iterations: u32,
}

pub(super) fn jacobian(
    problem: &impl Problem,
    x: &[f64],
    steps: &[f64],
    baseline: &[f64],
) -> Result<Vec<Vec<f64>>, String> {
    let columns = steps.iter().filter(|s| **s > 0.0).count();
    let mut j = vec![vec![0.0; columns]; baseline.len()];
    let mut trial = x.to_vec();
    let mut col = 0;
    for (k, &h) in steps.iter().enumerate() {
        if h == 0.0 {
            continue;
        }
        trial[k] = x[k] + h;
        let plus = problem.residuals(&trial, Some(k), baseline);
        trial[k] = x[k] - h;
        let minus = problem.residuals(&trial, Some(k), baseline);
        trial[k] = x[k];
        if plus.len() != baseline.len() || minus.len() != baseline.len() {
            return Err("residual shape changed during differentiation".into());
        }
        for (i, row) in j.iter_mut().enumerate() {
            let d = (plus[i] - minus[i]) / (2.0 * h);
            if !d.is_finite() {
                return Err("non-finite numeric derivative".into());
            }
            row[col] = d;
        }
        col += 1;
    }
    Ok(j)
}

fn normal(j: &[Vec<f64>], residuals: &[f64]) -> (Vec<Vec<f64>>, Vec<f64>) {
    let n = j.first().map_or(0, Vec::len);
    let mut h = vec![vec![0.0; n]; n];
    let mut g = vec![0.0; n];
    // Most rows touch a global block and just one local block. Do not spend
    // cubic work multiplying structural zeros of the dense Jacobian.
    let mut nonzero = Vec::with_capacity(n);
    for (row, &r) in j.iter().zip(residuals) {
        nonzero.clear();
        nonzero.extend(row.iter().enumerate().filter(|(_, v)| **v != 0.0));
        for (a, &(i, &v)) in nonzero.iter().enumerate() {
            g[i] += v * r;
            for &(k, &w) in &nonzero[..=a] {
                h[i][k] += v * w;
            }
        }
    }
    for i in 0..n {
        for k in 0..i {
            h[k][i] = h[i][k];
        }
    }
    (h, g)
}

fn cholesky(a: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let n = a.len();
    let mut l = vec![vec![0.0; n]; n];
    for i in 0..n {
        for k in 0..=i {
            let mut s = a[i][k];
            for j in 0..k {
                s -= l[i][j] * l[k][j];
            }
            if i == k {
                if !s.is_finite() || s <= 1e-15 {
                    return None;
                }
                l[i][k] = s.sqrt();
            } else {
                l[i][k] = s / l[k][k];
            }
        }
    }
    Some(l)
}

fn substitute(l: &[Vec<f64>], b: &[f64]) -> Vec<f64> {
    let n = b.len();
    let mut x = b.to_vec();
    for i in 0..n {
        for k in 0..i {
            x[i] -= l[i][k] * x[k];
        }
        x[i] /= l[i][i];
    }
    for i in (0..n).rev() {
        for k in i + 1..n {
            x[i] -= l[k][i] * x[k];
        }
        x[i] /= l[i][i];
    }
    x
}

/// Inverse information without damping or pseudo-observations. Scaling avoids
/// treating pixel, metre and angular columns as if they had the same units.
pub(super) fn information_inverse(j: &[Vec<f64>]) -> Option<Vec<Vec<f64>>> {
    let (mut h, _) = normal(j, &vec![0.0; j.len()]);
    let n = h.len();
    if n == 0 {
        return None;
    }
    let d: Vec<_> = (0..n).map(|i| h[i][i].sqrt()).collect();
    if d.iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return None;
    }
    for i in 0..n {
        for k in 0..n {
            h[i][k] /= d[i] * d[k];
        }
    }
    let l = cholesky(&h)?;
    let mut inverse = vec![vec![0.0; n]; n];
    for k in 0..n {
        let mut b = vec![0.0; n];
        b[k] = 1.0;
        let x = substitute(&l, &b);
        for i in 0..n {
            inverse[i][k] = x[i] / (d[i] * d[k]);
        }
    }
    Some(inverse)
}

pub(super) fn solve(problem: &impl Problem, mut x: Vec<f64>, steps: &[f64]) -> Result<Fit, String> {
    if x.len() != steps.len() || steps.iter().any(|s| !s.is_finite() || *s < 0.0) {
        return Err("invalid parameter difference steps".into());
    }
    let active: Vec<_> = (0..x.len()).filter(|&i| steps[i] > 0.0).collect();
    let names = problem.parameter_names();
    let trace = names.is_some();
    if let Some(names) = names {
        eprintln!("CAL_BEGIN names={names:?} active={active:?}");
    }
    let mut r = problem.residuals(&x, None, &[]);
    let cost = |r: &[f64]| r.iter().map(|v| v * v).sum::<f64>() * 0.5;
    let mut c = cost(&r);
    if !c.is_finite() || active.is_empty() {
        return Err("invalid initial residuals".into());
    }
    let mut j = jacobian(problem, &x, steps, &r)?;
    let mut damping: f64 = 1e-3;
    let mut nu = 2.0;
    let mut rebuild = true;
    let mut h = Vec::new();
    let mut g = Vec::new();
    let mut d = Vec::new();
    for iteration in 1..=200 {
        if rebuild {
            (h, g) = normal(&j, &r);
            d = (0..active.len())
                .map(|i| h[i][i].sqrt().max(1e-12))
                .collect::<Vec<_>>();
            rebuild = false;
        }
        let n = active.len();
        let mut a = h.clone();
        for i in 0..n {
            for k in 0..n {
                a[i][k] /= d[i] * d[k];
            }
            a[i][i] += damping;
        }
        let Some(l) = cholesky(&a) else {
            damping *= nu;
            nu *= 2.0;
            continue;
        };
        let b: Vec<_> = g.iter().zip(&d).map(|(g, d)| -g / d).collect();
        let z = substitute(&l, &b);
        let delta: Vec<_> = z.iter().zip(&d).map(|(z, d)| z / d).collect();
        // Marquardt units: ||D delta|| / max(1, ||D x||). Using
        // raw parameter units made a metre, a pixel and a radial coefficient
        // impose unrelated stopping accuracy on weakly observable directions.
        let norm = z.iter().map(|s| s * s).sum::<f64>().sqrt()
            / active
                .iter()
                .zip(&d)
                .map(|(&i, d)| (d * x[i]).powi(2))
                .sum::<f64>()
                .sqrt()
                .max(1.0);
        if trace {
            eprintln!("CAL_ITER {iteration} cost={c:?} step={norm:?} lambda={damping:?}");
        }
        if norm < 1e-10 {
            trace_end(trace, &x, &j);
            return Ok(Fit {
                x,
                residuals: r,
                jacobian: j,
                iterations: iteration,
            });
        }
        let mut trial = x.clone();
        for (i, &k) in active.iter().enumerate() {
            trial[k] += delta[i];
        }
        let tr = problem.residuals(&trial, None, &[]);
        if tr.len() != r.len() {
            return Err("residual shape changed during LM".into());
        }
        let tc = cost(&tr);
        let prediction = 0.5
            * z.iter()
                .zip(&b)
                .map(|(z, b)| z * (damping * z + b))
                .sum::<f64>();
        let reduction = c - tc;
        let gain = reduction / prediction;
        if trace {
            eprintln!("CAL_GAIN actual={reduction:?} predicted={prediction:?} gain={gain:?}");
        }
        // Moré's cost test needs BOTH actual and model-predicted relative
        // reduction to be small. Test it even when rounding prevents strict
        // improvement; a rejected trial must not need a fabricated cost drop.
        // In particular, small actual gain alone is not convergence when the
        // linear model still predicts a useful step.
        let cost_converged =
            reduction.abs() <= 1e-12 * c && prediction >= 0.0 && prediction <= 1e-12 * c;
        if gain > 0.0 && tc.is_finite() {
            x = trial;
            r = tr;
            c = tc;
            j = jacobian(problem, &x, steps, &r)?;
            if cost_converged {
                trace_end(trace, &x, &j);
                return Ok(Fit {
                    x,
                    residuals: r,
                    jacobian: j,
                    iterations: iteration,
                });
            }
            damping *= (1.0 - (2.0 * gain - 1.0).powi(3)).max(1.0 / 3.0);
            damping = damping.max(1e-15);
            nu = 2.0;
            rebuild = true;
        } else if cost_converged && tc.is_finite() {
            trace_end(trace, &x, &j);
            return Ok(Fit {
                x,
                residuals: r,
                jacobian: j,
                iterations: iteration,
            });
        } else {
            damping *= nu;
            nu *= 2.0;
            if !damping.is_finite() {
                return Err("LM damping overflow (no improving step)".into());
            }
        }
    }
    trace_end(trace, &x, &j);
    Err(format!(
        "LM exceeded 200 iterations; squared residual sum = {}",
        2.0 * c
    ))
}
