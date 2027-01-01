use super::codec::{Decode, Table, Value, Writer, filename, hash, quote, relative, require};
use super::*;
use crate::field::{CrownProfile, PlaneId};
use crate::geometry::SurfacePoint;

/// Keys that exist only from venue schema 2 (card MB-01).
const SCHEMA2_KEYS: [&str; 2] = ["plane", "venue_marking"];
/// Keys that exist only from venue schema 3 (card MB-04).
const SCHEMA3_KEYS: [&str; 2] = ["reference", "prior"];

impl VenueFile {
    pub fn parse(text: &str) -> Result<Self, FileError> {
        let (mut t, schema) = Table::root_versions(text, "notele-venue", &VENUE_SCHEMA_VERSIONS)?;
        let revision = t.get("revision")?;
        require(revision >= 1, "revision", "expected revision >= 1")?;
        let written_by = t.get("written_by")?;
        let reference_sideline: String = t.get("reference_sideline")?;
        if schema >= 2 {
            require(
                reference_sideline == REFERENCE_SIDELINE || reference_sideline == SPORT_FRAME,
                "reference_sideline",
                "expected reference-sideline-minus-y or sport-frame (SPEC 4.1)",
            )?;
        } else {
            require(
                reference_sideline == REFERENCE_SIDELINE,
                "reference_sideline",
                "expected reference-sideline-minus-y (SPEC 4.1; sport-frame needs schema_version 2)",
            )?;
        }
        let sport = parse_sport(t.get("sport")?)?;
        let (surface, crown_fit) = parse_surface(t.get("surface")?)?;
        let survey_corrections = t.get::<Vec<SurveyCorrection>>("survey_correction")?;
        let not_verifiable = t.get::<Vec<NotVerifiable>>("not_verifiable")?;
        let lenses = t.get::<Vec<LensReference>>("lens")?;
        let cameras = t.get::<Vec<CameraEntry>>("camera")?;
        let fixed_poses = t.get::<Vec<FixedPoseEntry>>("fixed_pose")?;
        let calibration = parse_calibration(t.get("calibration")?)?;
        let (planes, venue_markings) = if schema >= 2 {
            (
                t.get::<Vec<VenuePlane>>("plane")?,
                t.get::<Vec<VenueMarking>>("venue_marking")?,
            )
        } else {
            if let Some(k) = SCHEMA2_KEYS.iter().find(|k| t.has(k)) {
                return Err(FileError::new(
                    *k,
                    "needs schema_version 2 (this file is schema_version 1)",
                ));
            }
            (Vec::new(), Vec::new())
        };
        let (references, priors) = if schema >= 3 {
            (
                t.get::<Vec<ReferenceEntry>>("reference")?,
                t.get::<Vec<PriorEntry>>("prior")?,
            )
        } else {
            if let Some(k) = SCHEMA3_KEYS.iter().find(|k| t.has(k)) {
                return Err(FileError::new(
                    *k,
                    format!("needs schema_version 3 (this file is schema_version {schema})"),
                ));
            }
            (Vec::new(), Vec::new())
        };
        t.finish()?;
        check_unique(
            references.iter().map(|r| r.id.clone()),
            "reference",
            "reference id",
        )?;
        check_unique(
            planes.iter().map(|p| p.plane.id.to_string()),
            "plane",
            "plane id",
        )?;
        check_unique(
            venue_markings.iter().map(|m| m.id.clone()),
            "venue_marking",
            "venue marking id",
        )?;
        Ok(Self {
            revision,
            written_by,
            sport,
            reference_sideline,
            surface,
            crown_fit,
            survey_corrections,
            not_verifiable,
            lenses,
            cameras,
            fixed_poses,
            calibration,
            planes,
            venue_markings,
            references,
            priors,
        })
    }

    /// The schema this file is written with: 1 unless it has schema-2
    /// content (planes, venue markings or the `sport-frame` token).
    pub fn schema_version(&self) -> u64 {
        if !self.references.is_empty() || !self.priors.is_empty() {
            3
        } else if self.planes.is_empty()
            && self.venue_markings.is_empty()
            && self.reference_sideline == REFERENCE_SIDELINE
        {
            1
        } else {
            2
        }
    }

