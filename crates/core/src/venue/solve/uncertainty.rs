//! Exchangeable marking errors and the joint estimate covariance (D-049).
//! Fit-absorption-aware moment derivation and implementation: `moments`.
mod moments;
use super::super::{CalError, CalInput, ErrorModel, FrameRole, Target, lm};
use super::joint::{Frame, Joint};
use std::collections::BTreeMap;

pub(super) struct Covariance {
    pub se: Vec<f64>,
    /// Free columns, in the same order as the numerical Jacobian.
    pub matrix: Vec<Vec<f64>>,
    pub model: ErrorModel,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ImageGroup<'a> {
    Locked(&'a str),
    Sweep(&'a str, usize),
    Moving(&'a str),
}

fn observation_clusters(input: &CalInput, frames: &[Frame], x: &[f64]) -> Vec<Vec<usize>> {
    let mut images: Vec<_> = frames
        .iter()
        .map(|f| {
            let source = &input.frames[f.source];
            match &source.role {
                FrameRole::Locked { shot } => ImageGroup::Locked(shot),
                _ => ImageGroup::Moving(&source.id),
            }
        })
        .collect();
    let mut sweeps: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (i, f) in frames.iter().enumerate() {
        if let FrameRole::Sweep { sweep } = &input.frames[f.source].role {
            sweeps.entry(sweep).or_default().push(i);
        }
    }
    for (sweep, mut indices) in sweeps {
        indices.sort_by(|&a, &b| x[frames[a].focal].total_cmp(&x[frames[b].focal]));
        let mut knot = 0;
        let mut knot_start = 0;
        for (i, &frame) in indices.iter().enumerate() {
            // Bound the complete span from this knot's smallest focal,
            // exactly as the profile and joint fit (never chain neighbours).
            if (x[frames[frame].focal] - x[frames[indices[knot_start]].focal]).exp()
                >= input.settings.focal_end_ratio
            {
                knot += 1;
                knot_start = i;
            }
            images[frame] = ImageGroup::Sweep(sweep, knot);
        }
    }
    let mut clusters: BTreeMap<_, Vec<usize>> = BTreeMap::new();
    for (i, f) in frames.iter().enumerate() {
        for &(o, row) in &f.active {
            let obs = &input.frames[f.source].obs[o];
            let components: &[u8] = match obs.target {
                Target::Point(_) => b"uv",
                Target::Curve(_) => b"n",
            };
            for (offset, &component) in components.iter().enumerate() {
                clusters
                    .entry((images[i], &obs.label, component))
                    .or_default()
                    .push(row + offset);
            }
        }
    }
    // Only active observation rows enter: no rejected rows or k/0.5 priors.
    clusters.into_values().collect()
}

/// Reference one-way estimator retained only to measure its absorption bias.
#[cfg(test)]
fn components(r: &[f64], clusters: &[Vec<usize>], p: usize) -> Result<ErrorModel, CalError> {
    let n = r.len();
    let g = clusters.len();
    if n <= p || g == 0 {
        return Err(CalError::NoConvergence {
            detail: "error model needs observation degrees of freedom and nonempty clusters".into(),
        });
    }
    let (within, between) = if g < 2 || n - g < 1 {
        (r.iter().map(|r| r * r).sum::<f64>() / (n - p) as f64, 0.0)
    } else {
        let grand = r.iter().sum::<f64>() / n as f64;
        let mut ssw = 0.0;
        let mut ssb = 0.0;
        let mut sizes_squared = 0.0;
        for cluster in clusters {
            let m = cluster.len() as f64;
            let mean = cluster.iter().map(|&i| r[i]).sum::<f64>() / m;
            ssw += cluster.iter().map(|&i| (r[i] - mean).powi(2)).sum::<f64>();
            ssb += m * (mean - grand).powi(2);
            sizes_squared += m * m;
        }
        let msw = ssw / (n - g) as f64;
        let msb = ssb / (g - 1) as f64;
        let n0 = (n as f64 - sizes_squared / n as f64) / (g - 1) as f64;
        let scale = n as f64 / (n - p) as f64;
        (msw * scale, ((msb - msw) / n0).max(0.0) * scale)
    };
    if !within.is_finite() || !between.is_finite() {
        return Err(CalError::NoConvergence {
            detail: "non-finite observation error components".into(),
        });
    }
    Ok(ErrorModel {
        within_px: within.sqrt(),
        between_px: between.sqrt(),
        between_estimated_px: between.sqrt(),
        clusters: g,
    })
}

fn propagate(
    inverse: &[Vec<f64>],
    j: &[Vec<f64>],
    clusters: &[Vec<usize>],
    within: f64,
    between: f64,
) -> Vec<Vec<f64>> {
    let p = inverse.len();
    let mut c: Vec<Vec<f64>> = inverse
        .iter()
        .map(|row| row.iter().map(|v| within * v).collect())
        .collect();
    if between > 0.0 {
        for cluster in clusters {
            let mut sum = vec![0.0; p];
            for &row in cluster {
                for (s, v) in sum.iter_mut().zip(&j[row]) {
                    *s += v;
                }
            }
            // A^-1 s_c outer product: algebraically the stated sandwich,
            // without materialising or multiplying two additional p x p matrices.
            let v: Vec<f64> = inverse
                .iter()
                .map(|row| row.iter().zip(&sum).map(|(a, b)| a * b).sum())
                .collect();
            for i in 0..p {
                for k in 0..p {
                    c[i][k] += between * v[i] * v[k];
                }
            }
        }
    }
    // The information inverse's separate solves can differ by rounding.
    // Persist an exactly symmetric covariance, including off-diagonal blocks.
    for i in 0..p {
        for k in 0..i {
            let mean = 0.5 * (c[i][k] + c[k][i]);
            c[i][k] = mean;
            c[k][i] = mean;
        }
    }
    c
}

/// D-049's moment estimator for another solver in `venue` (the reference
/// solve, card MB-04): the same arithmetic as [`estimate`] uses.
pub(super) fn moment_components(
    r: &[f64],
    clusters: &[Vec<usize>],
    j: &[Vec<f64>],
    inverse: &[Vec<f64>],
    floor_px: f64,
) -> Result<ErrorModel, CalError> {
    moments::components(r, clusters, j, inverse, floor_px)
}

pub(super) fn estimate(joint: &Joint<'_>, fit: &lm::Fit) -> Result<Covariance, CalError> {
    // A includes every Jacobian row (including the existing radial priors).
    let inverse =
        lm::information_inverse(&fit.jacobian).ok_or_else(|| CalError::NoConvergence {
            detail: "joint information is singular; covariance is undefined".into(),
        })?;
    let clusters = observation_clusters(joint.input, &joint.frames, &fit.x);
    let model = moments::components(
        &fit.residuals[..joint.observation_rows],
        &clusters,
        &fit.jacobian[..joint.observation_rows],
        &inverse,
        joint.input.settings.bias_floor_px,
    )?;
    let matrix = propagate(
        &inverse,
        &fit.jacobian,
        &clusters,
        model.within_px.powi(2),
        model.between_px.powi(2),
    );
    let mut se = vec![0.0; fit.x.len()];
    let mut k = 0;
    for (i, step) in joint.steps.iter().enumerate() {
        if *step > 0.0 {
            se[i] = matrix[k][k].sqrt();
            k += 1;
        }
    }
    if se
        .iter()
        .chain(matrix.iter().flatten())
        .any(|v| !v.is_finite())
    {
        return Err(CalError::NoConvergence {
            detail: "non-finite joint covariance".into(),
        });
    }
    Ok(Covariance { se, matrix, model })
}

#[cfg(test)]
mod moment_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clusters_follow_image_groups_labels_components_and_active_rows() {
        use super::super::super::{CalFrame, CalSettings, CentreCurve, Observation};
        use crate::geometry::{FieldPoint, ImagePoint, ImageSize};
        let sweep = |name: &str| FrameRole::Sweep { sweep: name.into() };
        let locked = || FrameRole::Locked {
            shot: "same-id".into(),
        };
        let roles = [
            sweep("a"),
            sweep("a"),
            sweep("a"),
            sweep("b"),
            locked(),
            locked(),
            FrameRole::Moving,
            FrameRole::Moving,
        ];
        let mut input = CalInput {
            camera: crate::CameraId("groups".into()),
            raster: ImageSize::HD_1080,
            approx_centre: FieldPoint::default(),
            crown_half_width_m: 1.0,
            settings: CalSettings::DEFAULT,
            fixed_focal: Vec::new(),
            frames: roles
                .into_iter()
                .enumerate()
                .map(|(i, role)| CalFrame {
                    id: if i == 6 {
                        "same-id".into()
                    } else {
                        format!("f{i}")
                    },
                    role,
                    lens: "optic".into(),
                    obs: vec![
                        Observation {
                            px: ImagePoint::default(),
                            target: Target::Point([0.0; 2]),
                            label: "same".into(),
                        },
                        Observation {
                            px: ImagePoint::default(),
                            target: Target::Curve(CentreCurve::Segment {
                                a: [0.0; 2],
                                b: [1.0; 2],
                            }),
                            label: "same".into(),
                        },
                        Observation {
                            px: ImagePoint::default(),
                            target: Target::Point([0.0; 2]),
                            label: "dropped".into(),
                        },
                    ],
                })
                .collect(),
        };
        let frames: Vec<_> = (0..8)
            .map(|i| Frame {
                source: i,
                lens: 0,
                block: 0,
                focal: i,
                k: None,
                kept: vec![true, true, false],
                active: vec![(0, 3 * i), (1, 3 * i + 2)],
                start: 3 * i,
                end: 3 * i + 3,
            })
            .collect();
        // A returning hold arrives out of focal order. The third focal is
        // outside the span from the smallest, despite adjacent ratios < 1%.
        let x = [
            1012.0_f64, 1000.0, 1006.0, 1000.0, 1000.0, 1000.0, 1000.0, 1000.0,
        ]
        .map(f64::ln);
        let mut actual = observation_clusters(&input, &frames, &x);
        actual.sort();
        let mut expected = vec![
            vec![0],
            vec![1],
            vec![2],
            vec![3, 6],
            vec![4, 7],
            vec![5, 8],
            vec![9],
            vec![10],
            vec![11],
            vec![12, 15],
            vec![13, 16],
            vec![14, 17],
            vec![18],
            vec![19],
            vec![20],
            vec![21],
            vec![22],
            vec![23],
        ];
        expected.sort();
        assert_eq!(actual, expected);
        let mut rows: Vec<_> = actual.iter().flatten().copied().collect();
        rows.sort();
        assert_eq!(rows, (0..24).collect::<Vec<_>>());
        input.settings.focal_end_ratio = 1.005;
        assert_eq!(observation_clusters(&input, &frames, &x).len(), 21);
    }

    #[test]
    fn anova_accounts_for_unbalanced_cluster_sizes() {
        let model = components(
            &[-3.0, -1.0, -1.0, 0.0, 1.0, 1.0, 1.0, 3.0, 3.0],
            &[vec![0, 1], vec![2, 3, 4], vec![5, 6, 7, 8]],
            0,
        )
        .unwrap();
        // n0 = 26/9, not the mean cluster size of 3.
        assert!((model.within_px.powi(2) - 4.0 / 3.0).abs() < 1e-12);
        assert!((model.between_px.powi(2) - 44.0 / 13.0).abs() < 1e-12);
    }

    #[test]
    fn anova_recovers_components_and_absorbed_parameter_scale() {
        let clusters = vec![vec![0, 1], vec![2, 3], vec![4, 5]];
        let residuals = [-3.0, -1.0, -1.0, 1.0, 1.0, 3.0];
        // MSW = 2, MSB = 8, n0 = 2: within = 2, between = 3.
        for (p, factor) in [(0, 1.0), (2, 1.5)] {
            let model = components(&residuals, &clusters, p).unwrap();
            assert!((model.within_px.powi(2) - 2.0 * factor).abs() < 1e-12);
            assert!((model.between_px.powi(2) - 3.0 * factor).abs() < 1e-12);
            assert_eq!(model.clusters, 3);
        }
        let independent = components(&[-1.0, 1.0, -1.0, 1.0, -1.0, 1.0], &clusters, 0).unwrap();
        assert_eq!(independent.between_px, 0.0);
        assert!((independent.within_px.powi(2) - 2.0).abs() < 1e-12);
    }

    #[test]
    fn anova_degenerate_clusters_fall_back_to_independent_variance() {
        for clusters in [vec![vec![0, 1, 2]], vec![vec![0], vec![1], vec![2]]] {
            let model = components(&[-1.0, 0.0, 1.0], &clusters, 1).unwrap();
            assert_eq!(model.within_px, 1.0);
            assert_eq!(model.between_px, 0.0);
        }
        assert!(components(&[0.0], &[vec![0]], 1).is_err());
    }

    #[test]
    fn cluster_covariance_uses_jacobian_sums_and_reduces_to_independent_formula() {
        let inverse = vec![vec![1.0, 0.0], vec![0.0, 1.0]];
        // Last row stands for a prior: it must not enter cluster sums.
        let j = vec![
            vec![1.0, 2.0],
            vec![3.0, 4.0],
            vec![0.0, 1.0],
            vec![100.0, 100.0],
        ];
        let clusters = vec![vec![0, 1], vec![2]];
        let c = propagate(&inverse, &j, &clusters, 2.0, 3.0);
        assert_eq!(c, vec![vec![50.0, 72.0], vec![72.0, 113.0]]);
        assert_eq!(
            propagate(&inverse, &j, &clusters, 2.0, 0.0),
            vec![vec![2.0, 0.0], vec![0.0, 2.0]]
        );
    }
}
