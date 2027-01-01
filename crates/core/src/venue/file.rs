//! Strict, deterministic calibration files (SPEC §9.2, D-047).
//!
//! This module performs no filesystem I/O. The caller resolves lens paths and
//! verifies their byte hashes before using them. All geometry is core geometry.

use super::{CrownFit, FixedPoseFit, LensFit};
use crate::CameraId;
use crate::camera::{CameraMount, LensProfile, MountAttitude, Ptz, RadialDistortion};
use crate::field::{MarkingClass, MarkingGeometry, SurfaceModel, SurfacePlane, SurfaceRef};
pub use crate::gate::fixed::FloorE95Map;
use crate::geometry::{FieldPoint, ImagePoint, ImageSize};
use crate::tracking::{PoseCovariance, SolveQuality};
use std::collections::BTreeMap;
use std::fmt;

mod codec;
mod lens;
mod merge;
mod plan;
mod venue;

/// SPEC §4.1: the reference sideline is on the negative-y side.
pub const REFERENCE_SIDELINE: &str = "reference-sideline-minus-y";
/// Venue schema 2 (card MB-01, SPEC §4.1, §9.2): the sport file fixes `+x`
/// and `+y` (`[frame] convention = "stated"`), so the venue has no
/// sideline to choose.
pub const SPORT_FRAME: &str = "sport-frame";
/// The venue-file schemas this build reads; 1 is written whenever the
/// content needs nothing of 2, and 2 whenever it needs nothing of 3 (so a
/// schema-1 or schema-2 file writes back byte for byte). Schema 3 (card
/// MB-04) adds `[[reference]]` and `[[prior]]`.
pub const VENUE_SCHEMA_VERSIONS: [u64; 3] = [1, 2, 3];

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
    /// Schema 2: venue planes and overrides of sport planes by id.
    pub planes: Vec<VenuePlane>,
    /// Schema 2: markings the rule books do not describe.
    pub venue_markings: Vec<VenueMarking>,
    /// Schema 3: calibrated reference framings of a registered camera
    /// (SPEC §9.2, §21.4; card MB-04). Written only by `calibrate venue`
    /// from a calibration recording; read-only everywhere else.
    pub references: Vec<ReferenceEntry>,
    /// Schema 3: the optional priors a calibration used, with provenance.
    pub priors: Vec<PriorEntry>,
}

/// A `[[reference]]` (schema 3, SPEC §9.2): one calibrated reference framing
/// of a registered camera, where it came from, its pose and optics, the
/// focal-ratio range it is validated for, the render's lens certificate at
/// that range, its registration patches and its e95 maps.
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceEntry {
    pub id: String,
    pub camera: String,
    /// The calibration recording: its path relative to the annotation set
    /// (a file name or a synthetic clip id), its bytes' SHA-256 and the frame.
    pub recording: String,
    pub recording_sha256: String,
    pub frame: u64,
    pub pan_rad: f64,
    pub tilt_rad: f64,
    pub focal_px: f64,
    pub k1: f64,
    pub k2: f64,
    /// The camera's shared principal point (every reference carries it).
    pub principal_point: [f64; 2],
    /// `[lo, hi]` focal ratio against this reference it is validated for,
    /// `lo < 1 < hi` (SPEC §21.4 default 0.85 to 1.15).
    pub focal_ratio_range: [f64; 2],
    /// Over (pan, tilt, ln focal): this reference's block of the joint
    /// covariance (for reports; the maps carry the full joint covariance).
    pub covariance: [[f64; 3]; 3],
    pub residual_px_rms: f64,
    /// The recording frames whose observations were accumulated onto it.
    pub frames: Vec<String>,
    /// The render's ground and plane lens certificates at the focal and at
    /// both ends of the range all hold (D-077); otherwise the failing bound.
    pub lens_certified: bool,
    pub lens_note: String,
    pub patches: Vec<StillnessPatch>,
    pub patch_exclude: Vec<PatchExclude>,
    pub floor_e95: Option<FloorE95Map>,
    /// Per plane id, its e95 grid in the plane's `(u, v)` (`x0_m`, `y0_m`
    /// are `u0`, `v0`) and whether its honesty is established.
    pub plane_e95: Vec<PlaneE95Entry>,
    /// Schema 3, optional (card MB-04r, D-083 review round 2): the patches
    /// are the mean of the reference's hold registered to the reference
    /// frame, and what that mean leaves. Absent in files written before it,
    /// and for a reference whose hold gave too few frames: its patches are
    /// the reference frame's own and its registered e95 is infinite
    /// (`pose::registered`, fail-closed).
    pub patch_mean: Option<PatchMean>,
}

/// How a reference's stored patches were averaged over its calibration
/// hold (card MB-04r, D-083 review round 2). Written only by `calibrate
/// venue` from the calibration recording (offline, SPEC §18's static side);
/// the render reads it with the patches, read-only.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchMean {
    /// Frames of the hold averaged (the reference frame included).
    pub frames: u32,
    /// Frames of the hold registered but dropped as outliers, or refused.
    pub dropped: u32,
    /// The remaining displacement of a mean patch, per axis, 1080p px
    /// (the batch-means variance of its mean over the hold, pooled over the
    /// reference's patches).
    pub patch_sigma_px: f64,
    /// Over [`crate::pose::registered::ReferenceMotion::params`]: a
    /// conservative bound on the common-mode error the averaging cannot
    /// remove (the sample covariance of the hold's registrations to the
    /// reference frame; it includes the hold's real shake).
    pub motion_covariance: [[f64; 4]; 4],
    pub note: String,
}

/// The note `calibrate venue` writes with a [`PatchMean`].
pub const PATCH_MEAN_NOTE: &str = "hold mean registered to the reference frame (D-083 round 2)";

/// A reference's e95 grid on one plane with its verification marker
/// (card MB-04, D-082 (i)): the map of a plane solved from the image (the pad,
/// the back slope) is written `verified = false` until a later card's
/// DECISIONS entry establishes its coverage; every lookup and graphic e95 on
/// an unverified map is infinite (fail-closed). The marker goes by plane
/// kind, not by a venue's result: a real venue has no truth to judge it.
#[derive(Clone, Debug, PartialEq)]
pub struct PlaneE95Entry {
    pub plane: crate::field::PlaneId,
    pub map: FloorE95Map,
    pub verified: bool,
    pub note: String,
}

impl PlaneE95Entry {
    /// The map for gating: `None` when it is not verified.
    pub fn gating_map(&self) -> Option<&FloorE95Map> {
        self.verified.then_some(&self.map)
    }

    /// The e95 at a plane position for gating: infinite when unverified.
    pub fn at(&self, u: f64, v: f64) -> f64 {
        self.gating_map().map_or(f64::INFINITY, |m| m.at(u, v))
    }

    /// A graphic's published e95 on this plane for gating (SPEC §8.2):
    /// infinite when unverified.
    pub fn graphic_e95_m(&self, samples_uv: &[[f64; 2]]) -> f64 {
        crate::gate::fixed::graphic_e95_m(self.gating_map(), samples_uv)
    }
}

/// Gating reads of a reference's maps (card MB-04, D-082 (j)). The maps of a
/// reference whose lens is uncertified (`lens_certified = false`) stay in the
/// file as diagnostics (the truth-judging eval still reads the raw fields),
/// and every gating lookup on them is `None` or infinite (fail-closed): the
/// same posture as a `verified = false` plane map. Every gate, availability
/// report or publisher reads the maps through these, never the raw fields.
impl ReferenceEntry {
    /// The floor map for gating: `None` when the lens is uncertified.
    pub fn floor_gating_map(&self) -> Option<&FloorE95Map> {
        self.lens_certified
            .then_some(self.floor_e95.as_ref())
            .flatten()
    }

    /// A plane's map for gating: `None` when the lens is uncertified, when
    /// the reference has no map on that plane, or when the map is unverified.
    pub fn plane_gating_map(&self, plane: &crate::field::PlaneId) -> Option<&FloorE95Map> {
        if !self.lens_certified {
            return None;
        }
        self.plane_e95
            .iter()
            .find(|e| e.plane == *plane)
            .and_then(PlaneE95Entry::gating_map)
    }