    pub fn to_toml(&self) -> Result<String, FileError> {
        require(
            self.surface == self.crown_fit.surface,
            "surface.crown_fit",
            "fit surface must equal the adopted surface",
        )?;
        let schema = self.schema_version();
        let mut w = Writer::with_schema("notele-venue", schema);
        w.raw("revision", self.revision);
        w.string("written_by", &self.written_by);
        w.string("reference_sideline", &self.reference_sideline);
        w.empty("survey_correction", self.survey_corrections.is_empty());
        w.empty("not_verifiable", self.not_verifiable.is_empty());
        w.empty("lens", self.lenses.is_empty());
        w.empty("camera", self.cameras.is_empty());
        w.empty("fixed_pose", self.fixed_poses.is_empty());
        if schema >= 2 {
            w.empty("plane", self.planes.is_empty());
            w.empty("venue_marking", self.venue_markings.is_empty());
        }
        if schema >= 3 {
            w.empty("reference", self.references.is_empty());
            w.empty("prior", self.priors.is_empty());
        }
        w.table("sport");
        w.string("file", &self.sport.file);
        w.string("id", &self.sport.id);
        w.string("preset", &self.sport.preset);
        w.raw(
            "params",
            format!(
                "{{{}}}",
                self.sport
                    .params
                    .iter()
                    .map(|(k, v)| format!("{} = {}", quote(k), quote(v)))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
        w.string("field_digest", &self.sport.field_digest);
        w.table("surface");
        match &self.surface {
            SurfaceModel::Flat => w.string("model", "flat"),
            SurfaceModel::Crown(c) => {
                w.string("model", "crown");
                w.float("crown_height_m", c.crown_height_m);
                w.float("half_width_m", c.half_width_m);
            }
            SurfaceModel::Grid(_) => {
                return Err(FileError::new(
                    "surface.model",
                    "schema 1 supports flat or crown, not grid",
                ));
            }
        }
        w.table("surface.crown_fit");
        w.float("height_m", self.crown_fit.height_m);
        w.float("se_m", self.crown_fit.se_m);
        w.raw("adopted", self.crown_fit.adopted);
        for s in &self.survey_corrections {
            w.entry("survey_correction");
            w.string("marking", &s.marking);
            w.float("dx_m", s.dx_m);
            w.float("dy_m", s.dy_m);
        }
        for n in &self.not_verifiable {
            w.entry("not_verifiable");
            w.string("camera", &n.camera);
            w.string("shot", &n.shot);
            w.string("marking", &n.marking);
            w.float("contrast_codes", n.contrast_codes);
            w.float("required_codes", n.required_codes);
        }
        for l in &self.lenses {
            w.entry("lens");
            w.string("id", &l.id);
            w.string("file", &l.file);
            w.string("sha256", &l.sha256);
        }
        for c in &self.cameras {
            w.entry("camera");
            w.string("id", &c.id);
            let p = c.rotation_centre;
            w.array("rotation_centre", &[p.x, p.y, p.z]);
            w.float("roll_rad", c.roll_rad);
            w.float("pitch_rad", c.pitch_rad);
            w.float("nodal_offset_m", c.nodal_offset_m);
            w.array("se", &c.se);
        }
        for p in &self.fixed_poses {
            write_pose(&mut w, p);
        }
        let c = &self.calibration;
        w.table("calibration");
        w.float("residual_px_rms", c.residual_px_rms);
        w.raw("iterations", c.iterations);
        w.raw("dropped_outside_extent", c.dropped_outside_extent);
        w.raw("dropped_outliers", c.dropped_outliers);
        w.raw("skipped_frames", c.skipped_frames);
        w.raw("reflection_points_used", c.reflection_points_used);
        w.strings("notes", &c.notes);
        w.empty("source", c.sources.is_empty());
        for s in &c.sources {
            w.entry("calibration.source");
            w.string("annotations", &s.annotations);
            w.string("clip_sha256", &s.clip_sha256);
            w.string("split", &s.split);
            w.string("role", s.role.as_str());
            w.string("lens", &s.lens);
            if let Some(shot) = &s.shot {
                w.string("shot", shot);
            }
        }
        for p in &self.planes {
            write_plane(&mut w, p);
        }
        for m in &self.venue_markings {
            write_marking(&mut w, m);
        }
        for r in &self.references {
            write_reference(&mut w, r);
        }
        for p in &self.priors {
            w.entry("prior");
            w.string("name", &p.name);
            w.string("target", &p.target);
            w.float("value", p.value);
            w.float("sigma", p.sigma);
            w.string("unit", &p.unit);
            w.string("provenance", p.provenance.as_str());
        }
        // Refuse malformed in-memory entries too, including every non-finite
        // scalar/array element, before any bytes are returned to the caller.
        Self::parse(&w.0)?;
        Ok(w.0)
    }
}

fn parse_sport(mut t: Table) -> Result<SportEntry, FileError> {
    let s = SportEntry {
        file: t.get("file")?,
        id: t.get("id")?,
        preset: t.get("preset")?,
        params: t.get("params")?,
        field_digest: t.get("field_digest")?,
    };
    hash(&s.field_digest, &t.key("field_digest"))?;
    t.finish()?;
    Ok(s)
}

fn parse_surface(mut t: Table) -> Result<(SurfaceModel, CrownFit), FileError> {
    let model: String = t.get("model")?;
    let surface = match model.as_str() {
        "flat" => SurfaceModel::Flat,
        "crown" => {
            let crown_height_m = t.get("crown_height_m")?;
            let half_width_m = t.get("half_width_m")?;
            require(
                half_width_m > 0.0,
                &t.key("half_width_m"),
                "expected positive half width",
            )?;
            SurfaceModel::Crown(CrownProfile {
                crown_height_m,
                half_width_m,
            })
        }
        _ => return Err(FileError::new(t.key("model"), "expected flat or crown")),
    };
    let mut fit: Table = t.get("crown_fit")?;
    let crown_fit = CrownFit {
        height_m: fit.get("height_m")?,
        se_m: fit.get("se_m")?,
        adopted: fit.get("adopted")?,
        surface: surface.clone(),
    };
    require(
        crown_fit.se_m >= 0.0,
        &fit.key("se_m"),
        "expected non-negative standard error",
    )?;
    require(
        crown_fit.adopted == matches!(surface, SurfaceModel::Crown(_)),
        &fit.key("adopted"),
        "adopted must agree with surface.model",
    )?;
    if let SurfaceModel::Crown(c) = &surface {
        require(
            c.crown_height_m == crown_fit.height_m,
            &fit.key("height_m"),
            "must equal surface.crown_height_m when adopted",
        )?;
    }
    fit.finish()?;
    t.finish()?;
    Ok((surface, crown_fit))
}

impl Decode for SurveyCorrection {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let s = Self {
            marking: t.get("marking")?,
            dx_m: t.get("dx_m")?,
            dy_m: t.get("dy_m")?,
        };
        t.finish()?;
        Ok(s)
    }
}
impl Decode for NotVerifiable {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let n = Self {
            camera: t.get("camera")?,
            shot: t.get("shot")?,
            marking: t.get("marking")?,
            contrast_codes: t.get("contrast_codes")?,
            required_codes: t.get("required_codes")?,
        };
        t.finish()?;
        Ok(n)
    }
}
impl Decode for LensReference {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let l = Self {
            id: t.get("id")?,
            file: t.get("file")?,
            sha256: t.get("sha256")?,
        };
        hash(&l.sha256, &t.key("sha256"))?;
        relative(&l.file, &t.key("file"))?;
        t.finish()?;
        Ok(l)
    }
}
impl Decode for CameraEntry {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let c = Self {
            id: t.get("id")?,
            rotation_centre: t.get("rotation_centre")?,
            roll_rad: t.get("roll_rad")?,
            pitch_rad: t.get("pitch_rad")?,
            nodal_offset_m: t.get("nodal_offset_m")?,
            se: t.get("se")?,
        };
        require(
            c.se.iter().all(|s| *s >= 0.0),
            &t.key("se"),
            "expected non-negative standard errors",
        )?;
        t.finish()?;
        Ok(c)
    }
}
impl Decode for FixedPoseEntry {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let p = Self {
            camera: t.get("camera")?,
            shot: t.get("shot")?,
            lens: t.get("lens")?,
            pan_rad: t.get("pan_rad")?,
            tilt_rad: t.get("tilt_rad")?,
            focal_px: t.get("focal_px")?,
            k1: t.get("k1")?,
            k2: t.get("k2")?,
            covariance: t.get("covariance")?,
            markings_matched: t.get("markings_matched")?,
            inliers: t.get("inliers")?,
            residual_px_rms: t.get("residual_px_rms")?,
            iterations: t.get("iterations")?,
            frames: t.get("frames")?,
            held_out_rms_px: t.optional("held_out_rms_px")?,
            patches: t.get("patch")?,
            floor_e95: t
                .optional::<Table>("floor_e95")?
                .map(parse_floor_e95)
                .transpose()?,
        };
        check_covariance(&p.covariance, &t.key("covariance"))?;
        require(
            p.focal_px > 0.0,
            &t.key("focal_px"),
            "expected positive focal length",
        )?;
        require(
            p.residual_px_rms >= 0.0,
            &t.key("residual_px_rms"),
            "expected non-negative RMS",
        )?;
        require(
            p.held_out_rms_px.is_none_or(|r| r >= 0.0),
            &t.key("held_out_rms_px"),
            "expected non-negative RMS",
        )?;
        t.finish()?;
        Ok(p)
    }
}

