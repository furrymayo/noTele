use super::codec::{Table, Writer, require};
use super::{FileError, LensFile, LensFit, LensProfile, LensSampleEntry};
use crate::camera::{LensSample, RadialDistortion};
use crate::geometry::{ImagePoint, ImageSize};

impl LensFile {
    pub fn parse(text: &str) -> Result<Self, FileError> {
        let mut t = Table::root(text, "notele-lens")?;
        let id = t.get("id")?;
        let extender_factor = t.get("extender_factor")?;
        let [width, height] = t.get::<[u32; 2]>("raster")?;
        let [u, v] = t.get::<[f64; 2]>("principal_point")?;
        let principal_point_se_px = t.get("principal_point_se_px")?;
        let focal_range_px = t.get("focal_range_px")?;
        let max_valid_radius = t.get("max_valid_radius")?;
        let samples = t
            .get::<Vec<Table>>("sample")?
            .into_iter()
            .map(|mut t| {
                let sample = LensSampleEntry {
                    focal_px: t.get("focal_px")?,
                    k1: t.get("k1")?,
                    k2: t.get("k2")?,
                    se_k1: t.get("se_k1")?,
                    se_k2: t.get("se_k2")?,
                    residual_px_rms: t.get("residual_px_rms")?,
                    residuals: t.get("residuals")?,
                };
                t.finish()?;
                Ok(sample)
            })
            .collect::<Result<Vec<_>, FileError>>()?;
        t.finish()?;
        let l = Self {
            id,
            extender_factor,
            raster: ImageSize { width, height },
            principal_point: ImagePoint { u, v },
            principal_point_se_px,
            focal_range_px,
            max_valid_radius,
            samples,
        };
        require(
            l.extender_factor >= 1.0,
            "extender_factor",
            "expected extender factor >= 1",
        )?;
        require(
            l.principal_point_se_px.iter().all(|s| *s >= 0.0),
            "principal_point_se_px",
            "standard errors must be non-negative",
        )?;
        for (i, s) in l.samples.iter().enumerate() {
            for (key, value) in [
                ("se_k1", s.se_k1),
                ("se_k2", s.se_k2),
                ("residual_px_rms", s.residual_px_rms),
            ] {
                require(
                    value >= 0.0,
                    &format!("sample[{i}].{key}"),
                    "expected non-negative value",
                )?;
            }
        }
        l.profile()?;
        Ok(l)
    }

    pub fn to_toml(&self) -> Result<String, FileError> {
        let mut w = Writer::new("notele-lens");
        w.string("id", &self.id);
        w.float("extender_factor", self.extender_factor);
        w.array("raster", &[self.raster.width, self.raster.height]);
        w.array(
            "principal_point",
            &[self.principal_point.u, self.principal_point.v],
        );
        w.array("principal_point_se_px", &self.principal_point_se_px);
        w.array("focal_range_px", &self.focal_range_px);
        w.float("max_valid_radius", self.max_valid_radius);
        w.empty("sample", self.samples.is_empty());
        for s in &self.samples {
            w.entry("sample");
            w.float("focal_px", s.focal_px);
            w.float("k1", s.k1);
            w.float("k2", s.k2);
            w.float("se_k1", s.se_k1);
            w.float("se_k2", s.se_k2);
            w.float("residual_px_rms", s.residual_px_rms);
            w.raw("residuals", s.residuals);
        }
        Self::parse(&w.0)?;
        Ok(w.0)
    }