    /// The floor e95 at a floor position for gating: infinite when there is
    /// no gating map.
    pub fn floor_at(&self, x_m: f64, y_m: f64) -> f64 {
        self.floor_gating_map()
            .map_or(f64::INFINITY, |m| m.at(x_m, y_m))
    }

    /// The e95 at a plane position for gating: infinite when there is no
    /// gating map on that plane.
    pub fn plane_at(&self, plane: &crate::field::PlaneId, u: f64, v: f64) -> f64 {
        self.plane_gating_map(plane)
            .map_or(f64::INFINITY, |m| m.at(u, v))
    }

    /// A floor graphic's published e95 for gating (SPEC §8.2): infinite when
    /// there is no gating map.
    pub fn floor_graphic_e95_m(&self, samples: &[[f64; 2]]) -> f64 {
        crate::gate::fixed::graphic_e95_m(self.floor_gating_map(), samples)
    }

    /// A graphic's published e95 on a plane for gating (SPEC §8.2): infinite
    /// when there is no gating map on that plane.
    pub fn plane_graphic_e95_m(
        &self,
        plane: &crate::field::PlaneId,
        samples_uv: &[[f64; 2]],
    ) -> f64 {
        crate::gate::fixed::graphic_e95_m(self.plane_gating_map(plane), samples_uv)
    }
}

/// An image polygon of a reference where patches may not be chosen.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchExclude {
    pub vertices: Vec<[f64; 2]>,
}

/// A `[[prior]]` (schema 3): an optional prior a calibration used.
#[derive(Clone, Debug, PartialEq)]
pub struct PriorEntry {
    /// The prior's name as entered (`pad-distance`, `back-slope`, `pole`).
    pub name: String,
    /// The plane or segment it constrains.
    pub target: String,
    pub value: f64,
    pub sigma: f64,
    /// `m` or `rad`.
    pub unit: String,
    pub provenance: Provenance,
}

/// Where a venue plane's parameters come from (SPEC §9.2, schema 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Provenance {
    /// Fitted at calibration from the image.
    Image,
    /// Entered by an operator (a prior with its sigma).
    Entered,
    /// Measured on site (a prior with its sigma).
    Measured,
}

impl Provenance {
    pub fn as_str(self) -> &'static str {
        match self {
            Provenance::Image => "image",
            Provenance::Entered => "entered",
            Provenance::Measured => "measured",
        }
    }
}

/// A venue `[[plane]]` (schema 2, SPEC §9.2): a plane of its own or an
/// override of the sport's plane with the same id, how it was obtained and
/// its 6 x 6 covariance over `[a_x, a_y, b_x, b_y, z0, tilt]` (metres,
/// radians), symmetric within 1e-12 relative and positive semi-definite.
#[derive(Clone, Debug, PartialEq)]
pub struct VenuePlane {
    pub plane: SurfacePlane,
    pub provenance: Provenance,
    /// What the value was obtained from (prose: frames, an entered
    /// distance, an inclinometer reading).
    pub evidence: String,
    pub covariance: [[f64; 6]; 6],
    /// `[[plane.net]]`: where a net hangs in front of the face.
    pub nets: Vec<NetPolygon>,
}

/// A net polygon in a plane's `(u, v)`, 3 to 64 vertices inside its extent.
#[derive(Clone, Debug, PartialEq)]
pub struct NetPolygon {
    pub vertices: Vec<crate::geometry::SurfacePoint>,
}