/// A fixed pose's propagated floor e95 grid (D-054): node values in whole
/// micrometres rounded up, 0 for a node outside the evidenced region.
fn parse_floor_e95(mut t: Table) -> Result<FloorE95Map, FileError> {
    let x0_m: f64 = t.get("x0_m")?;
    let y0_m: f64 = t.get("y0_m")?;
    let step_m: f64 = t.get("step_m")?;
    let nx: u32 = t.get("nx")?;
    let ny: u32 = t.get("ny")?;
    let um: Vec<u64> = t.get("e95_um")?;
    require(step_m > 0.0, &t.key("step_m"), "expected positive step")?;
    require(
        u64::from(nx) * u64::from(ny) == um.len() as u64 && !um.is_empty(),
        &t.key("e95_um"),
        "expected nx * ny values",
    )?;
    t.finish()?;
    Ok(FloorE95Map {
        x0_m,
        y0_m,
        step_m,
        nx,
        ny,
        e95_m: um
            .into_iter()
            .map(|v| {
                if v == 0 {
                    f64::INFINITY
                } else {
                    v as f64 / 1e6
                }
            })
            .collect(),
    })
}

/// A reference's hold mean (D-083 review round 2): at least one frame,
/// a finite non-negative sigma and a finite symmetric covariance with a
/// non-negative diagonal.
fn parse_patch_mean(mut t: Table) -> Result<PatchMean, FileError> {
    let m = PatchMean {
        frames: t.get("frames")?,
        dropped: t.get("dropped")?,
        patch_sigma_px: t.get("patch_sigma_px")?,
        motion_covariance: t.get("motion_covariance")?,
        note: t.get("note")?,
    };
    require(
        m.frames >= 1,
        &t.key("frames"),
        "expected at least one frame",
    )?;
    require(
        m.patch_sigma_px.is_finite() && m.patch_sigma_px >= 0.0,
        &t.key("patch_sigma_px"),
        "expected a finite, non-negative sigma",
    )?;
    let c = &m.motion_covariance;
    let key = t.key("motion_covariance");
    for i in 0..4 {
        require(
            c[i][i].is_finite() && c[i][i] >= 0.0,
            &key,
            "covariance diagonal must be finite and non-negative",
        )?;
        for j in 0..i {
            require(
                c[i][j].is_finite()
                    && (c[i][j] - c[j][i]).abs() <= 1e-12 * c[i][j].abs().max(c[j][i].abs()),
                &key,
                "covariance must be finite and symmetric within 1e-12 relative",
            )?;
        }
    }
    t.finish()?;
    Ok(m)
}

