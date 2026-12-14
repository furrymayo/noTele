//! Strict, deterministic calibration files (SPEC §9.2, D-047).
//!
//! This module performs no filesystem I/O. The caller resolves lens paths and
//! verifies their byte hashes before using them. All geometry is core geometry.

use super::{CrownFit, FixedPoseFit, LensFit};
use crate::CameraId;
use crate::camera::{CameraMount, LensProfile, MountAttitude, Ptz, RadialDistortion};
use crate::field::SurfaceModel;
use crate::geometry::{FieldPoint, ImagePoint, ImageSize};
use crate::tracking::{PoseCovariance, SolveQuality};
use std::collections::BTreeMap;
use std::fmt;

mod codec;
mod lens;
mod plan;
mod venue;

/// SPEC §4.1: the reference sideline is on the negative-y side.
pub const REFERENCE_SIDELINE: &str = "reference-sideline-minus-y";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    pub key: String,
    pub message: String,
}

impl FileError {
    fn new(key: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            message: message.into(),
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.key, self.message)
    }
}
impl std::error::Error for FileError {}

#[derive(Clone, Debug, PartialEq)]
pub struct VenueFile {
    pub revision: u64,
    pub written_by: String,
    pub sport: SportEntry,
    pub reference_sideline: String,
    pub surface: SurfaceModel,
    pub crown_fit: CrownFit,
    pub survey_corrections: Vec<SurveyCorrection>,
    pub not_verifiable: Vec<NotVerifiable>,
    pub lenses: Vec<LensReference>,
    pub cameras: Vec<CameraEntry>,
    pub fixed_poses: Vec<FixedPoseEntry>,
    pub calibration: CalibrationSummary,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SportEntry {
    pub file: String,
    pub id: String,
    pub preset: String,
    pub params: BTreeMap<String, String>,
    pub field_digest: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LensReference {
    pub id: String,
    pub file: String,
    pub sha256: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CameraEntry {
    pub id: String,
    pub rotation_centre: FieldPoint,
    pub roll_rad: f64,
    pub pitch_rad: f64,
    pub nodal_offset_m: f64,
    /// Standard errors of x, y, z, roll, pitch and nodal offset.
    pub se: [f64; 6],
}

#[derive(Clone, Debug, PartialEq)]
pub struct SurveyCorrection {
    pub marking: String,
    pub dx_m: f64,
    pub dy_m: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct NotVerifiable {
    pub camera: String,
    pub shot: String,
    pub marking: String,
    pub contrast_codes: f64,
    pub required_codes: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct FixedPoseEntry {
    pub camera: String,
    pub shot: String,
    pub lens: String,
    pub pan_rad: f64,
    pub tilt_rad: f64,
    pub focal_px: f64,
    pub k1: f64,
    pub k2: f64,
    /// Over (pan, tilt, ln focal), not focal in pixels.
    pub covariance: [[f64; 3]; 3],
    pub markings_matched: u32,
    pub inliers: u32,
    pub residual_px_rms: f64,
    pub iterations: u32,
    pub frames: Vec<String>,
    pub held_out_rms_px: Option<f64>,
    pub patches: Vec<StillnessPatch>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct StillnessPatch {
    pub u: f64,
    pub v: f64,
    pub size_px: u32,
    pub texture: f64,
    /// Three lowercase hex digits per 10-bit sample, row-major.
    pub luma: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationSummary {
    pub residual_px_rms: f64,
    pub iterations: u32,
    pub dropped_outside_extent: u64,
    pub dropped_outliers: u64,
    pub skipped_frames: u64,
    pub reflection_points_used: u64,
    pub notes: Vec<String>,
    pub sources: Vec<SourceEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceEntry {
    pub annotations: String,
    pub clip_sha256: String,
    pub split: String,
    pub role: PlanRole,
    pub lens: String,
    pub shot: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LensFile {
    pub id: String,
    pub extender_factor: f64,
    pub raster: ImageSize,
    pub principal_point: ImagePoint,
    pub principal_point_se_px: [f64; 2],
    pub focal_range_px: [f64; 2],
    pub max_valid_radius: f64,
    pub samples: Vec<LensSampleEntry>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LensSampleEntry {
    pub focal_px: f64,
    pub k1: f64,
    pub k2: f64,
    pub se_k1: f64,
    pub se_k2: f64,
    pub residual_px_rms: f64,
    pub residuals: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CalibrationPlan {
    pub camera: String,
    pub approx_centre: FieldPoint,
    pub optics: Vec<PlanOptic>,
    pub files: Vec<PlanFile>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlanOptic {
    pub id: String,
    pub extender_factor: f64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanFile {
    pub annotations: String,
    pub role: PlanRole,
    pub optic: String,
    pub shot: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PlanRole {
    Sweep,
    Locked,
    Moving,
}

impl VenueFile {
    pub fn camera_mount(&self, id: &str) -> Option<CameraMount> {
        self.cameras
            .iter()
            .find(|c| c.id == id)
            .map(|c| CameraMount {
                camera: CameraId(c.id.clone()),
                rotation_centre: c.rotation_centre,
                attitude: MountAttitude {
                    roll_rad: c.roll_rad,
                    pitch_rad: c.pitch_rad,
                },
                nodal_offset_m: c.nodal_offset_m,
            })
    }
}

impl FixedPoseEntry {
    pub fn ptz(&self) -> Ptz {
        Ptz {
            pan_rad: self.pan_rad,
            tilt_rad: self.tilt_rad,
            focal_px: self.focal_px,
        }
    }
    pub fn distortion(&self) -> RadialDistortion {
        RadialDistortion {
            k1: self.k1,
            k2: self.k2,
        }
    }
    pub fn covariance(&self) -> PoseCovariance {
        PoseCovariance { m: self.covariance }
    }
    pub fn fit(&self) -> FixedPoseFit {
        FixedPoseFit {
            shot: self.shot.clone(),
            lens: self.lens.clone(),
            ptz: self.ptz(),
            distortion: self.distortion(),
            covariance: self.covariance(),
            quality: SolveQuality {
                markings_matched: self.markings_matched,
                inliers: self.inliers,
                residual_px_rms: self.residual_px_rms,
                iterations: self.iterations,
            },
            frames: self.frames.clone(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::field::CrownProfile;

    fn plan() -> CalibrationPlan {
        CalibrationPlan {
            camera: "cam1".into(),
            approx_centre: FieldPoint {
                x: 1.0,
                y: -15.0,
                z: 7.0,
            },
            optics: vec![
                PlanOptic {
                    id: "lens1".into(),
                    extender_factor: 1.0,
                },
                PlanOptic {
                    id: "lens2".into(),
                    extender_factor: 2.0,
                },
            ],
            files: vec![
                PlanFile {
                    annotations: "sweep.json".into(),
                    role: PlanRole::Sweep,
                    optic: "lens1".into(),
                    shot: None,
                },
                PlanFile {
                    annotations: "tuning.json".into(),
                    role: PlanRole::Locked,
                    optic: "lens1".into(),
                    shot: Some("wide".into()),
                },
                PlanFile {
                    annotations: "held-out.json".into(),
                    role: PlanRole::Locked,
                    optic: "lens1".into(),
                    shot: Some("wide".into()),
                },
                PlanFile {
                    annotations: "moving.json".into(),
                    role: PlanRole::Moving,
                    optic: "lens2".into(),
                    shot: None,
                },
            ],
        }
    }

    fn lens() -> LensFile {
        LensFile {
            id: "lens1".into(),
            extender_factor: 1.0,
            raster: ImageSize::HD_1080,
            principal_point: ImagePoint {
                u: 960.125,
                v: 539.875,
            },
            principal_point_se_px: [0.1, 0.2],
            focal_range_px: [1000.0, 2000.0],
            max_valid_radius: 1.5,
            samples: vec![
                LensSampleEntry {
                    focal_px: 1000.0,
                    k1: -0.01,
                    k2: 0.001,
                    se_k1: 0.0001,
                    se_k2: 0.0002,
                    residual_px_rms: 0.3,
                    residuals: 40,
                },
                LensSampleEntry {
                    focal_px: 2000.0,
                    k1: -0.005,
                    k2: 0.0005,
                    se_k1: 0.0001,
                    se_k2: 0.0002,
                    residual_px_rms: 0.2,
                    residuals: 50,
                },
            ],
        }
    }

    fn venue() -> VenueFile {
        let surface = SurfaceModel::Crown(CrownProfile {
            crown_height_m: 0.02,
            half_width_m: 7.62,
        });
        VenueFile {
            revision: 1,
            written_by: "test\n\"\\\t\u{0001} λ".into(),
            sport: SportEntry {
                file: "data/sports/basketball.toml".into(),
                id: "basketball".into(),
                preset: "ncaa".into(),
                params: BTreeMap::from([
                    ("z".into(), "2 ft".into()),
                    ("a\"".into(), "1 ft".into()),
                ]),
                field_digest: "ab".repeat(32),
            },
            reference_sideline: REFERENCE_SIDELINE.into(),
            surface: surface.clone(),
            crown_fit: CrownFit {
                height_m: 0.02,
                se_m: 0.001,
                adopted: true,
                surface,
            },
            survey_corrections: vec![SurveyCorrection {
                marking: "line1".into(),
                dx_m: -0.01,
                dy_m: 0.0,
            }],
            not_verifiable: vec![NotVerifiable {
                camera: "cam1".into(),
                shot: "wide".into(),
                marking: "line1".into(),
                contrast_codes: 12.5,
                required_codes: 40.0,
            }],
            lenses: vec![LensReference {
                id: "lens1".into(),
                file: "optics/lens1.toml".into(),
                sha256: "cd".repeat(32),
            }],
            cameras: vec![CameraEntry {
                id: "cam1".into(),
                rotation_centre: plan().approx_centre,
                roll_rad: 0.01,
                pitch_rad: -0.02,
                nodal_offset_m: 0.05,
                se: [0.001; 6],
            }],
            fixed_poses: vec![FixedPoseEntry {
                camera: "cam1".into(),
                shot: "wide".into(),
                lens: "lens1".into(),
                pan_rad: 0.1,
                tilt_rad: 0.5,
                focal_px: 1200.0,
                k1: -0.01,
                k2: 0.001,
                covariance: [[1e-6, 1e-8, 0.0], [1e-8, 2e-6, 0.0], [0.0, 0.0, 3e-6]],
                markings_matched: 5,
                inliers: 50,
                residual_px_rms: 0.25,
                iterations: 12,
                frames: vec!["tuning.json#0".into()],
                held_out_rms_px: Some(0.4),
                patches: vec![StillnessPatch {
                    u: 123.5,
                    v: 456.5,
                    size_px: 2,
                    texture: 23.5,
                    luma: "00003f2003ff".into(),
                }],
            }],
            calibration: CalibrationSummary {
                residual_px_rms: 0.25,
                iterations: 30,
                dropped_outside_extent: 1,
                dropped_outliers: 2,
                skipped_frames: 3,
                reflection_points_used: 4,
                notes: vec!["synthetic only".into()],
                sources: vec![SourceEntry {
                    annotations: "tuning.json".into(),
                    clip_sha256: "ef".repeat(32),
                    split: "tuning".into(),
                    role: PlanRole::Locked,
                    lens: "lens1".into(),
                    shot: Some("wide".into()),
                }],
            },
        }
    }

    #[test]
    fn venue_exact_round_trip_and_helpers() {
        let v = venue();
        let text = v.to_toml().unwrap();
        assert_eq!(VenueFile::parse(&text).unwrap(), v);
        assert_eq!(v.to_toml().unwrap(), text);
        assert!(text.find("\"a\\\"\"").unwrap() < text.find("\"z\"").unwrap());
        let mount = v.camera_mount("cam1").unwrap();
        assert_eq!(mount.rotation_centre, plan().approx_centre);
        assert_eq!(mount.attitude.roll_rad, 0.01);
        assert!(v.camera_mount("absent").is_none());
        let p = &v.fixed_poses[0];
        assert_eq!(p.fit().ptz, p.ptz());
        assert_eq!(p.fit().covariance, p.covariance());
        assert_eq!(p.fit().distortion, p.distortion());
    }

    #[test]
    fn lens_exact_round_trip_and_profile() {
        let l = lens();
        assert_eq!(LensFile::parse(&l.to_toml().unwrap()).unwrap(), l);
        let profile = l.profile().unwrap();
        assert_eq!(profile.samples.len(), 2);
        assert_eq!(profile.principal_point, l.principal_point);
        let fit = LensFit {
            lens: l.id.clone(),
            profile,
            principal_point_se_px: l.principal_point_se_px,
            steps: l
                .samples
                .iter()
                .enumerate()
                .map(|(i, s)| super::super::StepFit {
                    frame: format!("sweep#{i}"),
                    focal_px: s.focal_px,
                    distortion: RadialDistortion { k1: s.k1, k2: s.k2 },
                    se_k: [s.se_k1, s.se_k2],
                    residual_px_rms: s.residual_px_rms,
                    residuals: s.residuals as usize,
                })
                .collect(),
        };
        assert_eq!(LensFile::from_fit(&fit, 1.0), l);
    }

    #[test]
    fn profile_refuses_non_increasing_focal_table() {
        let mut l = lens();
        l.samples[1].focal_px = l.samples[0].focal_px;
        assert!(l.profile().is_err());
        l.samples.reverse();
        l.samples[1].focal_px = 500.0;
        assert!(l.profile().is_err());
    }

    #[test]
    fn plan_exact_round_trip() {
        let p = plan();
        assert_eq!(CalibrationPlan::parse(&p.to_toml().unwrap()).unwrap(), p);
    }

    fn plan_refuses(p: CalibrationPlan, key: &str) {
        let err = p.to_toml().unwrap_err();
        assert!(err.to_string().contains(key), "{err}");
    }

    #[test]
    fn plan_refuses_unknown_optic() {
        let mut p = plan();
        p.files[0].optic = "unknown".into();
        plan_refuses(p, "file[0].optic");
    }
    #[test]
    fn plan_refuses_duplicate_optic() {
        let mut p = plan();
        p.optics[1].id = "lens1".into();
        plan_refuses(p, "optic[1].id");
    }
    #[test]
    fn plan_refuses_duplicate_file() {
        let mut p = plan();
        p.files[1].annotations = "sweep.json".into();
        plan_refuses(p, "file[1].annotations");
    }
    #[test]
    fn plan_refuses_paths_and_dot_dot() {
        for name in [
            "../x.json",
            "dir/x.json",
            "dir\\x.json",
            "x..json",
            "..",
            "",
            "/x.json",
        ] {
            let mut p = plan();
            p.files[0].annotations = name.into();
            plan_refuses(p, "file[0].annotations");
        }
    }
    #[test]
    fn plan_refuses_missing_locked_shot() {
        let mut p = plan();
        p.files[1].shot = None;
        plan_refuses(p, "file[1].shot");
    }
    #[test]
    fn plan_refuses_non_locked_shot() {
        for i in [0, 3] {
            let mut p = plan();
            p.files[i].shot = Some("wide".into());
            plan_refuses(p, &format!("file[{i}].shot"));
        }
    }
    #[test]
    fn plan_refuses_one_shot_on_different_optics() {
        let mut p = plan();
        p.files[2].optic = "lens2".into();
        plan_refuses(p, "file[2].optic");
    }
    #[test]
    fn plan_refuses_invalid_extender_factor() {
        for factor in [0.99, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let mut p = plan();
            p.optics[0].extender_factor = factor;
            plan_refuses(p, "extender_factor");
        }
    }

    #[test]
    fn strict_headers_unknown_missing_and_wrong_types() {
        for (text, parse) in [(
            venue().to_toml().unwrap(),
            VenueFile::parse as fn(&str) -> Result<VenueFile, FileError>,
        )] {
            for (from, to, key) in [
                ("schema_version = 1", "schema_version = 2", "schema_version"),
                ("format = \"notele-venue\"", "format = \"other\"", "format"),
                ("revision = 1", "revision = \"1\"", "revision"),
                ("revision = 1\n", "", "revision"),
                ("revision = 1", "revision = 1\ntypo = true", "typo"),
            ] {
                let err = parse(&text.replacen(from, to, 1)).unwrap_err();
                assert!(err.to_string().contains(key), "{err}");
            }
        }
    }

    #[test]
    fn strict_nested_keys_and_hex() {
        let text = venue().to_toml().unwrap();
        for (from, to, key) in [
            ("[sport]", "[sport]\ntypo = true", "sport.typo"),
            ("[[camera]]", "[[camera]]\ntypo = true", "camera[0].typo"),
            (
                "[[fixed_pose.patch]]",
                "[[fixed_pose.patch]]\ntypo = true",
                "fixed_pose[0].patch[0].typo",
            ),
            ("field_digest =", "bad_digest =", "sport."),
        ] {
            let err = VenueFile::parse(&text.replacen(from, to, 1)).unwrap_err();
            assert!(err.to_string().contains(key), "{err}");
        }
        for hex in ["ab", &"gg".repeat(32)] {
            let err = VenueFile::parse(&text.replace(&"ab".repeat(32), hex)).unwrap_err();
            assert!(err.to_string().contains("field_digest"));
        }
    }

    #[test]
    fn covariance_refuses_asymmetry_nonpositive_and_indefinite() {
        for matrix in [
            [[1.0, 0.1, 0.0], [0.2, 1.0, 0.0], [0.0, 0.0, 1.0]],
            [[0.0; 3]; 3],
            [[1.0, 2.0, 0.0], [2.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            [[1.0; 3]; 3],
        ] {
            let text = venue().to_toml().unwrap();
            let original = format!("covariance = {:?}", venue().fixed_poses[0].covariance);
            let err =
                VenueFile::parse(&text.replace(&original, &format!("covariance = {matrix:?}")))
                    .unwrap_err();
            assert!(err.to_string().contains("covariance"), "{err}");
        }
    }

    #[test]
    fn patches_refuse_size_length_case_and_range() {
        for (size, luma) in [
            (3, "000".repeat(9)),
            (0, String::new()),
            (2, "000".into()),
            (2, "400000000000".into()),
            (2, "3FF000000000".into()),
            (u32::MAX - 1, String::new()),
        ] {
            let mut v = venue();
            v.fixed_poses[0].patches[0].size_px = size;
            v.fixed_poses[0].patches[0].luma = luma;
            assert!(v.to_toml().unwrap_err().to_string().contains("patch"));
        }
    }

    #[test]
    fn empty_lists_flat_surface_and_optional_values_round_trip() {
        let mut v = venue();
        v.surface = SurfaceModel::Flat;
        v.crown_fit.surface = SurfaceModel::Flat;
        v.crown_fit.adopted = false;
        v.survey_corrections.clear();
        v.not_verifiable.clear();
        v.fixed_poses[0].held_out_rms_px = None;
        v.fixed_poses[0].patches.clear();
        v.calibration.sources[0].shot = None;
        v.calibration.sources[0].role = PlanRole::Sweep;
        assert_eq!(VenueFile::parse(&v.to_toml().unwrap()).unwrap(), v);
        v.fixed_poses.clear();
        v.cameras.clear();
        v.lenses.clear();
        v.calibration.sources.clear();
        assert_eq!(VenueFile::parse(&v.to_toml().unwrap()).unwrap(), v);
        let p = CalibrationPlan {
            camera: "cam1".into(),
            approx_centre: FieldPoint::default(),
            optics: vec![],
            files: vec![],
        };
        assert_eq!(CalibrationPlan::parse(&p.to_toml().unwrap()).unwrap(), p);
    }

    #[test]
    fn all_writers_refuse_nonfinite_and_preserve_large_unsigned_counts() {
        let mut v = venue();
        v.revision = u64::MAX;
        v.calibration.reflection_points_used = u64::MAX;
        assert_eq!(VenueFile::parse(&v.to_toml().unwrap()).unwrap(), v);
        let mut l = lens();
        l.samples[0].residuals = u64::MAX;
        assert_eq!(LensFile::parse(&l.to_toml().unwrap()).unwrap(), l);
        v.cameras[0].se[5] = f64::NAN;
        assert!(v.to_toml().is_err());
        l.principal_point.v = f64::INFINITY;
        assert!(l.to_toml().is_err());
    }
}
