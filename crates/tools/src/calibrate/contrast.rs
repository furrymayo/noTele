//! Polarity-free per-marking calibration contrast (SPEC §8.3, D-031 f).

use super::{bilinear, raster_valid};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContrastStat {
    pub median_codes: f64,
    pub valid: usize,
    pub total: usize,
}

/// Samples use the centres of `count` equal intervals along 0..1, avoiding
/// endpoint junctions. The caller projects all three positions with core.
#[allow(
    clippy::type_complexity,
    reason = "three supplied image sample positions, not geometry types"
)]
pub fn line_contrast(
    luma: &[u16],
    width: u32,
    height: u32,
    centre: &dyn Fn(f64) -> Option<((f64, f64), (f64, f64), (f64, f64))>,
    count: usize,
    keep: &dyn Fn(f64, f64) -> bool,
) -> Option<ContrastStat> {
    if count == 0 || !raster_valid(luma, width, height) {
        return None;
    }
    let mut contrasts = Vec::new();
    for i in 0..count {
        let t = (i as f64 + 0.5) / count as f64;
        let Some((c, l, r)) = centre(t) else {
            continue;
        };
        let values: Option<Vec<f64>> = [c, l, r]
            .into_iter()
            .map(|(u, v)| {
                let value = bilinear(luma, width, height, u, v)?;
                keep(u, v).then_some(value)
            })
            .collect();
        let Some(values) = values else {
            continue;
        };
        let (a, b) = (values[0] - values[1], values[0] - values[2]);
        contrasts.push(if a * b > 0.0 {
            a.abs().min(b.abs())
        } else {
            0.0
        });
    }
    if contrasts.is_empty() {
        return None;
    }
    contrasts.sort_by(f64::total_cmp);
    let valid = contrasts.len();
    let median_codes = (contrasts[(valid - 1) / 2] + contrasts[valid / 2]) * 0.5;
    Some(ContrastStat {
        median_codes,
        valid,
        total: count,
    })
}

/// Integration passes `notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES`
/// unless configured otherwise. Invalid statistics fail closed.
pub fn not_verifiable(stat: &ContrastStat, configured: f64) -> bool {
    stat.valid == 0
        || !stat.median_codes.is_finite()
        || !configured.is_finite()
        || configured < 0.0
        || stat.median_codes < 2.0 * configured
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES;

    #[test]
    fn light_and_dark_lines_are_verifiable_without_polarity() {
        for (background, paint) in [(100, 800), (800, 100)] {
            let mut img = vec![background; 12 * 10];
            for y in 0..10 {
                img[y * 12 + 6] = paint;
            }
            let stat = line_contrast(
                &img,
                12,
                10,
                &|t| {
                    Some((
                        (6.5, 0.5 + 9.0 * t),
                        (4.5, 0.5 + 9.0 * t),
                        (8.5, 0.5 + 9.0 * t),
                    ))
                },
                10,
                &|_, _| true,
            )
            .unwrap();
            assert_eq!(stat.valid, 10);
            assert_eq!(stat.total, 10);
            assert_eq!(stat.median_codes, 700.0);
            assert!(!not_verifiable(&stat, DEFAULT_VERIFY_CONTRAST_CODES));
        }
    }

    #[test]
    fn equal_surround_and_one_matching_side_have_zero_contrast() {
        for start in [0, 6] {
            let mut img = vec![100; 12 * 10];
            for y in 0..10 {
                for x in start..12 {
                    img[y * 12 + x] = 800;
                }
            }
            let stat = line_contrast(
                &img,
                12,
                10,
                &|t| {
                    Some((
                        (6.5, 0.5 + 9.0 * t),
                        (4.5, 0.5 + 9.0 * t),
                        (8.5, 0.5 + 9.0 * t),
                    ))
                },
                10,
                &|_, _| true,
            )
            .unwrap();
            assert_eq!(stat.median_codes, 0.0);
            assert!(not_verifiable(&stat, DEFAULT_VERIFY_CONTRAST_CODES));
        }
        let img = [100, 500, 900];
        let stat = line_contrast(
            &img,
            3,
            1,
            &|_| Some(((1.5, 0.5), (0.5, 0.5), (2.5, 0.5))),
            1,
            &|_, _| true,
        )
        .unwrap();
        assert_eq!(stat.median_codes, 0.0);
    }

    #[test]
    fn validity_checks_every_sample_and_reports_total_and_even_median() {
        let img = [0, 100, 200, 300, 400, 500];
        let stat = line_contrast(
            &img,
            6,
            1,
            &|t| {
                if t < 0.25 {
                    None
                } else if t < 0.5 {
                    Some(((f64::NAN, 0.5), (0.5, 0.5), (0.5, 0.5)))
                } else {
                    Some(((1.0 + t, 0.5), (0.5, 0.5), (0.5, 0.5)))
                }
            },
            4,
            &|_, _| true,
        )
        .unwrap();
        assert_eq!(stat.total, 4);
        assert_eq!(stat.valid, 2);
        assert!((stat.median_codes - 125.0).abs() < 1e-9);
        assert!(!not_verifiable(
            &ContrastStat {
                median_codes: 40.0,
                valid: 1,
                total: 1
            },
            20.0
        ));
        for bad in [
            ((1.5, 0.5), (6.0, 0.5), (0.5, 0.5)),
            ((1.5, 0.5), (0.5, 0.5), (-0.1, 0.5)),
        ] {
            assert!(line_contrast(&img, 6, 1, &|_| Some(bad), 3, &|_, _| true).is_none());
        }
        for denied in [0.5, 1.5, 2.5] {
            assert!(
                line_contrast(
                    &img,
                    6,
                    1,
                    &|_| Some(((1.5, 0.5), (0.5, 0.5), (2.5, 0.5))),
                    3,
                    &|u, _| u != denied
                )
                .is_none()
            );
        }
        assert!(line_contrast(&img, 6, 1, &|_| None, 0, &|_, _| true).is_none());
        assert!(line_contrast(&img, 7, 1, &|_| None, 1, &|_, _| true).is_none());
    }
}