    /// Construct only the shared core profile; no duplicate optical model.
    pub fn profile(&self) -> Result<LensProfile, FileError> {
        let profile = LensProfile {
            raster: self.raster,
            principal_point: self.principal_point,
            samples: self
                .samples
                .iter()
                .map(|s| LensSample {
                    focal_px: s.focal_px,
                    distortion: RadialDistortion { k1: s.k1, k2: s.k2 },
                })
                .collect(),
            focal_range_px: (self.focal_range_px[0], self.focal_range_px[1]),
            max_valid_radius: self.max_valid_radius,
        };
        profile.check().map_err(|e| {
            use crate::camera::LensProfileError;
            let key = match e {
                LensProfileError::NoSamples => "sample".into(),
                LensProfileError::BadSampleFocal(i) => format!("sample[{i}].focal_px"),
                LensProfileError::BadSampleDistortion(i) => {
                    format!("sample[{i}].k1 / sample[{i}].k2")
                }
                LensProfileError::BadFocalRange => "focal_range_px".into(),
                LensProfileError::BadValidRadius
                | LensProfileError::ValidRadiusBeyondConditioned(_)
                | LensProfileError::CornerOutsideValidRadius(_) => "max_valid_radius".into(),
                LensProfileError::BadPrincipalPoint => "principal_point".into(),
            };
            FileError::new(key, e.to_string())
        })?;
        Ok(profile)
    }