fn check_covariance(m: &[[f64; 3]; 3], key: &str) -> Result<(), FileError> {
    let mut scale = [0.0; 3];
    for i in 0..3 {
        require(m[i][i] > 0.0, key, "covariance diagonal must be positive")?;
        scale[i] = m[i][i].sqrt();
        for j in 0..i {
            require(
                (m[i][j] - m[j][i]).abs() <= 1e-12 * m[i][j].abs().max(m[j][i].abs()),
                key,
                "covariance must be symmetric within 1e-12 relative",
            )?;
        }
    }
    // Cholesky on the diagonally scaled matrix avoids underflow/overflow on
    // tiny/large variances. Keep the original entries unchanged for round trip.
    let mut l = [[0.0; 3]; 3];
    for i in 0..3 {
        for j in 0..=i {
            let a = if i == j {
                1.0
            } else {
                (m[i][j] / scale[i] / scale[j] + m[j][i] / scale[i] / scale[j]) * 0.5
            };
            let sum = a - (0..j).map(|k| l[i][k] * l[j][k]).sum::<f64>();
            if i == j {
                require(
                    sum.is_finite() && sum > 0.0,
                    key,
                    "covariance Cholesky failed (not positive definite)",
                )?;
                l[i][j] = sum.sqrt();
            } else {
                l[i][j] = sum / l[j][j];
            }
        }
    }
    Ok(())
}

impl Decode for StillnessPatch {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let p = Self {
            u: t.get("u")?,
            v: t.get("v")?,
            size_px: t.get("size_px")?,
            texture: t.get("texture")?,
            luma: t.get("luma")?,
        };
        require(
            p.size_px > 0 && p.size_px.is_multiple_of(2),
            &t.key("size_px"),
            "expected positive even patch size",
        )?;
        let len = u64::from(p.size_px)
            .checked_mul(u64::from(p.size_px))
            .and_then(|n| n.checked_mul(3))
            .and_then(|n| usize::try_from(n).ok());
        require(
            len == Some(p.luma.len()),
            &t.key("luma"),
            "expected size_px^2 samples, three hex digits each",
        )?;
        require(
            p.luma
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            &t.key("luma"),
            "expected lowercase hexadecimal digits",
        )?;
        require(
            p.luma
                .as_bytes()
                .as_chunks::<3>()
                .0
                .iter()
                .all(|s| s[0] <= b'3'),
            &t.key("luma"),
            "10-bit sample exceeds 1023",
        )?;
        t.finish()?;
        Ok(p)
    }
}

