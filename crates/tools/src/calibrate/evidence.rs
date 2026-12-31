//! Shared, read-only held-out loading and truth sampling. No fit lives here.
use super::{input, observe, output};
use crate::annotate::{
    self,
    check::{FieldIndex, SynthTruth},
    format::{self, Annotations, Split, SportRef},
};
use notele_core::camera::{CameraModel, LensProfile, Projection};
use notele_core::field::{Surface, SurfaceModel};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use notele_core::sport::SportDefinition;
use notele_core::venue::file::{FixedPoseEntry, LensFile, SourceEntry, VenueFile};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub struct EvidenceSet {
    pub venue: VenueFile,
    pub lenses: BTreeMap<String, LensFile>,
    /// The venue's sport: the binding's nominal sport with the venue's
    /// final planes (`VenueFile::sport`).
    pub sport: SportDefinition,
    /// The nominal sport's identity, which annotations record.
    pub identity: SportRef,
    pub idx: FieldIndex,
    pub dir: PathBuf,
}

impl EvidenceSet {
    pub fn open(venue: &Path, dir: &Path) -> Result<Self, String> {
        let v = VenueFile::parse(&input::text(venue)?).map_err(|e| e.to_string())?;
        if v.cameras.len() != 1 {
            return Err("calibration evidence needs exactly one camera".into());
        }
        if !v.survey_corrections.is_empty() {
            return Err("survey corrections are schema-only; cannot evaluate them yet".into());
        }
        // The binding names the nominal sport: its id and field digest are
        // checked against it (and annotations keep its identity), then the
        // venue's planes replace the sport's and every plane item is
        // re-checked against them (`VenueFile::sport`, like render
        // startup; review R2-S2), so the stored sport, its marking index
        // and any graphics file loaded against it use the final planes.
        let (nominal, identity) = input::sport(&v.sport)?;
        let sport = v
            .sport(&nominal)
            .map_err(|e| format!("{}: {e}", venue.display()))?;
        let mut lenses = BTreeMap::new();
        for l in &v.lenses {
            let path = venue.parent().unwrap_or(Path::new(".")).join(&l.file);
            if crate::fileio::sha256(&path)? != l.sha256 {
                return Err(format!(
                    "{}: lens.sha256 differs from file bytes",
                    path.display()
                ));
            }
            let file = LensFile::parse(&input::text(&path)?).map_err(|e| e.to_string())?;
            if file.id != l.id || lenses.contains_key(&l.id) {
                return Err(format!(
                    "{}: duplicate or mismatched lens.id",
                    path.display()
                ));
            }
            notele_core::venue::solve::check_profile_corners(
                &file.profile().map_err(|e| e.to_string())?,
            )
            .map_err(|e| format!("{}: invalid lens corners: {e:?}", l.id))?;
            lenses.insert(l.id.clone(), file);
        }
        let idx = annotate::field_index(&sport);
        Ok(Self {
            venue: v,
            lenses,
            sport,
            identity,
            idx,
            dir: dir.to_path_buf(),
        })
    }

    pub fn profile(&self, id: &str) -> Result<LensProfile, String> {
        self.lenses
            .get(id)
            .ok_or_else(|| format!("unknown lens {id}"))?
            .profile()
            .map_err(|e| e.to_string())
    }

    pub fn annotation(&self, source: &SourceEntry, split: Split) -> Result<Annotations, String> {
        if source.split != split.as_str() {
            return Err(format!(
                "{}: refusing {} source; need {}",
                source.annotations,
                source.split,
                split.as_str()
            ));
        }
        let ann = format::read(&self.dir.join(&source.annotations))?;
        input::check_annotation(&source.annotations, &ann, &self.identity)?;
        if ann.split != Some(split) {
            return Err(format!(
                "{}: refusing {:?} annotations; need {}",
                source.annotations,
                ann.split,
                split.as_str()
            ));
        }
        if ann.clip.sha256 != source.clip_sha256 {
            return Err(format!(
                "{}: clip.sha256 differs from venue source",
                source.annotations
            ));
        }
        let path = input::clip_path(&self.dir, &ann);
        let video = if path.is_dir() {
            path.join("clip.mov")
        } else {
            path
        };
        if crate::fileio::sha256(&video)? != ann.clip.sha256 {
            return Err(format!(
                "{}: clip.sha256 differs from file bytes (D-043)",
                source.annotations
            ));
        }
        if ann.frames.is_empty() {
            return Err(format!("{}: no annotated frames", source.annotations));
        }
        if self.profile(&source.lens)?.raster
            != (notele_core::geometry::ImageSize {
                width: ann.clip.width,
                height: ann.clip.height,
            })
        {
            return Err(format!(
                "{}: clip raster differs from lens",
                source.annotations
            ));
        }
        Ok(ann)
    }

    pub fn held_out(&self) -> Result<Vec<(SourceEntry, Annotations)>, String> {
        // Filter provenance BEFORE opening anything: tuning files need not exist.
        let files = self
            .venue
            .calibration
            .sources
            .iter()
            .filter(|s| s.split == "held-out")
            .map(|s| self.annotation(s, Split::HeldOut).map(|a| (s.clone(), a)))
            .collect::<Result<Vec<_>, _>>()?;
        if files.is_empty() {
            return Err(
                "no held-out annotation files; tuning files are refused for evaluation".into(),
            );
        }
        Ok(files)
    }

