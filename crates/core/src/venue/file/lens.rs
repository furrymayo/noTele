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
            samples: fit
                .steps
                .iter()
                .map(|s| LensSampleEntry {
                    focal_px: s.focal_px,
                    k1: s.distortion.k1,
                    k2: s.distortion.k2,
                    se_k1: s.se_k[0],
                    se_k2: s.se_k[1],
                    residual_px_rms: s.residual_px_rms,
                    residuals: s.residuals as u64,
                })
                .collect(),
        }
    }
}