fn parse_calibration(mut t: Table) -> Result<CalibrationSummary, FileError> {
    let c = CalibrationSummary {
        residual_px_rms: t.get("residual_px_rms")?,
        iterations: t.get("iterations")?,
        dropped_outside_extent: t.get("dropped_outside_extent")?,
        dropped_outliers: t.get("dropped_outliers")?,
        skipped_frames: t.get("skipped_frames")?,
        reflection_points_used: t.get("reflection_points_used")?,
        notes: t.get("notes")?,
        sources: t.get("source")?,
    };
    require(
        c.residual_px_rms >= 0.0,
        &t.key("residual_px_rms"),
        "expected non-negative RMS",
    )?;
    t.finish()?;
    Ok(c)
}
impl Decode for SourceEntry {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let s = Self {
            annotations: t.get("annotations")?,
            clip_sha256: t.get("clip_sha256")?,
            split: t.get("split")?,
            role: t.get("role")?,
            lens: t.get("lens")?,
            shot: t.optional("shot")?,
        };
        filename(&s.annotations, &t.key("annotations"))?;
        hash(&s.clip_sha256, &t.key("clip_sha256"))?;
        require(
            matches!(s.split.as_str(), "tuning" | "held-out"),
            &t.key("split"),
            "expected tuning or held-out",
        )?;
        // Provenance permits an absent shot even for a locked source; only
        // the input plan requires locked-shot grouping.
        t.finish()?;
        Ok(s)
    }
}

fn write_pose(w: &mut Writer, p: &FixedPoseEntry) {
    w.entry("fixed_pose");
    w.string("camera", &p.camera);
    w.string("shot", &p.shot);
    w.string("lens", &p.lens);
    w.float("pan_rad", p.pan_rad);
    w.float("tilt_rad", p.tilt_rad);
    w.float("focal_px", p.focal_px);
    w.float("k1", p.k1);
    w.float("k2", p.k2);
    w.array("covariance", &p.covariance);
    w.raw("markings_matched", p.markings_matched);
    w.raw("inliers", p.inliers);
    w.float("residual_px_rms", p.residual_px_rms);
    w.raw("iterations", p.iterations);
    w.strings("frames", &p.frames);
    if let Some(r) = p.held_out_rms_px {
        w.float("held_out_rms_px", r);
    }
    w.empty("patch", p.patches.is_empty());
    if let Some(m) = &p.floor_e95 {
        write_e95(w, "fixed_pose.floor_e95", m);
    }
    for patch in &p.patches {
        write_patch(w, "fixed_pose.patch", patch);
    }
}

fn write_patch(w: &mut Writer, key: &str, patch: &StillnessPatch) {
    w.entry(key);
    w.float("u", patch.u);
    w.float("v", patch.v);
    w.raw("size_px", patch.size_px);
    w.float("texture", patch.texture);
    w.string("luma", &patch.luma);
}

fn write_e95(w: &mut Writer, key: &str, m: &FloorE95Map) {
    w.table(key);
    w.float("x0_m", m.x0_m);
    w.float("y0_m", m.y0_m);
    w.float("step_m", m.step_m);
    w.raw("nx", m.nx);
    w.raw("ny", m.ny);
    let um: Vec<u64> = m
        .e95_m
        .iter()
        .map(|v| {
            if v.is_finite() && *v >= 0.0 {
                // Round up (a value already whole in micrometres up to
                // float noise stays), never to the "not evidenced" 0.
                let x = v * 1e6;
                let r = x.round();
                let up = if (x - r).abs() <= 1e-6 * r.max(1.0) {
                    r
                } else {
                    x.ceil()
                };
                (up as u64).max(1)
            } else {
                0
            }
        })
        .collect();
    w.array("e95_um", &um);
}

fn write_reference(w: &mut Writer, r: &ReferenceEntry) {
    w.entry("reference");
    w.string("id", &r.id);
    w.string("camera", &r.camera);
    w.string("recording", &r.recording);
    w.string("recording_sha256", &r.recording_sha256);
    w.raw("frame", r.frame);
    w.float("pan_rad", r.pan_rad);
    w.float("tilt_rad", r.tilt_rad);
    w.float("focal_px", r.focal_px);
    w.float("k1", r.k1);
    w.float("k2", r.k2);
    w.array("principal_point", &r.principal_point);
    w.array("focal_ratio_range", &r.focal_ratio_range);
    w.array("covariance", &r.covariance);
    w.float("residual_px_rms", r.residual_px_rms);
    w.strings("frames", &r.frames);
    w.raw("lens_certified", r.lens_certified);
    w.string("lens_note", &r.lens_note);
    w.empty("patch", r.patches.is_empty());
    w.empty("patch_exclude", r.patch_exclude.is_empty());
    if let Some(m) = &r.floor_e95 {
        write_e95(w, "reference.floor_e95", m);
    }
    for e in &r.plane_e95 {
        write_e95(w, &format!("reference.plane_e95.{}", e.plane), &e.map);
        w.raw("verified", e.verified);
        w.string("note", &e.note);
    }
    if let Some(m) = &r.patch_mean {
        w.table("reference.patch_mean");
        w.raw("frames", m.frames);
        w.raw("dropped", m.dropped);
        w.float("patch_sigma_px", m.patch_sigma_px);
        w.array("motion_covariance", &m.motion_covariance);
        w.string("note", &m.note);
    }
    for p in &r.patches {
        write_patch(w, "reference.patch", p);
    }
    for e in &r.patch_exclude {
        w.entry("reference.patch_exclude");
        w.array("vertices", &e.vertices);
    }
}

