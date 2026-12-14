//! Fit-absorption-aware variance moments (D-049).
//!
//! Write Q = A^-1 and P = Z D^-1 Z^T. M = I - U Q U^T is symmetric,
//! but NOT generally idempotent because A includes the radial priors.
//! For e with covariance w I + b Z Z^T and r = M e,
//! E[r^T T r] = w tr(T M^2) + b tr(Z^T M T M Z).
//! Taking T = I and T = P gives q1 and q2 respectively. Expanding
//! M^2 = I - 2 U Q U^T + U Q B Q U^T yields the dispatched coefficients;
//! Z^T M Z = W gives the last coefficient tr(D^-1 W^2).
//!
//! We evaluate the same traces without any N x N or G x G matrix. With
//! K = S S^T, L = S D^-1 S^T, F = Q B, T = Q K and V = Q L, cyclicity gives
//! a11 = N - 2 tr(F) + tr(F F), a12 = N - 2 tr(T) + tr(F T),
//! a21 = G - 2 tr(V) + tr(F V), a22 = N - 2 tr(T) + tr(T V).
//! In particular, tr(D^-1 W^2) = N - 2 tr(Q K) + tr(Q K Q L).
//! There is no additional N/(N-p) scaling. A dense non-idempotent-M control
//! and a 200-seed absorbed-cluster experiment check these reductions.

use super::super::super::{CalError, ErrorModel};

fn outer_add(a: &mut [Vec<f64>], row: &[f64], weight: f64) {
    for (i, &x) in row.iter().enumerate().filter(|(_, x)| **x != 0.0) {
        for (k, &y) in row.iter().enumerate().filter(|(_, y)| **y != 0.0) {
            a[i][k] += weight * x * y;
        }
    }
}

fn multiply(a: &[Vec<f64>], b: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let p = a.len();
    let mut result = vec![vec![0.0; p]; p];
    for (row, out) in a.iter().zip(&mut result) {
        for (&x, b_row) in row.iter().zip(b) {
            for (v, &y) in out.iter_mut().zip(b_row) {
                *v += x * y;
            }
        }
    }
    result
}

fn trace(a: &[Vec<f64>]) -> f64 {
    a.iter().enumerate().map(|(i, row)| row[i]).sum()
}

fn trace_product(a: &[Vec<f64>], b: &[Vec<f64>]) -> f64 {
    a.iter()
        .enumerate()
        .map(|(i, row)| {
            row.iter()
                .enumerate()
                .map(|(k, &v)| v * b[k][i])
                .sum::<f64>()
        })
        .sum()
}

pub(super) fn coefficients(
    j: &[Vec<f64>],
    inverse: &[Vec<f64>],
    clusters: &[Vec<usize>],
) -> [[f64; 2]; 2] {
    let p = inverse.len();
    let mut b = vec![vec![0.0; p]; p];
    for row in j {
        outer_add(&mut b, row, 1.0);
    }
    let mut k = vec![vec![0.0; p]; p];
    let mut l = vec![vec![0.0; p]; p];
    for cluster in clusters {
        let mut s = vec![0.0; p];
        for &row in cluster {
            for (sum, &v) in s.iter_mut().zip(&j[row]) {
                *sum += v;
            }
        }
        outer_add(&mut k, &s, 1.0);
        outer_add(&mut l, &s, 1.0 / cluster.len() as f64);
    }
    let f = multiply(inverse, &b);
    let t = multiply(inverse, &k);
    let v = multiply(inverse, &l);
    let n = j.len() as f64;
    let g = clusters.len() as f64;
    [
        [
            n - 2.0 * trace(&f) + trace_product(&f, &f),
            n - 2.0 * trace(&t) + trace_product(&f, &t),
        ],
        [
            g - 2.0 * trace(&v) + trace_product(&f, &v),
            n - 2.0 * trace(&t) + trace_product(&t, &v),
        ],
    ]
}

fn solve(a: [[f64; 2]; 2], q1: f64, q2: f64) -> Option<(f64, f64)> {
    let [[a11, a12], [a21, a22]] = a;
    let determinant = a11 * a22 - a12 * a21;
    let scale = (a11 * a22).abs().max((a12 * a21).abs());
    if !determinant.is_finite() || determinant.abs() <= 1e-12 * scale.max(f64::MIN_POSITIVE) {
        return None;
    }
    let mut within = (q1 * a22 - q2 * a12) / determinant;
    let mut between = (a11 * q2 - a21 * q1) / determinant;
    if between < 0.0 {
        between = 0.0;
        within = q1 / a11;
    }
    (within.is_finite() && within > 0.0 && between.is_finite()).then_some((within, between))
}

pub(super) fn components(
    r: &[f64],
    clusters: &[Vec<usize>],
    j: &[Vec<f64>],
    inverse: &[Vec<f64>],
    floor_px: f64,
) -> Result<ErrorModel, CalError> {
    let n = r.len();
    let p = inverse.len();
    let g = clusters.len();
    if n <= p || g == 0 || !floor_px.is_finite() || floor_px < 0.0 {
        return Err(CalError::NoConvergence {
            detail: "error model needs observation degrees of freedom, clusters and a finite nonnegative bias floor".into(),
        });
    }
    let q1 = r.iter().map(|v| v * v).sum::<f64>();
    let q2 = clusters
        .iter()
        .map(|c| c.iter().map(|&i| r[i]).sum::<f64>().powi(2) / c.len() as f64)
        .sum();
    let fitted = if g >= 2 {
        solve(coefficients(j, inverse, clusters), q1, q2)
    } else {
        None
    };
    let (within, between) = fitted.unwrap_or((q1 / (n - p) as f64, 0.0));
    if !within.is_finite() || !between.is_finite() {
        return Err(CalError::NoConvergence {
            detail: "non-finite fitted observation error components".into(),
        });
    }
    let between_estimated_px = between.sqrt();
    Ok(ErrorModel {
        within_px: within.sqrt(),
        between_estimated_px,
        between_px: between_estimated_px.max(floor_px),
        clusters: g,
    })
}
