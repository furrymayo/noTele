//! Linear absorption control, independent of the nonlinear calibration fixture.
use super::*;
use crate::conformance::SplitMix64;
use std::f64::consts::TAU;

#[test]
fn moment_traces_match_dense_residual_maker_with_priors() {
    let u = vec![
        vec![1.0, 0.0],
        vec![1.0, 1.0],
        vec![1.0, -1.0],
        vec![1.0, 2.0],
        vec![1.0, 0.5],
        vec![1.0, -0.5],
    ];
    let mut full = u.clone();
    full.extend([vec![0.2, -0.4], vec![0.0, 1.3]]);
    let inverse = lm::information_inverse(&full).unwrap();
    let clusters = vec![vec![0, 1], vec![2, 3, 4], vec![5]];
    let n = u.len();
    let m: Vec<Vec<f64>> = (0..n)
        .map(|i| {
            (0..n)
                .map(|k| {
                    f64::from(i == k)
                        - (0..2)
                            .map(|a| {
                                (0..2)
                                    .map(|b| u[i][a] * inverse[a][b] * u[k][b])
                                    .sum::<f64>()
                            })
                            .sum::<f64>()
                })
                .collect()
        })
        .collect();
    let a11 = m.iter().flatten().map(|v| v * v).sum::<f64>();
    let mut a12 = 0.0;
    let mut a21 = 0.0;
    let mut a22 = 0.0;
    for c in &clusters {
        let sums: Vec<_> = m
            .iter()
            .map(|row| c.iter().map(|&k| row[k]).sum::<f64>())
            .collect();
        let ss = sums.iter().map(|v| v * v).sum::<f64>();
        a12 += ss;
        a21 += ss / c.len() as f64;
        for d in &clusters {
            let w = c
                .iter()
                .map(|&i| d.iter().map(|&k| m[i][k]).sum::<f64>())
                .sum::<f64>();
            a22 += w * w / c.len() as f64;
        }
    }
    let dense = [[a11, a12], [a21, a22]];
    let reduced = moments::coefficients(&u, &inverse, &clusters);
    let mut error: f64 = 0.0;
    for i in 0..2 {
        for k in 0..2 {
            error = error.max((dense[i][k] - reduced[i][k]).abs());
        }
    }
    println!(
        "dense residual moments {dense:?}, reduced {reduced:?}, maximum coefficient error {error}"
    );
    assert!(error < 1e-12);
    // Priors make the residual maker non-idempotent: this control would
    // detect the tempting but incorrect N-p simplification of a11.
    assert!((a11 - (n - 2) as f64).abs() > 0.01);
}

#[test]
fn component_constraints_floor_and_degenerate_fallbacks() {
    let u = vec![vec![1.0]; 4];
    let inverse = lm::information_inverse(&u).unwrap();
    let clusters = vec![vec![0, 1], vec![2, 3]];
    let r = [-0.1, 0.1, -0.1, 0.1];
    // Negative between variance is constrained, then within = q1/a11.
    let constrained = moments::components(&r, &clusters, &u, &inverse, 0.05).unwrap();
    assert_eq!(constrained.between_estimated_px, 0.0);
    assert_eq!(constrained.between_px, 0.05);
    assert!((constrained.within_px.powi(2) - 0.04 / 3.0).abs() < 1e-12);
    let larger =
        moments::components(&[-0.4, -0.2, 0.2, 0.4], &clusters, &u, &inverse, 0.05).unwrap();
    assert!(larger.between_estimated_px > 0.05);
    assert_eq!(larger.between_px, larger.between_estimated_px);
    for clusters in [
        vec![vec![0, 1, 2, 3]],
        vec![vec![0], vec![1], vec![2], vec![3]],
    ] {
        let fallback = moments::components(&r, &clusters, &u, &inverse, 0.0).unwrap();
        assert_eq!(fallback.between_estimated_px, 0.0);
        assert_eq!(fallback.between_px, 0.0);
        assert!((fallback.within_px.powi(2) - 0.04 / 3.0).abs() < 1e-12);
    }
    // A zero independent component triggers the specified pooled fallback.
    let zero_within =
        moments::components(&[-0.3, -0.3, 0.3, 0.3], &clusters, &u, &inverse, 0.0).unwrap();
    assert_eq!(zero_within.between_estimated_px, 0.0);
    assert!((zero_within.within_px.powi(2) - 0.36 / 3.0).abs() < 1e-12);
    assert!(moments::components(&[0.0], &[vec![0]], &[vec![1.0]], &[vec![1.0]], 0.0).is_err());
}

fn normal(rng: &mut SplitMix64) -> f64 {
    (-2.0 * rng.unit().max(f64::MIN_POSITIVE).ln()).sqrt() * (TAU * rng.unit()).cos()
}

#[test]
fn exact_moments_recover_absorbed_cluster_variance() {
    // Each fitted column is constant over TWO complete clusters. Fitting
    // removes their common mean and absorbs half the cluster-effect variance.
    let groups = 40;
    let size = 6;
    let p = groups / 2;
    let clusters: Vec<Vec<usize>> = (0..groups)
        .map(|c| (c * size..(c + 1) * size).collect())
        .collect();
    let u: Vec<Vec<f64>> = (0..groups * size)
        .map(|row| {
            let mut values = vec![0.0; p];
            values[row / (2 * size)] = 1.0;
            values
        })
        .collect();
    let inverse = lm::information_inverse(&u).unwrap();
    let mut exact = [0.0; 2];
    let mut anova = [0.0; 2];
    for seed in 0..200 {
        let mut rng = SplitMix64::new(seed);
        let mut r = Vec::new();
        for _ in 0..groups {
            let bias = 0.3 * normal(&mut rng);
            for _ in 0..size {
                r.push(bias + 0.1 * normal(&mut rng));
            }
        }
        for pair in r.chunks_mut(2 * size) {
            let fitted = pair.iter().sum::<f64>() / pair.len() as f64;
            for value in pair {
                *value -= fitted;
            }
        }
        let estimate = moments::components(&r, &clusters, &u, &inverse, 0.0).unwrap();
        let old = components(&r, &clusters, p).unwrap();
        exact[0] += estimate.within_px.powi(2);
        exact[1] += estimate.between_px.powi(2);
        anova[0] += old.within_px.powi(2);
        anova[1] += old.between_px.powi(2);
    }
    for v in exact.iter_mut().chain(&mut anova) {
        *v /= 200.0;
    }
    println!(
        "200-seed absorption control: true variances within 0.01 between 0.09; exact {exact:?}; old one-way ANOVA {anova:?}; rows {}, free columns {}",
        u.len(),
        p
    );
    assert!((exact[0] / 0.01 - 1.0).abs() < 0.10);
    assert!((exact[1] / 0.09 - 1.0).abs() < 0.10);
    assert!(anova[1] < 0.8 * 0.09);
}