impl Decode for ReferenceEntry {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let mut plane_e95 = Vec::new();
        if let Some(mut grids) = t.optional::<Table>("plane_e95")? {
            for id in grids.keys() {
                let plane = PlaneId::new(&id).ok_or_else(|| {
                    FileError::new(
                        grids.key(&id),
                        "expected a plane id ([a-z0-9_]+, at most 32 characters)",
                    )
                })?;
                let mut grid = grids.get::<Table>(&id)?;
                let verified: bool = grid.get("verified")?;
                let note: String = grid.get("note")?;
                plane_e95.push(PlaneE95Entry {
                    plane,
                    map: parse_floor_e95(grid)?,
                    verified,
                    note,
                });
            }
            grids.finish()?;
        }
        let r = Self {
            id: t.get("id")?,
            camera: t.get("camera")?,
            recording: t.get("recording")?,
            recording_sha256: t.get("recording_sha256")?,
            frame: t.get("frame")?,
            pan_rad: t.get("pan_rad")?,
            tilt_rad: t.get("tilt_rad")?,
            focal_px: t.get("focal_px")?,
            k1: t.get("k1")?,
            k2: t.get("k2")?,
            principal_point: t.get("principal_point")?,
            focal_ratio_range: t.get("focal_ratio_range")?,
            covariance: t.get("covariance")?,
            residual_px_rms: t.get("residual_px_rms")?,
            frames: t.get("frames")?,
            lens_certified: t.get("lens_certified")?,
            lens_note: t.get("lens_note")?,
            patches: t.get("patch")?,
            patch_exclude: t.get("patch_exclude")?,
            floor_e95: t
                .optional::<Table>("floor_e95")?
                .map(parse_floor_e95)
                .transpose()?,
            plane_e95,
            patch_mean: t
                .optional::<Table>("patch_mean")?
                .map(parse_patch_mean)
                .transpose()?,
        };
        require(
            !r.id.is_empty() && r.id.bytes().all(|b| b.is_ascii_graphic()),
            &t.key("id"),
            "expected a non-empty id without spaces",
        )?;
        relative(&r.recording, &t.key("recording"))?;
        hash(&r.recording_sha256, &t.key("recording_sha256"))?;
        require(
            r.focal_px > 0.0,
            &t.key("focal_px"),
            "expected positive focal length",
        )?;
        require(
            r.focal_ratio_range[0] > 0.0
                && r.focal_ratio_range[0] < 1.0
                && r.focal_ratio_range[1] > 1.0,
            &t.key("focal_ratio_range"),
            "expected 0 < lo < 1 < hi",
        )?;
        check_covariance(&r.covariance, &t.key("covariance"))?;
        require(
            r.residual_px_rms >= 0.0,
            &t.key("residual_px_rms"),
            "expected non-negative RMS",
        )?;
        require(
            !r.frames.is_empty(),
            &t.key("frames"),
            "expected at least one accumulated frame",
        )?;
        require(
            r.patches.len() <= 64,
            &t.key("patch"),
            "expected at most 64 registration patches",
        )?;
        check_unique(
            r.plane_e95.iter().map(|e| e.plane.to_string()),
            &t.key("plane_e95"),
            "plane id",
        )?;
        t.finish()?;
        Ok(r)
    }
}

impl Decode for PatchExclude {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let vertices: Vec<[f64; 2]> = t.get("vertices")?;
        require(
            (3..=MAX_VERTICES).contains(&vertices.len()),
            &t.key("vertices"),
            "expected 3 to 64 vertices",
        )?;
        t.finish()?;
        Ok(Self { vertices })
    }
}

impl Decode for PriorEntry {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let p = Self {
            name: t.get("name")?,
            target: t.get("target")?,
            value: t.get("value")?,
            sigma: t.get("sigma")?,
            unit: t.get("unit")?,
            provenance: t.get("provenance")?,
        };
        require(
            !p.name.is_empty() && !p.target.is_empty(),
            key,
            "expected a name and a target",
        )?;
        require(p.sigma > 0.0, &t.key("sigma"), "expected a positive sigma")?;
        require(
            matches!(p.unit.as_str(), "m" | "rad"),
            &t.key("unit"),
            "expected m or rad",
        )?;
        require(
            p.provenance != Provenance::Image,
            &t.key("provenance"),
            "a prior is entered or measured, not image",
        )?;
        t.finish()?;
        Ok(p)
    }
}

fn check_unique(ids: impl Iterator<Item = String>, key: &str, what: &str) -> Result<(), FileError> {
    let mut seen = std::collections::BTreeSet::new();
    for (i, id) in ids.enumerate() {
        if !seen.insert(id.clone()) {
            return Err(FileError::new(
                format!("{key}[{i}].id"),
                format!("{what} '{id}' is already used"),
            ));
        }
    }
    Ok(())
}

fn point2(v: [f64; 2]) -> SurfacePoint {
    SurfacePoint::new(v[0], v[1])
}