/// A `[[venue_marking]]` (schema 2, SPEC §9.2): a painted or physical edge
/// the rule books do not describe, on the ground or a plane (in its
/// `(u, v)`), with the geometry of a marking in metres.
#[derive(Clone, Debug, PartialEq)]
pub struct VenueMarking {
    pub id: String,
    pub class: MarkingClass,
    pub surface: SurfaceRef,
    pub geometry: MarkingGeometry,
    pub verify: bool,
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
    /// The propagated floor e95 of this shot (D-054, SPEC §8.2); absent in
    /// files written before M3-07, which then never show a fixed-pose graphic.
    pub floor_e95: Option<FloorE95Map>,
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
    /// Fixed-focal mode (D-052): no sweep, exactly one locked shot; written
    /// as `fixed_focal = true` only when set.
    pub fixed_focal: bool,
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
            floor_e95: self.floor_e95.clone(),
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
                    fixed_focal: false,
                },
                PlanOptic {
                    id: "lens2".into(),
                    extender_factor: 2.0,
                    fixed_focal: false,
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
            planes: Vec::new(),
            venue_markings: Vec::new(),
            references: Vec::new(),
            priors: Vec::new(),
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
                floor_e95: Some(FloorE95Map {
                    x0_m: -1.0,
                    y0_m: 2.5,
                    step_m: 0.25,
                    nx: 2,
                    ny: 2,
                    e95_m: vec![0.0123, 0.000_002, f64::INFINITY, 0.5],
                }),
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

    /// [`venue`] with a flat surface and every list that may be empty
    /// empty (the second frozen schema-1 fixture).
    fn venue_flat_empty() -> VenueFile {
        let mut v = venue();
        v.surface = SurfaceModel::Flat;
        v.crown_fit.surface = SurfaceModel::Flat;
        v.crown_fit.adopted = false;
        v.survey_corrections.clear();
        v.not_verifiable.clear();
        v.fixed_poses.clear();
        v.cameras.clear();
        v.lenses.clear();
        v.calibration.sources.clear();
        v
    }

    /// FNV-1a 64 over the `Debug` text of a venue file's schema-1 fields.
    fn venue_digest(v: &VenueFile) -> u64 {
        let text = format!(
            "{:?}",
            (
                &v.revision,
                &v.written_by,
                &v.sport,
                &v.reference_sideline,
                &v.surface,
                &v.crown_fit,
                &v.survey_corrections,
                &v.not_verifiable,
                &v.lenses,
                &v.cameras,
                &v.fixed_poses,
                &v.calibration,
            )
        );
        // Card MB-01: present only in a schema-2 file that has them.
        let text = if v.planes.is_empty() && v.venue_markings.is_empty() {
            text
        } else {
            format!("{text} {:?} {:?}", v.planes, v.venue_markings)
        };
        // Card MB-04: present only in a schema-3 file that has them.
        let text = if v.references.is_empty() && v.priors.is_empty() {
            text
        } else {
            format!("{text} {:?} {:?}", v.references, v.priors)
        };
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in text.bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        h
    }

    /// Card MB-01 (docs/ACCEPTANCE.md T-PLANE, "Schema"): the schema-1
    /// venue fixtures, frozen on main `93cd6b4` from [`venue`] and
    /// [`venue_flat_empty`], parse to the recorded models (digests taken
    /// there) and are written back byte for byte.
    const GOLDEN_VENUES: [(&str, &str, u64); 2] = [
        (
            "venue-schema1-crown.toml",
            include_str!("tests/venue-schema1-crown.toml"),
            0x8770_f428_42d7_59de,
        ),
        (
            "venue-schema1-flat-empty.toml",
            include_str!("tests/venue-schema1-flat-empty.toml"),
            0x50ed_8880_72d0_c90a,
        ),
    ];

    #[test]
    fn schema1_venue_fixtures_are_unchanged() {
        let models = [venue(), venue_flat_empty()];
        for ((name, text, want), model) in GOLDEN_VENUES.iter().zip(models) {
            let v = VenueFile::parse(text).unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(v, model, "{name}");
            assert_eq!(
                venue_digest(&v),
                *want,
                "{name}: got {:#018x}",
                venue_digest(&v)
            );
            assert_eq!(v.to_toml().unwrap(), *text, "{name}: written back");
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

    /// D-052: lens2 fixed-focal with its own locked shot; lens1 keeps its sweep.
    fn fixed_plan() -> CalibrationPlan {
        let mut p = plan();
        p.optics[1].fixed_focal = true;
        p.optics[1].extender_factor = 1.0;
        p.files[3] = PlanFile {
            annotations: "medium.json".into(),
            role: PlanRole::Locked,
            optic: "lens2".into(),
            shot: Some("medium".into()),
        };
        p
    }

    #[test]
    fn fixed_focal_plan_round_trips_and_defaults_off() {
        let p = fixed_plan();
        let text = p.to_toml().unwrap();
        assert_eq!(text.matches("fixed_focal = true").count(), 1, "{text}");
        assert_eq!(CalibrationPlan::parse(&text).unwrap(), p);
        // Plans written before D-052 carry no key and read as not fixed.
        assert!(!plan().to_toml().unwrap().contains("fixed_focal"));
    }
    #[test]
    fn fixed_focal_plan_refuses_a_sweep_and_a_second_shot() {
        let mut p = fixed_plan();
        p.files[0].optic = "lens2".into();
        plan_refuses(p, "file[0].role");
        let mut p = fixed_plan();
        p.files.push(PlanFile {
            annotations: "tight.json".into(),
            role: PlanRole::Locked,
            optic: "lens2".into(),
            shot: Some("tight".into()),
        });
        plan_refuses(p, "file[4].shot");
    }
    #[test]
    fn fixed_focal_optics_share_one_extender_factor() {
        let mut p = fixed_plan();
        p.optics[0].fixed_focal = true;
        p.files.remove(0);
        p.optics[0].extender_factor = 2.0;
        plan_refuses(p, "extender_factor");
    }

    #[test]
    fn strict_headers_unknown_missing_and_wrong_types() {
        for (text, parse) in [(
            venue().to_toml().unwrap(),
            VenueFile::parse as fn(&str) -> Result<VenueFile, FileError>,
        )] {
            for (from, to, key) in [
                // Venue schema 2 is read since card MB-01, 3 since MB-04; 4 is not.
                ("schema_version = 1", "schema_version = 4", "schema_version"),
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
    fn optional_source_shot_and_parent_relative_lens_path_round_trip() {
        let mut v = venue();
        v.calibration.sources[0].shot = None;
        v.lenses[0].file = "../optics/lens1.toml".into();
        assert_eq!(VenueFile::parse(&v.to_toml().unwrap()).unwrap(), v);
    }

    type CheckFile = fn(&str) -> Result<(), FileError>;

    #[test]
    fn every_file_rejects_wrong_types_missing_fields_and_unknown_nested_keys() {
        let files: [(String, CheckFile); 3] = [
            (venue().to_toml().unwrap(), |s| {
                VenueFile::parse(s).map(|_| ())
            }),
            (lens().to_toml().unwrap(), |s| {
                LensFile::parse(s).map(|_| ())
            }),
            (plan().to_toml().unwrap(), |s| {
                CalibrationPlan::parse(s).map(|_| ())
            }),
        ];
        let mut checks = 0;
        for (text, parse) in files {
            let mut offset = 0;
            for line in text.split_inclusive('\n') {
                let end = offset + line.len();
                if line.starts_with('[') {
                    let altered = format!("{}unknown_key = true\n{}", &text[..end], &text[end..]);
                    let err = parse(&altered).unwrap_err();
                    assert!(err.key.contains("unknown_key"), "{err}");
                    checks += 1;
                } else if let Some((key, value)) = line.split_once(" = ") {
                    let wrong = if value.starts_with('"') {
                        "true"
                    } else {
                        "\"wrong type\""
                    };
                    let altered = format!("{}{key} = {wrong}\n{}", &text[..offset], &text[end..]);
                    let err = parse(&altered).unwrap_err();
                    assert!(err.key.contains(key), "{key}: {err}");
                    checks += 1;
                    if !matches!(key, "held_out_rms_px" | "shot") {
                        let altered = format!("{}{}", &text[..offset], &text[end..]);
                        let err = parse(&altered).unwrap_err();
                        assert!(err.key.contains(key), "{key}: {err}");
                        checks += 1;
                    }
                }
                offset = end;
            }
            let err = parse(&format!("unknown_key = true\n{text}")).unwrap_err();
            assert_eq!(err.key, "unknown_key");
            let err =
                parse(&text.replacen("schema_version = 1", "schema_version = 99", 1)).unwrap_err();
            assert_eq!(err.key, "schema_version");
            let err = parse(&text.replacen("format = ", "format = \"wrong\" # ", 1)).unwrap_err();
            assert_eq!(err.key, "format");
            checks += 3;
        }
        println!("strict_field_mutations = {checks}");
    }

    #[test]
    fn plan_parse_enforces_consistency_not_only_writer() {
        let text = plan().to_toml().unwrap();
        for (from, to, key) in [
            ("optic = \"lens1\"", "optic = \"unknown\"", "file[0].optic"),
            ("id = \"lens2\"", "id = \"lens1\"", "optic[1].id"),
            (
                "annotations = \"tuning.json\"",
                "annotations = \"sweep.json\"",
                "file[1].annotations",
            ),
            (
                "annotations = \"sweep.json\"",
                "annotations = \"dir/file.json\"",
                "file[0].annotations",
            ),
            ("shot = \"wide\"\n", "", "file[1].shot"),
            (
                "role = \"sweep\"",
                "role = \"sweep\"\nshot = \"wide\"",
                "file[0].shot",
            ),
            (
                "extender_factor = 1.0",
                "extender_factor = 0.5",
                "optic[0].extender_factor",
            ),
            (
                "extender_factor = 1.0",
                "extender_factor = inf",
                "optic[0].extender_factor",
            ),
            (
                "extender_factor = 1.0",
                "extender_factor = nan",
                "optic[0].extender_factor",
            ),
            ("role = \"sweep\"", "role = \"other\"", "file[0].role"),
        ] {
            let err = CalibrationPlan::parse(&text.replacen(from, to, 1)).unwrap_err();
            assert_eq!(err.key, key, "{err}");
        }
        let text = text.replacen(
            "annotations = \"held-out.json\"\nrole = \"locked\"\noptic = \"lens1\"",
            "annotations = \"held-out.json\"\nrole = \"locked\"\noptic = \"lens2\"",
            1,
        );
        assert_eq!(
            CalibrationPlan::parse(&text).unwrap_err().key,
            "file[2].optic"
        );
    }

    #[test]
    fn venue_parse_refuses_invalid_schema_values() {
        let text = venue().to_toml().unwrap();
        for (from, to, key) in [
            ("revision = 1", "revision = 0", "revision"),
            ("revision = 1", "revision = -1", "revision"),
            ("reference-sideline-minus-y", "other", "reference_sideline"),
            ("model = \"crown\"", "model = \"grid\"", "surface.model"),
            (
                "half_width_m = 7.62",
                "half_width_m = 0.0",
                "surface.half_width_m",
            ),
            ("se_m = 0.001", "se_m = -1.0", "surface.crown_fit.se_m"),
            (
                "adopted = true",
                "adopted = false",
                "surface.crown_fit.adopted",
            ),
            (
                "height_m = 0.02\nse_m",
                "height_m = 0.03\nse_m",
                "surface.crown_fit.height_m",
            ),
            (
                "focal_px = 1200.0",
                "focal_px = 0.0",
                "fixed_pose[0].focal_px",
            ),
            (
                "held_out_rms_px = 0.4",
                "held_out_rms_px = -0.1",
                "fixed_pose[0].held_out_rms_px",
            ),
            (
                "split = \"tuning\"",
                "split = \"other\"",
                "calibration.source[0].split",
            ),
            (
                "annotations = \"tuning.json\"",
                "annotations = \"../tuning.json\"",
                "calibration.source[0].annotations",
            ),
            (
                "file = \"optics/lens1.toml\"",
                "file = \"/optics/lens1.toml\"",
                "lens[0].file",
            ),
            ("sha256 =", "bad_hash =", "lens[0].sha256"),
            (
                "size_px = 2",
                "size_px = 3",
                "fixed_pose[0].patch[0].size_px",
            ),
            (
                "00003f2003ff",
                "40003f2003ff",
                "fixed_pose[0].patch[0].luma",
            ),
            (
                "00003f2003ff",
                "00003F2003ff",
                "fixed_pose[0].patch[0].luma",
            ),
            ("00003f2003ff", "00003f", "fixed_pose[0].patch[0].luma"),
            ("pan_rad = 0.1", "pan_rad = nan", "fixed_pose[0].pan_rad"),
        ] {
            assert!(text.contains(from), "missing mutation target {from}");
            let err = VenueFile::parse(&text.replacen(from, to, 1)).unwrap_err();
            assert_eq!(err.key, key, "{err}");
        }
        for (from, key) in [
            ("cd".repeat(32), "lens[0].sha256"),
            ("ef".repeat(32), "calibration.source[0].clip_sha256"),
        ] {
            let err = VenueFile::parse(&text.replace(&from, "012")).unwrap_err();
            assert_eq!(err.key, key);
        }
    }

    #[test]
    fn lens_parse_refuses_invalid_profile_and_nonfinite_evidence() {
        let text = lens().to_toml().unwrap();
        for (from, to, key) in [
            (
                "extender_factor = 1.0",
                "extender_factor = 0.5",
                "extender_factor",
            ),
            (
                "principal_point_se_px = [0.1, 0.2]",
                "principal_point_se_px = [0.1, nan]",
                "principal_point_se_px",
            ),
            ("focal_px = 2000.0", "focal_px = 1000.0", "sample"),
            ("k1 = -0.01", "k1 = inf", "sample[0].k1"),
            ("se_k1 = 0.0001", "se_k1 = -0.1", "sample[0].se_k1"),
            ("residuals = 40", "residuals = -1", "sample[0].residuals"),
            ("raster = [1920, 1080]", "raster = [1920]", "raster"),
        ] {
            assert!(text.contains(from), "missing mutation target {from}");
            let err = LensFile::parse(&text.replacen(from, to, 1)).unwrap_err();
            assert!(err.key.contains(key), "{err}");
        }
    }

    #[test]
    fn covariance_relative_symmetry_and_extreme_scales() {
        let mut v = venue();
        v.fixed_poses[0].covariance[1][0] *= 1.0 + 0.5e-12;
        assert_eq!(VenueFile::parse(&v.to_toml().unwrap()).unwrap(), v);
        v.fixed_poses[0].covariance[1][0] *= 1.0 + 2e-12;
        assert!(v.to_toml().is_err());
        for variance in [1e-300, 1.0, 1e300, f64::from_bits(1)] {
            let mut v = venue();
            v.fixed_poses[0].covariance = [[variance; 3]; 3];
            // A perfectly correlated covariance is singular at every scale.
            assert!(v.to_toml().is_err(), "singular variance {variance:?}");
            for (i, row) in v.fixed_poses[0].covariance.iter_mut().enumerate() {
                for (j, value) in row.iter_mut().enumerate() {
                    if i != j {
                        *value = 0.0;
                    }
                }
            }
            assert_eq!(VenueFile::parse(&v.to_toml().unwrap()).unwrap(), v);
        }
    }

    #[test]
    fn profile_errors_name_the_exact_key() {
        let mut l = lens();
        l.samples[1].focal_px = 1000.0;
        assert_eq!(l.profile().unwrap_err().key, "sample[1].focal_px");
        let mut l = lens();
        l.focal_range_px = [2000.0, 1000.0];
        assert_eq!(l.profile().unwrap_err().key, "focal_range_px");
        let mut l = lens();
        l.principal_point.u = -1.0;
        assert_eq!(l.profile().unwrap_err().key, "principal_point");
        let mut l = lens();
        l.max_valid_radius = 0.0;
        assert_eq!(l.profile().unwrap_err().key, "max_valid_radius");
        let mut l = lens();
        l.samples.clear();
        assert_eq!(l.profile().unwrap_err().key, "sample");
    }

    #[test]
    fn float_bits_and_escaped_strings_round_trip_exactly() {
        for value in [
            0.0,
            -0.0,
            f64::from_bits(1),
            f64::MIN_POSITIVE,
            f64::MAX,
            -f64::MAX,
            1.2345678901234567,
        ] {
            let mut v = venue();
            v.survey_corrections[0].dx_m = value;
            v.fixed_poses[0].frames = vec!["quote\" backslash\\ newline\n null\0".into()];
            let parsed = VenueFile::parse(&v.to_toml().unwrap()).unwrap();
            assert_eq!(parsed.survey_corrections[0].dx_m.to_bits(), value.to_bits());
            assert_eq!(parsed, v);
        }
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

    // ----- venue schema 2 (card MB-01) ------------------------------------

    fn identity6(k: f64) -> [[f64; 6]; 6] {
        let mut m = [[0.0; 6]; 6];
        for (i, row) in m.iter_mut().enumerate() {
            row[i] = k;
        }
        m
    }

    fn wall_plane() -> VenuePlane {
        VenuePlane {
            plane: crate::field::SurfacePlane {
                id: crate::field::PlaneId::new("wall").unwrap(),
                base_a: crate::geometry::SurfacePoint::new(-14.0, -6.0),
                base_b: crate::geometry::SurfacePoint::new(-14.0, 6.0),
                base_z_m: 0.0,
                tilt_rad: std::f64::consts::FRAC_PI_2,
                v_min_m: 0.0,
                v_max_m: 2.0,
            },
            provenance: Provenance::Image,
            evidence: "foot line on the calibrated ground; top edge in 40 frames".into(),
            covariance: identity6(1e-4),
            nets: vec![NetPolygon {
                vertices: vec![
                    crate::geometry::SurfacePoint::new(1.0, 0.5),
                    crate::geometry::SurfacePoint::new(3.0, 0.5),
                    crate::geometry::SurfacePoint::new(3.0, 1.5),
                ],
            }],
        }
    }

    fn wall_marking() -> VenueMarking {
        VenueMarking {
            id: "wall_top".into(),
            class: MarkingClass::Line,
            surface: SurfaceRef::Plane(crate::field::PlaneId::new("wall").unwrap()),
            geometry: MarkingGeometry::Stripe {
                a: crate::geometry::SurfacePoint::new(0.0, 1.95),
                b: crate::geometry::SurfacePoint::new(12.0, 1.95),
                width_m: 0.05,
            },
            verify: true,
        }
    }

    fn venue2() -> VenueFile {
        let mut v = venue();
        v.reference_sideline = SPORT_FRAME.into();
        v.planes = vec![wall_plane()];
        v.venue_markings = vec![
            wall_marking(),
            VenueMarking {
                id: "corner_pad".into(),
                class: MarkingClass::Region,
                surface: SurfaceRef::Ground,
                geometry: MarkingGeometry::Polygon {
                    vertices: vec![
                        crate::geometry::SurfacePoint::new(0.0, 0.0),
                        crate::geometry::SurfacePoint::new(0.0, 1.0),
                        crate::geometry::SurfacePoint::new(1.0, 0.0),
                    ],
                },
                verify: false,
            },
            VenueMarking {
                id: "seam".into(),
                class: MarkingClass::Line,
                surface: SurfaceRef::Ground,
                geometry: MarkingGeometry::Arc {
                    centre: crate::geometry::SurfacePoint::new(2.0, 2.0),
                    radius_m: 1.0,
                    start_rad: 0.5,
                    sweep_rad: -1.0,
                    width_m: 0.05,
                },
                verify: true,
            },
        ];
        v
    }

    #[test]
    fn schema2_venue_round_trips_and_schema1_content_stays_schema1() {
        let v = venue2();
        assert_eq!(v.schema_version(), 2);
        let text = v.to_toml().unwrap();
        assert!(text.starts_with("format = \"notele-venue\"\nschema_version = 2\n"));
        assert!(text.contains("[[plane.net]]"));
        assert_eq!(VenueFile::parse(&text).unwrap(), v);
        assert_eq!(v.to_toml().unwrap(), text);
        // No plane, no venue marking, the schema-1 token: written as 1.
        let mut one = v.clone();
        one.planes.clear();
        one.venue_markings.clear();
        one.reference_sideline = REFERENCE_SIDELINE.into();
        assert_eq!(one, venue());
        assert_eq!(one.schema_version(), 1);
        // Empty lists at schema 2 are explicit keys.
        let mut empty = venue2();
        empty.planes.clear();
        empty.venue_markings.clear();
        let t = empty.to_toml().unwrap();
        assert!(t.contains("\nplane = []\n") && t.contains("\nvenue_marking = []\n"));
        assert_eq!(VenueFile::parse(&t).unwrap(), empty);
    }

    #[test]
    fn schema2_keys_and_token_are_refused_at_schema1() {
        let one = venue().to_toml().unwrap();
        let with_plane = one.replacen("\n[sport]", "plane = []\n\n[sport]", 1);
        let e = VenueFile::parse(&with_plane).unwrap_err();
        assert_eq!(e.key, "plane");
        assert!(e.message.contains("needs schema_version 2"), "{e}");
        let frame = one.replace(REFERENCE_SIDELINE, SPORT_FRAME);
        let e = VenueFile::parse(&frame).unwrap_err();
        assert_eq!(e.key, "reference_sideline");
        assert!(
            e.message.contains("sport-frame needs schema_version 2"),
            "{e}"
        );
        // Schema 3 is read since card MB-04 (its lists are required); 4 is not.
        let three = one.replace("schema_version = 1", "schema_version = 3");
        let e = VenueFile::parse(&three).unwrap_err();
        assert_eq!(e.key, "plane");
        let four = one.replace("schema_version = 1", "schema_version = 4");
        let e = VenueFile::parse(&four).unwrap_err();
        assert_eq!(e.message, "unsupported 4; this build reads 1 and 2 and 3");
        let text = venue2().to_toml().unwrap();
        let e = VenueFile::parse(&text.replace(SPORT_FRAME, "sport-frames")).unwrap_err();
        assert_eq!(e.key, "reference_sideline");
    }

    #[track_caller]
    fn refuses2(v: &VenueFile, key: &str, needle: &str) {
        let text = v
            .to_toml()
            .err()
            .map_or_else(String::new, |e| e.to_string());
        assert!(
            text.starts_with(key) && text.contains(needle),
            "wanted {key}: ...{needle}..., got {text:?}"
        );
    }

    #[test]
    fn venue_planes_check_covariance_provenance_and_nets() {
        let mut v = venue2();
        v.planes[0].covariance[0][1] = 1e-6;
        refuses2(&v, "plane[0].covariance", "symmetric");
        let mut v = venue2();
        v.planes[0].covariance[2][2] = -1e-6;
        refuses2(&v, "plane[0].covariance", "non-negative");
        // Not PSD: a correlation of 2.
        let mut v = venue2();
        v.planes[0].covariance[0][1] = 2e-4;
        v.planes[0].covariance[1][0] = 2e-4;
        refuses2(&v, "plane[0].covariance", "not positive semi-definite");
        // A zero variance needs a zero row.
        let mut v = venue2();
        v.planes[0].covariance[5][5] = 0.0;
        v.planes[0].covariance[5][0] = 1e-6;
        v.planes[0].covariance[0][5] = 1e-6;
        refuses2(&v, "plane[0].covariance", "zero row");
        // Positive semi-definite but singular (perfectly correlated, a
        // fixed tilt) is accepted, at very different scales per entry.
        let mut v = venue2();
        v.planes[0].covariance = identity6(1e-4);
        v.planes[0].covariance[4][4] = 1e-10;
        v.planes[0].covariance[0][2] = 1e-4;
        v.planes[0].covariance[2][0] = 1e-4;
        v.planes[0].covariance[5] = [0.0; 6];
        for row in &mut v.planes[0].covariance {
            row[5] = 0.0;
        }
        let text = v.to_toml().unwrap();
        assert_eq!(VenueFile::parse(&text).unwrap(), v);
        // Nets: inside the extent, 3 to 64 vertices.
        let mut v = venue2();
        v.planes[0].nets[0].vertices[1].y = 2.5;
        refuses2(&v, "plane[0].net[0].vertices", "outside the plane's extent");
        let mut v = venue2();
        v.planes[0].nets[0].vertices.truncate(2);
        refuses2(&v, "plane[0].net[0].vertices", "3 to 64");
        // Plane geometry and ids.
        let mut v = venue2();
        v.planes[0].plane.base_b = v.planes[0].plane.base_a;
        refuses2(&v, "plane[0]", "shorter than");
        let mut v = venue2();
        v.planes[0].plane.tilt_rad = 1.6;
        refuses2(&v, "plane[0]", "tilt");
        let mut v = venue2();
        v.planes.push(wall_plane());
        refuses2(&v, "plane[1].id", "already used");
        let text = venue2().to_toml().unwrap();
        let e =
            VenueFile::parse(&text.replace("provenance = \"image\"", "provenance = \"survey\""))
                .unwrap_err();
        assert_eq!(e.key, "plane[0].provenance");
        let e = VenueFile::parse(&text.replace("id = \"wall\"", "id = \"Wall\"")).unwrap_err();
        assert_eq!(e.key, "plane[0].id");
        let e = VenueFile::parse(&text.replace("evidence = ", "evidence_note = ")).unwrap_err();
        assert_eq!(e.key, "plane[0].evidence");
    }

    #[test]
    fn venue_markings_check_shape_and_ids() {
        let mut v = venue2();
        v.venue_markings.push(wall_marking());
        refuses2(&v, "venue_marking[3].id", "already used");
        let mut v = venue2();
        if let MarkingGeometry::Stripe { width_m, .. } = &mut v.venue_markings[0].geometry {
            *width_m = 0.0;
        }
        refuses2(&v, "venue_marking[0].width_m", "width > 0");
        let mut v = venue2();
        v.venue_markings[1].geometry = MarkingGeometry::Polygon {
            vertices: vec![
                crate::geometry::SurfacePoint::new(0.0, 0.0),
                crate::geometry::SurfacePoint::new(1.0, 0.0),
                crate::geometry::SurfacePoint::new(2.0, 0.0),
            ],
        };
        refuses2(&v, "venue_marking[1].vertices", "no area");
        let text = venue2().to_toml().unwrap();
        let e = VenueFile::parse(&text.replace("surface = \"ground\"", "surface = \"Ground\""))
            .unwrap_err();
        assert_eq!(e.key, "venue_marking[1].surface");
        let e = VenueFile::parse(&text.replace("shape = \"arc\"", "shape = \"ring\"")).unwrap_err();
        assert_eq!(e.key, "venue_marking[2].shape");
    }

    const STATED_SPORT: &str = r#"
format = "notele-sport"
schema_version = 2
id = "stated-test"
name = "Stated frame test"

[[source]]
id = "invented"
edition = "invented"

[units]
m = 1.0

[constants]
half = { value = "20 m", basis = "choice", note = "test" }

[frame]
extent = { x_min = "-half", x_max = "half", y_min = "-half", y_max = "half" }
convention = "stated"
origin_note = "origin at an invented point"

[[plane]]
id = "wall"
base_a = { x = "-14 m", y = "-5 m" }
base_b = { x = "-14 m", y = "5 m" }
base_z = "0 m"
tilt = "pi / 2"
v_min = "0 m"
v_max = "1.5 m"

[[family]]
id = "line_a"
label = "line_a"
class = "line"
shape = "stripe"
a = { x = "0 m", y = "-5 m" }
b = { x = "0 m", y = "5 m" }
width = "0.05 m"
"#;

    fn stated_sport() -> crate::sport::SportDefinition {
        crate::sport::SportDefinition::from_toml_str("stated.toml", STATED_SPORT).unwrap()
    }

    fn centre_sport() -> crate::sport::SportDefinition {
        let text = STATED_SPORT
            .replace("convention = \"stated\"\n", "")
            .replace("origin_note = \"origin at an invented point\"\n", "");
        crate::sport::SportDefinition::from_toml_str("centre.toml", &text).unwrap()
    }

    #[test]
    fn the_sport_frame_token_meets_only_a_stated_sport() {
        let v = venue2();
        assert!(v.field_model(&stated_sport()).is_ok());
        let e = v.field_model(&centre_sport()).unwrap_err();
        assert_eq!(e.key, "reference_sideline");
        assert!(
            e.message
                .contains("sport-frame needs a sport whose [frame] convention is \"stated\""),
            "{e}"
        );
        let mut minus_y = venue2();
        minus_y.reference_sideline = REFERENCE_SIDELINE.into();
        let e = minus_y.field_model(&stated_sport()).unwrap_err();
        assert_eq!(e.key, "reference_sideline");
        assert!(e.message.contains("expected sport-frame"), "{e}");
        // A schema-1 venue with a centre-lines sport: exactly the sport's
        // nominal model on the venue's surface.
        let one = venue();
        let sport = centre_sport();
        assert_eq!(
            one.field_model(&sport).unwrap(),
            sport.field_model(one.surface.clone(), one.revision)
        );
    }

    #[test]
    fn venue_planes_override_by_id_and_venue_markings_join_their_surface() {
        let sport = stated_sport();
        let f = venue2().field_model(&sport).unwrap();
        assert_eq!(f.planes.len(), 1, "the venue's wall replaced the sport's");
        assert_eq!(f.planes[0], wall_plane().plane);
        assert_eq!(sport.planes()[0].length_m(), 10.0);
        let ground: Vec<&str> = f.markings.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ground, ["line_a", "corner_pad", "seam"]);
        assert!(!f.markings[1].verify);
        let MarkingGeometry::Polygon { vertices } = &f.markings[1].geometry else {
            panic!("polygon");
        };
        let a2: f64 = (0..3)
            .map(|k| {
                let (a, b) = (vertices[k], vertices[(k + 1) % 3]);
                a.x * b.y - b.x * a.y
            })
            .sum();
        assert!(a2 > 0.0, "stored counter-clockwise");
        let MarkingGeometry::Arc { sweep_rad, .. } = f.markings[2].geometry else {
            panic!("arc");
        };
        assert!(sweep_rad > 0.0, "stored with a positive sweep");
        assert_eq!(f.plane_markings.len(), 1);
        assert_eq!(f.plane_markings[0].id, "wall_top");
        // A new venue plane is added beside the sport's.
        let mut v = venue2();
        v.planes[0].plane.id = crate::field::PlaneId::new("pad_face").unwrap();
        v.venue_markings[0].surface = SurfaceRef::Plane(v.planes[0].plane.id);
        let f = v.field_model(&sport).unwrap();
        let ids: Vec<&str> = f.planes.iter().map(|p| p.id.as_str()).collect();
        assert_eq!(ids, ["wall", "pad_face"]);
        // On the sport's own wall (10 m long, 1.5 m high) the 12 m line at
        // 1.95 m is off the face.
        let mut v = venue2();
        v.planes.clear();
        let e = v.field_model(&sport).unwrap_err();
        assert_eq!(e.key, "venue_marking[0].shape");
        assert!(e.message.contains("leaves its surface's extent"), "{e}");
        let mut v = venue2();
        v.venue_markings[0].surface =
            SurfaceRef::Plane(crate::field::PlaneId::new("roof").unwrap());
        let e = v.field_model(&sport).unwrap_err();
        assert_eq!(e.key, "venue_marking[0].surface");
        let mut v = venue2();
        v.venue_markings[1].id = "line_a".into();
        let e = v.field_model(&sport).unwrap_err();
        assert_eq!(e.key, "venue_marking[1].id");
    }

    #[test]
    fn non_default_venue_fields_change_the_golden_digest() {
        let base = venue_digest(&venue());
        let mut with_plane = venue();
        with_plane.planes.push(wall_plane());
        let mut with_marking = venue();
        with_marking.venue_markings.push(wall_marking());
        let mut frame = venue();
        frame.reference_sideline = SPORT_FRAME.into();
        for v in [with_plane, with_marking, frame] {
            assert_ne!(venue_digest(&v), base);
        }
    }

    // ----- round 2 (review S3, B3, B4) --------------------------------------

    /// S3: the 6 x 6 check scales each entry by its two standard deviations
    /// before averaging the pair, so a positive semi-definite matrix is
    /// accepted at any finite scale.
    #[test]
    fn covariance6_is_scale_free() {
        // A positive definite pattern with correlations 0.5.
        let base = |k: f64| {
            let mut m = [[0.5 * k; 6]; 6];
            for (i, row) in m.iter_mut().enumerate() {
                row[i] = k;
            }
            m
        };
        let mut v = venue2();
        for e in [-300i32, -200, -100, -20, 0, 20, 100, 200, 300] {
            v.planes[0].covariance = base(10f64.powi(e));
            let t = v.to_toml().unwrap_or_else(|e2| panic!("scale 1e{e}: {e2}"));
            assert_eq!(VenueFile::parse(&t).unwrap(), v, "scale 1e{e}");
        }
        // Subnormal entries.
        v.planes[0].covariance = base(4e-320);
        assert!(v.to_toml().is_ok(), "subnormal scale");
        // Large disparities between parameters (m^2 next to rad^2 and
        // 1e200 next to 1e-200), still correlation 0.5.
        let sd = [1e100, 1e-100, 3.0, 1e-3, 1e150, 1e-150];
        let mut m = [[0.0; 6]; 6];
        for i in 0..6 {
            for j in 0..6 {
                m[i][j] = if i == j {
                    sd[i] * sd[i]
                } else {
                    0.5 * sd[i] * sd[j]
                };
            }
        }
        v.planes[0].covariance = m;
        assert!(v.to_toml().is_ok(), "disparate scales");
        // The review's rank-one matrix of 1e308s.
        v.planes[0].covariance = [[1e308; 6]; 6];
        assert!(v.to_toml().is_ok(), "rank-one 1e308");
        // Still refused: correlation 2 at a huge scale.
        let mut bad = base(1e300);
        bad[0][1] = 2e300;
        bad[1][0] = 2e300;
        v.planes[0].covariance = bad;
        refuses2(&v, "plane[0].covariance", "not positive semi-definite");
    }

    const TOY: &str = include_str!("../../../../data/sports/toy.toml");
    const TOY_PLANES: &str = include_str!("../../../../data/graphics/toy-planes.toml");

    fn toy() -> crate::sport::SportDefinition {
        crate::sport::SportDefinition::from_toml_str("toy.toml", TOY).unwrap()
    }

    /// A schema-2 venue of the toy (centre-lines frame) overriding one plane.
    fn toy_venue(plane: crate::field::SurfacePlane) -> VenueFile {
        let mut v = venue_flat_empty();
        v.planes = vec![VenuePlane {
            plane,
            provenance: Provenance::Image,
            evidence: "synthetic".into(),
            covariance: identity6(1e-6),
            nets: Vec::new(),
        }];
        VenueFile::parse(&v.to_toml().unwrap()).unwrap()
    }

    fn toy_plane(id: &str) -> crate::field::SurfacePlane {
        let t = toy();
        t.planes()
            .iter()
            .find(|p| p.id.as_str() == id)
            .unwrap()
            .clone()
    }

    #[track_caller]
    fn merge_refused(v: &VenueFile, needles: &[&str]) {
        let e = v
            .field_model(&toy())
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        for n in needles {
            assert!(e.contains(n), "wanted '{n}' in {e:?}");
        }
    }

    /// B3: an override that shrinks a plane along u leaves an inherited
    /// marking off it: a located error naming the override and the item.
    #[test]
    fn an_override_shrinking_u_is_refused_naming_the_marking() {
        let mut wall = toy_plane("end_wall");
        // 12 m -> 10 m: wall_cap runs to u = 11.8 m.
        wall.base_b = crate::geometry::SurfacePoint::new(23.0, -4.0);
        merge_refused(&toy_venue(wall), &["plane[0]", "end_wall", "wall_cap"]);
    }

    /// B3: shrinking v leaves the wall cap and the wall outline off it.
    #[test]
    fn an_override_shrinking_v_is_refused_naming_marking_and_graphic() {
        let mut wall = toy_plane("end_wall");
        wall.v_max_m = 1.0;
        merge_refused(&toy_venue(wall), &["plane[0]", "end_wall", "wall_cap"]);
        let mut wall = toy_plane("end_wall");
        // The cap (v 2.4) still fits; the outline's band (v up to 1.72) not.
        wall.v_min_m = 0.6;
        merge_refused(&toy_venue(wall), &["plane[0]", "end_wall", "wall_frame"]);
    }

    /// B3: a state-driven rule graphic that fits the nominal bank over the
    /// marker's range (u 0.95..7.05) but not a 6.5 m override (the bank's
    /// chalk leaves it too; the error lists every item).
    #[test]
    fn an_override_is_checked_over_the_rule_graphics_state_range() {
        let mut bank = toy_plane("bank");
        bank.base_b = crate::geometry::SurfacePoint::new(2.5, 12.0);
        merge_refused(
            &toy_venue(bank),
            &["plane[0]", "bank", "bank_marker", "marker = 20 m"],
        );
    }

    /// B3: moving the base so the plane is shorter leaves a diagonal stripe
    /// marking's painted corner off the face, though its centre line fits.
    #[test]
    fn an_override_moving_the_base_refuses_a_diagonal_stripe() {
        let text = TOY.replace(
            "a = { x = \"0.2 m\", y = \"0.1 m\" }\nb = { x = \"3.8 m\", y = \"0.1 m\" }",
            "a = { x = \"0.2 m\", y = \"0.2 m\" }\nb = { x = \"3.0 m\", y = \"2.8 m\" }",
        );
        let sport = crate::sport::SportDefinition::from_toml_str("diag.toml", &text).unwrap();
        let mut dais = sport.planes()[2].clone();
        // 4 m -> 3.01 m: the stripe's end (u 3.0) fits, its painted corner
        // (u 3.017) does not.
        dais.base_b = crate::geometry::SurfacePoint::new(-26.0, -1.01);
        let e = toy_venue(dais)
            .field_model(&sport)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(e.contains("plane[0]") && e.contains("dais_edge"), "{e:?}");
    }

    /// B4: a venue stripe marking on a plane is checked over its painted
    /// width (the review's 0.2 m stripe centred on v_max), and a zero-length
    /// one is refused; ground venue markings keep the endpoint rule.
    #[test]
    fn venue_plane_stripes_are_checked_over_their_width() {
        let sport = toy();
        let wall = SurfaceRef::Plane(crate::field::PlaneId::new("end_wall").unwrap());
        let stripe = |a: (f64, f64), b: (f64, f64), w: f64, surface| VenueMarking {
            id: "off_width".into(),
            class: MarkingClass::Line,
            surface,
            verify: true,
            geometry: MarkingGeometry::Stripe {
                a: crate::geometry::SurfacePoint::new(a.0, a.1),
                b: crate::geometry::SurfacePoint::new(b.0, b.1),
                width_m: w,
            },
        };
        let mut v = venue_flat_empty();
        v.venue_markings = vec![stripe((1.0, 2.5), (2.0, 2.5), 0.2, wall)];
        let v = VenueFile::parse(&v.to_toml().unwrap()).unwrap();
        assert!(v.field_model(&sport).is_err(), "width over v_max accepted");
        let mut v = venue_flat_empty();
        v.venue_markings = vec![stripe((0.0, 1.0), (0.0, 2.0), 0.1, wall)];
        let v = VenueFile::parse(&v.to_toml().unwrap()).unwrap();
        assert!(v.field_model(&sport).is_err(), "width over u = 0 accepted");
        let mut v = venue_flat_empty();
        v.venue_markings = vec![stripe((1.0, 1.0), (2.0, 1.0), 0.1, wall)];
        let v = VenueFile::parse(&v.to_toml().unwrap()).unwrap();
        assert!(v.field_model(&sport).is_ok(), "inside");
        // The ground keeps its endpoint rule (half the width may lie past the
        // extent's edge, as for every schema-1 marking).
        let mut v = venue_flat_empty();
        v.venue_markings = vec![stripe((-5.0, 10.05), (5.0, 10.05), 0.2, SurfaceRef::Ground)];
        let v = VenueFile::parse(&v.to_toml().unwrap()).unwrap();
        assert!(v.field_model(&sport).is_ok(), "ground endpoint rule");
    }

    /// B3: a graphics file loaded against the venue's sport is checked
    /// against the final planes (the wall logo, u 7..9 m, on a wall the
    /// venue shortens to 8.5 m), and its rule graphics evaluate on them.
    #[test]
    fn graphics_files_against_a_venue_use_its_final_planes() {
        use crate::sport::graphics::GraphicsFile;
        let nominal = toy();
        assert!(GraphicsFile::from_toml_str("g.toml", TOY_PLANES, &nominal).is_ok());
        let mut wall = toy_plane("end_wall");
        wall.base_b = crate::geometry::SurfacePoint::new(23.0, -2.5);
        // The cap (u up to 11.8 m) also leaves an 8.5 m wall: the venue's
        // sport refuses it and names it.
        let e = toy_venue(wall).sport(&nominal).unwrap_err().to_string();
        assert!(
            e.starts_with("plane[0]: plane 'end_wall'") && e.contains("wall_cap"),
            "{e}"
        );
        // With the cap moved in, the venue's sport loads and the graphics
        // file is refused against its wall.
        let text = TOY.replace(
            "b = { x = \"11.8 m\", y = \"2.4 m\" }",
            "b = { x = \"8 m\", y = \"2.4 m\" }",
        );
        let sport = crate::sport::SportDefinition::from_toml_str("toy8.toml", &text).unwrap();
        let mut wall = sport.planes()[0].clone();
        wall.base_b = crate::geometry::SurfacePoint::new(23.0, -2.5);
        let venued = toy_venue(wall).sport(&sport).unwrap();
        assert_eq!(venued.planes()[0].length_m(), 8.5);
        let errs = match GraphicsFile::from_toml_str("g.toml", TOY_PLANES, &venued) {
            Ok(_) => Vec::new(),
            Err(e) => e.errors.iter().map(|x| x.to_string()).collect(),
        };
        assert!(
            errs.iter()
                .any(|m| m.contains("graphic 'wall_logo' leaves plane 'end_wall'")),
            "{errs:?}"
        );
    }

    // ----- venue schema 3 (card MB-04) ------------------------------------

    fn reference_entry() -> ReferenceEntry {
        ReferenceEntry {
            id: "ref-1".into(),
            camera: "cf".into(),
            recording: "venue/cf-pregame".into(),
            recording_sha256: "ab".repeat(32),
            frame: 60,
            pan_rad: -1.5988,
            tilt_rad: 0.0595,
            focal_px: 28618.5,
            k1: -0.0005,
            k2: 0.0,
            principal_point: [961.5, 538.25],
            focal_ratio_range: [0.85, 1.15],
            covariance: [[1e-10, 0.0, 0.0], [0.0, 2e-10, 0.0], [0.0, 0.0, 3e-6]],
            residual_px_rms: 0.31,
            frames: vec!["ann.json#52".into(), "ann.json#56".into()],
            lens_certified: true,
            lens_note: "ground and plane certificates hold at 0.85, 1 and 1.15".into(),
            patches: vec![StillnessPatch {
                u: 100.5,
                v: 200.5,
                size_px: 2,
                texture: 3.0,
                luma: "0000100203ff".into(),
            }],
            patch_exclude: vec![PatchExclude {
                vertices: vec![[0.0, 0.0], [10.0, 0.0], [10.0, 5.0]],
            }],
            floor_e95: Some(FloorE95Map {
                x0_m: -1.0,
                y0_m: -2.0,
                step_m: 0.25,
                nx: 2,
                ny: 1,
                e95_m: vec![0.001, f64::INFINITY],
            }),
            plane_e95: vec![PlaneE95Entry {
                plane: crate::field::PlaneId::new("plate_front").unwrap(),
                verified: true,
                note: "attached to the plate; judged by the matrix".into(),
                map: FloorE95Map {
                    x0_m: 0.0,
                    y0_m: 0.0,
                    step_m: 0.2,
                    nx: 1,
                    ny: 2,
                    e95_m: vec![0.002, 0.004],
                },
            }],
            patch_mean: None,
        }
    }

    #[test]
    fn a_reference_hold_mean_round_trips_and_an_older_file_without_it_loads_unchanged() {
        let mut v = venue2();
        v.references.push(reference_entry());
        // Written before D-083 round 2: no `[reference.patch_mean]`.
        let old = v.to_toml().unwrap();
        assert!(!old.contains("patch_mean"));
        let parsed = VenueFile::parse(&old).unwrap();
        assert_eq!(parsed.references[0].patch_mean, None);
        assert_eq!(parsed, v);
        assert_eq!(parsed.to_toml().unwrap(), old);
        // With the record it round-trips exactly.
        let mut c = [[0.0; 4]; 4];
        for (i, row) in c.iter_mut().enumerate() {
            row[i] = 1e-10 * (i + 1) as f64;
        }
        c[0][1] = -3.5e-11;
        c[1][0] = -3.5e-11;
        v.references[0].patch_mean = Some(PatchMean {
            frames: 41,
            dropped: 2,
            patch_sigma_px: 0.0625,
            motion_covariance: c,
            note: PATCH_MEAN_NOTE.into(),
        });
        let text = v.to_toml().unwrap();
        assert!(text.contains("[reference.patch_mean]\nframes = 41\ndropped = 2\n"));
        assert_eq!(VenueFile::parse(&text).unwrap(), v);
        // A malformed record is refused by key.
        let bad = text.replace("frames = 41", "frames = 0");
        let err = VenueFile::parse(&bad).unwrap_err();
        assert_eq!(err.key, "reference[0].patch_mean.frames");
        let bad = text.replace("patch_sigma_px = 0.0625", "patch_sigma_px = -0.0625");
        assert!(VenueFile::parse(&bad).is_err());
        // Only the first off-diagonal entry flips sign.
        let bad = text.replacen("-3.5e-11", "3.5e-11", 1);
        assert_ne!(bad, text);
        assert!(
            VenueFile::parse(&bad).is_err(),
            "asymmetric covariance accepted"
        );
    }

    #[test]
    fn schema3_references_and_priors_round_trip_and_schema2_stays_2() {
        let base = venue2();
        assert_eq!(base.schema_version(), 2);
        let mut v = base.clone();
        v.references.push(reference_entry());
        v.priors.push(PriorEntry {
            name: "pad-distance".into(),
            target: "backstop_pad".into(),
            value: 15.85,
            sigma: 0.05,
            unit: "m".into(),
            provenance: Provenance::Entered,
        });
        assert_eq!(v.schema_version(), 3);
        let text = v.to_toml().unwrap();
        assert!(text.starts_with("format = \"notele-venue\"\nschema_version = 3\n"));
        assert!(text.contains("[reference.plane_e95.plate_front]"));
        assert_eq!(VenueFile::parse(&text).unwrap(), v);
        // A schema-2 writer never mentions the new keys.
        let old = base.to_toml().unwrap();
        assert!(
            !old.contains("\nreference = ")
                && !old.contains("[[reference]]")
                && !old.contains("\nprior = ")
        );
    }

    #[test]
    fn unverified_plane_maps_fail_closed_and_the_marker_is_required() {
        let mut e = reference_entry().plane_e95[0].clone();
        assert_eq!(e.at(0.0, 0.0), 0.002);
        assert!((e.graphic_e95_m(&[[0.0, 0.0]]) - 1.5 * 0.002).abs() < 1e-15);
        e.verified = false;
        assert_eq!(e.at(0.0, 0.0), f64::INFINITY);
        assert_eq!(e.graphic_e95_m(&[[0.0, 0.0]]), f64::INFINITY);
        assert!(e.gating_map().is_none());
        // Written and read back with the marker; a schema-3 plane map
        // without it is a located load error.
        let mut v = venue2();
        let mut r = reference_entry();
        r.plane_e95[0].verified = false;
        r.plane_e95[0].note = "D-082 finding 4: coverage not established".into();
        v.references.push(r);
        let text = v.to_toml().unwrap();
        assert!(text.contains("verified = false"));
        assert_eq!(VenueFile::parse(&text).unwrap(), v);
        let bad = text.replacen("verified = false\n", "", 1);
        let err = VenueFile::parse(&bad).unwrap_err();
        assert_eq!(
            err.key, "reference[0].plane_e95.plate_front.verified",
            "{err}"
        );
    }

    /// D-082 (j): the reference's gating accessors follow the lens
    /// certificate and the plane marker; the raw maps stay as diagnostics.
    #[test]
    fn an_uncertified_reference_fails_closed_on_every_gating_map() {
        let zone = crate::field::PlaneId::new("plate_front").unwrap();
        let pad = crate::field::PlaneId::new("backstop_pad").unwrap();
        let mut r = reference_entry();
        // In the file's order (by plane id).
        r.plane_e95.insert(
            0,
            PlaneE95Entry {
                plane: pad,
                verified: false,
                note: "D-082 finding 4: coverage not established".into(),
                map: r.plane_e95[0].map.clone(),
            },
        );
        // Certified: the floor and the verified plane gate; the unverified
        // plane does not.
        assert_eq!(r.floor_gating_map(), r.floor_e95.as_ref());
        assert_eq!(r.floor_at(-1.0, -2.0), 0.001);
        assert!((r.floor_graphic_e95_m(&[[-1.0, -2.0]]) - 1.5 * 0.001).abs() < 1e-15);
        assert_eq!(r.plane_gating_map(&zone), Some(&r.plane_e95[1].map));
        assert_eq!(r.plane_at(&zone, 0.0, 0.0), 0.002);
        assert!((r.plane_graphic_e95_m(&zone, &[[0.0, 0.0]]) - 1.5 * 0.002).abs() < 1e-15);
        assert!(r.plane_gating_map(&pad).is_none());
        assert_eq!(r.plane_at(&pad, 0.0, 0.0), f64::INFINITY);
        assert_eq!(r.plane_graphic_e95_m(&pad, &[[0.0, 0.0]]), f64::INFINITY);
        // Uncertified: every gating read is None or infinite, the verified
        // zone plane's included, while the raw maps are kept.
        r.lens_certified = false;
        r.lens_note = "LENS UNCERTIFIED: plane certificate fails at focal ratio 1.15".into();
        assert!(r.floor_gating_map().is_none());
        assert_eq!(r.floor_at(-1.0, -2.0), f64::INFINITY);
        assert_eq!(r.floor_graphic_e95_m(&[[-1.0, -2.0]]), f64::INFINITY);
        for plane in [zone, pad] {
            assert!(r.plane_gating_map(&plane).is_none());
            assert_eq!(r.plane_at(&plane, 0.0, 0.0), f64::INFINITY);
            assert_eq!(r.plane_graphic_e95_m(&plane, &[[0.0, 0.0]]), f64::INFINITY);
        }
        assert!(r.floor_e95.is_some() && r.plane_e95[1].verified);
        // And so after a round trip through the file.
        let mut v = venue2();
        v.references.push(r);
        let text = v.to_toml().unwrap();
        assert!(text.contains("lens_certified = false"));
        let back = VenueFile::parse(&text).unwrap();
        assert_eq!(back, v);
        assert!(back.references[0].floor_gating_map().is_none());
        assert!(back.references[0].plane_gating_map(&zone).is_none());
    }

    #[test]
    fn schema3_keys_are_refused_below_3_and_located_when_malformed() {
        let mut v = venue2();
        v.references.push(reference_entry());
        let text = v.to_toml().unwrap();
        let old = text.replacen("schema_version = 3", "schema_version = 2", 1);
        let e = VenueFile::parse(&old).unwrap_err();
        assert_eq!(e.key, "reference");
        assert!(e.message.contains("schema_version 3"), "{e}");
        let bad = text.replacen(
            "focal_ratio_range = [0.85, 1.15]",
            "focal_ratio_range = [1.05, 1.15]",
            1,
        );
        let e = VenueFile::parse(&bad).unwrap_err();
        assert_eq!(e.key, "reference[0].focal_ratio_range", "{e}");
        let bad = text.replacen(
            "frames = [\"ann.json#52\", \"ann.json#56\"]",
            "frames = []",
            1,
        );
        assert_eq!(
            VenueFile::parse(&bad).unwrap_err().key,
            "reference[0].frames"
        );
        let bad = text.replacen(
            "[reference.plane_e95.plate_front]",
            "[reference.plane_e95.Plate]",
            1,
        );
        assert!(
            VenueFile::parse(&bad)
                .unwrap_err()
                .key
                .starts_with("reference[0].plane_e95")
        );
    }
}