    pub fn fixed(&self, source: &SourceEntry) -> Result<&FixedPoseEntry, String> {
        self.venue
            .fixed_poses
            .iter()
            .find(|p| {
                Some(&p.shot) == source.shot.as_ref()
                    && p.lens == source.lens
                    && p.camera == self.venue.cameras[0].id
            })
            .ok_or_else(|| {
                format!(
                    "{}: no fixed pose for shot {:?} on lens {}",
                    source.annotations, source.shot, source.lens
                )
            })
    }

    pub fn fixed_camera(&self, source: &SourceEntry) -> Result<CameraModel, String> {
        let p = self.fixed(source)?;
        let mount = self
            .venue
            .camera_mount(&p.camera)
            .ok_or("unknown fixed camera")?;
        let mut cam = CameraModel::from_profile(mount, &self.profile(&p.lens)?, p.ptz())
            .ok_or("fixed pose outside lens profile")?;
        cam.pose.distortion = p.distortion();
        Ok(cam)
    }

    pub fn truth(&self, ann: &Annotations) -> Result<Option<SynthTruth>, String> {
        let path = input::clip_path(&self.dir, ann);
        let truth = SynthTruth::open(&path)?;
        if path.is_dir() && truth.is_none() {
            return Err(format!(
                "{}: synthetic directory has missing or invalid clip.json/truth.jsonl; cannot label it court evidence",
                path.display()
            ));
        }
        Ok(truth)
    }
}

#[derive(Clone, Debug, Default)]
pub struct SampleTally {
    pub n: usize,
    pub squares: f64,
    pub max: f64,
}
impl SampleTally {
    pub fn add(&mut self, value: f64) {
        self.n += 1;
        self.squares += value * value;
        self.max = self.max.max(value.abs());
    }
    pub fn merge(&mut self, other: &Self) {
        self.n += other.n;
        self.squares += other.squares;
        self.max = self.max.max(other.max);
    }
    pub fn rms(&self) -> f64 {
        if self.n == 0 {
            f64::INFINITY
        } else {
            (self.squares / self.n as f64).sqrt()
        }
    }
}

pub fn in_view(cam: &CameraModel, p: ImagePoint) -> bool {
    p.u >= 0.0
        && p.v >= 0.0
        && p.u < f64::from(cam.raster.width)
        && p.v < f64::from(cam.raster.height)
}

/// Exact 0.25 m stations plus the endpoint (never a coarser equal-interval grid).
pub fn sample_xy(idx: &FieldIndex, boxes: &[(f64, f64, f64, f64)]) -> Vec<SurfacePoint> {
    let mut out = Vec::new();
    for c in idx.markings.iter().filter_map(|m| m.centre_line()) {
        let length = output::curve_length(c);
        let steps = (length / 0.25).ceil() as usize;
        for i in 0..=steps {
            let p = c.point((i as f64 * 0.25 / length).min(1.0));
            out.push(SurfacePoint::new(p.0, p.1));
        }
    }
    out.extend(box_xy(boxes));
    out
}

/// 0.25 m stations round each box's perimeter (corners included).
pub fn box_xy(boxes: &[(f64, f64, f64, f64)]) -> Vec<SurfacePoint> {
    let mut out = Vec::new();
    for &(x0, y0, x1, y1) in boxes {
        let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1), (x0, y0)];
        for edge in corners.windows(2) {
            let length = (edge[1].0 - edge[0].0).hypot(edge[1].1 - edge[0].1);
            for i in 0..=(length / 0.25).ceil() as usize {
                let t = (i as f64 * 0.25 / length).min(1.0);
                out.push(SurfacePoint::new(
                    edge[0].0 + t * (edge[1].0 - edge[0].0),
                    edge[0].1 + t * (edge[1].1 - edge[0].1),
                ));
            }
        }
    }
    out
}

pub fn true_errors(
    recovered: &CameraModel,
    surface: &SurfaceModel,
    truth: &SynthTruth,
    frame: u32,
    samples: &[SurfacePoint],
    masks: &annotate::format::FrameAnn,
) -> Result<(SampleTally, SampleTally), String> {
    let cam = truth
        .camera(frame)
        .ok_or_else(|| format!("frame {frame}: no synthetic truth"))?;
    let mut px = SampleTally::default();
    let mut inches = SampleTally::default();
    for &xy in samples {
        let Some(expected) = cam
            .project(truth.surface.point(xy))
            .filter(|p| in_view(cam, *p))
        else {
            continue;
        };
        if masks
            .occluders
            .iter()
            .any(|p| observe::in_polygon(expected.u, expected.v, &p.vertices))
        {
            continue;
        }
        let actual = recovered
            .project(surface.point(xy))
            .ok_or("visible truth sample cannot be projected by recovered calibration")?;
        let under = truth
            .surface
            .intersect(
                &cam.pixel_ray(actual)
                    .ok_or("drawn sample has no truth ray")?,
            )
            .ok_or("drawn sample has no truth surface intersection")?;
        px.add(actual.distance(expected));
        inches.add((under.x - xy.x).hypot(under.y - xy.y) / 0.0254);
    }
    if px.n == 0 {
        return Err(format!(
            "frame {frame}: no visible 0.25 m samples; cannot pass an empty measurement"
        ));
    }
    Ok((px, inches))
}

pub fn verdict(pass: bool) -> &'static str {
    if pass { "PASS" } else { "FAIL" }
}