/// Most vertices of a net polygon or a venue marking's polygon.
const MAX_VERTICES: usize = 64;

impl Decode for NetPolygon {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let vertices: Vec<[f64; 2]> = t.get("vertices")?;
        require(
            (3..=MAX_VERTICES).contains(&vertices.len()),
            &t.key("vertices"),
            "expected 3 to 64 vertices",
        )?;
        t.finish()?;
        Ok(Self {
            vertices: vertices.into_iter().map(point2).collect(),
        })
    }
}

impl Decode for Provenance {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match String::decode(value, key)?.as_str() {
            "image" => Ok(Self::Image),
            "entered" => Ok(Self::Entered),
            "measured" => Ok(Self::Measured),
            _ => Err(FileError::new(key, "expected image, entered or measured")),
        }
    }
}

impl Decode for VenuePlane {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let id: String = t.get("id")?;
        let id = PlaneId::new(&id).ok_or_else(|| {
            FileError::new(
                t.key("id"),
                "expected a plane id ([a-z0-9_]+, at most 32 characters)",
            )
        })?;
        let plane = SurfacePlane {
            id,
            base_a: point2(t.get("base_a")?),
            base_b: point2(t.get("base_b")?),
            base_z_m: t.get("base_z_m")?,
            tilt_rad: t.get("tilt_rad")?,
            v_min_m: t.get("v_min_m")?,
            v_max_m: t.get("v_max_m")?,
        };
        plane
            .check()
            .map_err(|e| FileError::new(key, e.to_string()))?;
        let p = Self {
            plane,
            provenance: t.get("provenance")?,
            evidence: t.get("evidence")?,
            covariance: t.get("covariance")?,
            nets: t.get("net")?,
        };
        check_covariance6(&p.covariance, &t.key("covariance"))?;
        let e = p.plane.extent();
        for (i, n) in p.nets.iter().enumerate() {
            require(
                n.vertices.iter().all(|q| {
                    q.x >= e.x_min_m && q.x <= e.x_max_m && q.y >= e.y_min_m && q.y <= e.y_max_m
                }),
                &format!("{}[{i}].vertices", t.key("net")),
                "net vertex outside the plane's extent (u 0..length, v v_min..v_max)",
            )?;
        }
        t.finish()?;
        Ok(p)
    }
}

/// Symmetric within `1e-12 * max(|a_ij|, |a_ji|)` and positive
/// semi-definite: a zero variance needs a zero row and column; the rest,
/// scaled to a unit diagonal, must pass Cholesky after a `1e-9` jitter on
/// the diagonal (so only a negative eigenvalue below `-1e-9` of the
/// correlation scale is refused). Order `[a_x, a_y, b_x, b_y, z0, tilt]`.
fn check_covariance6(m: &[[f64; 6]; 6], key: &str) -> Result<(), FileError> {
    const JITTER: f64 = 1e-9;
    for i in 0..6 {
        require(
            m[i][i] >= 0.0,
            key,
            "covariance diagonal must be non-negative",
        )?;
        for j in 0..i {
            require(
                (m[i][j] - m[j][i]).abs() <= 1e-12 * m[i][j].abs().max(m[j][i].abs()),
                key,
                "covariance must be symmetric within 1e-12 relative",
            )?;
        }
    }
    let live: Vec<usize> = (0..6).filter(|&i| m[i][i] > 0.0).collect();
    for i in (0..6).filter(|i| !live.contains(i)) {
        require(
            (0..6).all(|j| m[i][j] == 0.0 && m[j][i] == 0.0),
            key,
            "covariance with a zero variance needs a zero row (not positive semi-definite)",
        )?;
    }
    let n = live.len();
    let mut l = vec![vec![0.0; n]; n];
    for a in 0..n {
        for b in 0..=a {
            let (i, j) = (live[a], live[b]);
            let s = if a == b {
                1.0 + JITTER
            } else {
                // Each entry scaled by both deviations before the pair is
                // averaged (as the 3 x 3 check does), so no intermediate
                // overflows or underflows at any finite scale.
                let (si, sj) = (m[i][i].sqrt(), m[j][j].sqrt());
                (m[i][j] / si / sj + m[j][i] / si / sj) * 0.5
            };
            let sum = s - (0..b).map(|k| l[a][k] * l[b][k]).sum::<f64>();
            if a == b {
                require(
                    sum.is_finite() && sum > 0.0,
                    key,
                    "covariance is not positive semi-definite (Cholesky failed)",
                )?;
                l[a][b] = sum.sqrt();
            } else {
                l[a][b] = sum / l[b][b];
            }
        }
    }
    Ok(())
}