    pub fn from_fit(fit: &LensFit, extender_factor: f64) -> LensFile {
        Self {
            id: fit.lens.clone(),
            extender_factor,
            raster: fit.profile.raster,
            principal_point: fit.profile.principal_point,
            principal_point_se_px: fit.principal_point_se_px,
            focal_range_px: [fit.profile.focal_range_px.0, fit.profile.focal_range_px.1],
            max_valid_radius: fit.profile.max_valid_radius,
            samples: {
                let mut steps = fit.steps.as_slice();
                fit.profile
                    .samples
                    .iter()
                    .map(|sample| {
                        // Report knots are geometric means of contiguous
                        // sorted steps. Recover that membership from the actual
                        // knot, not a second hard-coded merge tolerance (which
                        // disagrees with chains and custom focal_end_ratio).
                        let target = sample.focal_px.ln();
                        let tolerance = 8.0 * f64::EPSILON * target.abs().max(1.0);
                        let mut sum = 0.0;
                        let mut end = 0;
                        for (i, step) in steps.iter().enumerate() {
                            sum += step.focal_px.ln();
                            let mean = sum / (i + 1) as f64;
                            if mean > target + tolerance {
                                break;
                            }
                            if (mean - target).abs() <= tolerance {
                                end = i + 1;
                            }
                        }
                        let (group, rest) = steps.split_at(end);
                        steps = rest;
                        let se = |axis: usize| {
                            if group.len() == 1 {
                                return group[0].se_k[axis];
                            }
                            let information = group
                                .iter()
                                .map(|s| 1.0 / s.se_k[axis].powi(2).max(1e-24))
                                .sum::<f64>();
                            (1.0 / information).sqrt()
                        };
                        let residuals = group.iter().map(|s| s.residuals as u64).sum();
                        let residual_px_rms = if group.len() == 1 {
                            group[0].residual_px_rms
                        } else if residuals == 0 {
                            0.0
                        } else {
                            (group
                                .iter()
                                .map(|s| s.residual_px_rms.powi(2) * s.residuals as f64)
                                .sum::<f64>()
                                / residuals as f64)
                                .sqrt()
                        };
                        LensSampleEntry {
                            focal_px: sample.focal_px,
                            k1: sample.distortion.k1,
                            k2: sample.distortion.k2,
                            se_k1: se(0),
                            se_k2: se(1),
                            residual_px_rms,
                            residuals,
                        }
                    })
                    .collect()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::venue::StepFit;

    #[test]
    fn chained_and_custom_ratio_knots_keep_all_step_evidence() {
        for focals in [vec![1000.0_f64, 1008.0, 1016.0], vec![1000.0, 1030.0]] {
            let mean = (focals.iter().map(|f| f.ln()).sum::<f64>() / focals.len() as f64).exp();
            let distortion = RadialDistortion::NONE;
            let steps = focals
                .iter()
                .chain([2000.0].iter())
                .enumerate()
                .map(|(i, &focal_px)| StepFit {
                    frame: format!("sweep#{i}"),
                    focal_px,
                    distortion,
                    se_k: [0.01; 2],
                    residual_px_rms: 0.2,
                    residuals: 20,
                })
                .collect();
            let fit = LensFit {
                lens: "optic".into(),
                principal_point_se_px: [0.1; 2],
                steps,
                profile: LensProfile {
                    raster: ImageSize::HD_1080,
                    principal_point: ImagePoint::new(960.0, 540.0),
                    focal_range_px: (1000.0 / 1.04, 2000.0 * 1.04),
                    samples: vec![
                        LensSample {
                            focal_px: mean,
                            distortion,
                        },
                        LensSample {
                            focal_px: 2000.0,
                            distortion,
                        },
                    ],
                    max_valid_radius: 2.0,
                },
            };
            let file = LensFile::from_fit(&fit, 1.0);
            assert_eq!(file.samples[0].residuals, 20 * focals.len() as u64);
            assert_eq!(file.samples[1].residuals, 20);
            assert_eq!(
                file.profile().unwrap().focal_range_px,
                fit.profile.focal_range_px
            );
            file.to_toml().unwrap();
        }
    }

    #[test]
    fn returning_steps_round_trip_the_merged_profile_and_evidence() {
        for returning_focal in [1000.0, 1005.0] {
            let first = StepFit {
                frame: "sweep#0".into(),
                focal_px: 1000.0,
                distortion: RadialDistortion {
                    k1: -0.02,
                    k2: 0.002,
                },
                se_k: [0.01, 0.02],
                residual_px_rms: 0.2,
                residuals: 20,
            };
            let returning = StepFit {
                frame: "sweep#2".into(),
                focal_px: returning_focal,
                distortion: RadialDistortion {
                    k1: -0.01,
                    k2: 0.001,
                },
                se_k: [0.02, 0.01],
                residual_px_rms: 0.4,
                residuals: 60,
            };
            let last = StepFit {
                frame: "sweep#1".into(),
                focal_px: 2000.0,
                ..first.clone()
            };
            let fit = LensFit {
                lens: "optic1".into(),
                profile: LensProfile {
                    raster: ImageSize::HD_1080,
                    principal_point: ImagePoint::new(960.0, 540.0),
                    samples: vec![
                        LensSample {
                            focal_px: ((1000.0_f64.ln() + returning_focal.ln()) / 2.0).exp(),
                            distortion: RadialDistortion {
                                k1: -0.018,
                                k2: 0.0012,
                            },
                        },
                        LensSample {
                            focal_px: last.focal_px,
                            distortion: last.distortion,
                        },
                    ],
                    focal_range_px: (1000.0, 2000.0),
                    max_valid_radius: 1.5,
                },
                principal_point_se_px: [0.1, 0.2],
                steps: vec![first, returning, last],
            };
            fit.profile.check().unwrap();
            let file = LensFile::from_fit(&fit, 1.0);
            assert_eq!(file.samples.len(), fit.profile.samples.len());
            assert_eq!(file.max_valid_radius, fit.profile.max_valid_radius);
            let text = file.to_toml().unwrap();
            let parsed = LensFile::parse(&text).unwrap();
            let profile = parsed.profile().unwrap();
            profile.check().unwrap();
            assert_eq!(profile.samples, fit.profile.samples);
            let knot = &parsed.samples[0];
            assert!((knot.se_k1 - (1.0_f64 / 12500.0).sqrt()).abs() < 1e-12);
            assert!((knot.se_k2 - (1.0_f64 / 12500.0).sqrt()).abs() < 1e-12);
            assert_eq!(knot.residuals, 80);
            assert!(
                (knot.residual_px_rms - ((20.0_f64 * 0.2 * 0.2 + 60.0 * 0.4 * 0.4) / 80.0).sqrt())
                    .abs()
                    < 1e-12
            );
            for i in 0..64 {
                let focal = 1000.0 * 2.0_f64.powf(f64::from(i) / 63.0);
                assert_eq!(
                    profile.distortion_at(focal),
                    fit.profile.distortion_at(focal)
                );
            }
            println!(
                "returning focal {returning_focal}: knots {} steps {} log-spaced focals 64; max coefficient difference 0",
                profile.samples.len(),
                fit.steps.len()
            );
        }
    }
}