impl Decode for VenueMarking {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let id: String = t.get("id")?;
        require(
            !id.is_empty() && id.bytes().all(|b| b.is_ascii_graphic()),
            &t.key("id"),
            "expected a non-empty id without spaces",
        )?;
        let class_s: String = t.get("class")?;
        let class = match class_s.as_str() {
            "line" => MarkingClass::Line,
            "short_mark" => MarkingClass::ShortMark,
            "glyph" => MarkingClass::Glyph,
            "region" => MarkingClass::Region,
            _ => {
                return Err(FileError::new(
                    t.key("class"),
                    "expected line, short_mark, glyph or region",
                ));
            }
        };
        let surface_s: String = t.get("surface")?;
        let surface =
            if surface_s == "ground" {
                SurfaceRef::Ground
            } else {
                SurfaceRef::Plane(PlaneId::new(&surface_s).ok_or_else(|| {
                    FileError::new(t.key("surface"), "expected ground or a plane id")
                })?)
            };
        let verify = t.get("verify")?;
        let shape: String = t.get("shape")?;
        let geometry = match shape.as_str() {
            "stripe" => {
                let (a, b) = (point2(t.get("a")?), point2(t.get("b")?));
                let width_m: f64 = t.get("width_m")?;
                require(width_m > 0.0, &t.key("width_m"), "expected width > 0")?;
                require(a.distance(b) > 0.0, &t.key("b"), "stripe has zero length")?;
                MarkingGeometry::Stripe { a, b, width_m }
            }
            "polygon" => {
                let vertices: Vec<[f64; 2]> = t.get("vertices")?;
                require(
                    (3..=MAX_VERTICES).contains(&vertices.len()),
                    &t.key("vertices"),
                    "expected 3 to 64 vertices",
                )?;
                let vertices: Vec<SurfacePoint> = vertices.into_iter().map(point2).collect();
                let n = vertices.len();
                let area2: f64 = (0..n)
                    .map(|k| {
                        let (a, b) = (vertices[k], vertices[(k + 1) % n]);
                        a.x * b.y - b.x * a.y
                    })
                    .sum();
                require(
                    (area2 / 2.0).abs() >= 1e-9,
                    &t.key("vertices"),
                    "polygon encloses no area",
                )?;
                MarkingGeometry::Polygon { vertices }
            }
            "arc" => {
                let g = MarkingGeometry::Arc {
                    centre: point2(t.get("centre")?),
                    radius_m: t.get("radius_m")?,
                    start_rad: t.get("start_rad")?,
                    sweep_rad: t.get("sweep_rad")?,
                    width_m: t.get("width_m")?,
                };
                if let Some(Err(e)) = g.arc_band() {
                    return Err(FileError::new(key, e.to_string()));
                }
                g
            }
            _ => {
                return Err(FileError::new(
                    t.key("shape"),
                    "expected stripe, polygon or arc",
                ));
            }
        };
        t.finish()?;
        Ok(Self {
            id,
            class,
            surface,
            geometry,
            verify,
        })
    }
}

fn write_plane(w: &mut Writer, p: &VenuePlane) {
    let q = &p.plane;
    w.entry("plane");
    w.string("id", q.id.as_str());
    w.array("base_a", &[q.base_a.x, q.base_a.y]);
    w.array("base_b", &[q.base_b.x, q.base_b.y]);
    w.float("base_z_m", q.base_z_m);
    w.float("tilt_rad", q.tilt_rad);
    w.float("v_min_m", q.v_min_m);
    w.float("v_max_m", q.v_max_m);
    w.string("provenance", p.provenance.as_str());
    w.string("evidence", &p.evidence);
    w.array("covariance", &p.covariance);
    w.empty("net", p.nets.is_empty());
    for n in &p.nets {
        w.entry("plane.net");
        let v: Vec<[f64; 2]> = n.vertices.iter().map(|q| [q.x, q.y]).collect();
        w.array("vertices", &v);
    }
}

fn write_marking(w: &mut Writer, m: &VenueMarking) {
    w.entry("venue_marking");
    w.string("id", &m.id);
    w.string("class", crate::field::digest::class_name(m.class));
    w.string(
        "surface",
        match &m.surface {
            SurfaceRef::Ground => "ground",
            SurfaceRef::Plane(id) => id.as_str(),
        },
    );
    w.raw("verify", m.verify);
    match &m.geometry {
        MarkingGeometry::Stripe { a, b, width_m } => {
            w.string("shape", "stripe");
            w.array("a", &[a.x, a.y]);
            w.array("b", &[b.x, b.y]);
            w.float("width_m", *width_m);
        }
        MarkingGeometry::Polygon { vertices } => {
            w.string("shape", "polygon");
            let v: Vec<[f64; 2]> = vertices.iter().map(|q| [q.x, q.y]).collect();
            w.array("vertices", &v);
        }
        MarkingGeometry::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => {
            w.string("shape", "arc");
            w.array("centre", &[centre.x, centre.y]);
            w.float("radius_m", *radius_m);
            w.float("start_rad", *start_rad);
            w.float("sweep_rad", *sweep_rad);
            w.float("width_m", *width_m);
        }
    }
}
