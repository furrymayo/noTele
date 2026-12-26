use super::codec::{Decode, Table, Value, Writer, filename, hash, quote, relative, require};
use super::*;
use crate::field::CrownProfile;

impl VenueFile {
    pub fn parse(text: &str) -> Result<Self, FileError> {
        let (mut t, schema) = Table::root_versions(text, "notele-venue", &[1, 2])?;
        let revision = t.get("revision")?;
        require(revision >= 1, "revision", "expected revision >= 1")?;
        let written_by = t.get("written_by")?;
        let reference_sideline: String = t.get("reference_sideline")?;
        require(
            reference_sideline == REFERENCE_SIDELINE,
            "reference_sideline",
            "expected reference-sideline-minus-y (SPEC 4.1)",
        )?;
        let sport = parse_sport(t.get("sport")?)?;
        let (surface, crown_fit) = parse_surface(t.get("surface")?)?;
        let survey_corrections = t.get::<Vec<SurveyCorrection>>("survey_correction")?;
        let not_verifiable = t.get::<Vec<NotVerifiable>>("not_verifiable")?;
        let lenses = t.get::<Vec<LensReference>>("lens")?;
        let cameras = t.get::<Vec<CameraEntry>>("camera")?;
        let fixed_poses = t.get::<Vec<FixedPoseEntry>>("fixed_pose")?;
        let calibration = parse_calibration(t.get("calibration")?)?;
        let (keyer, plates) = if schema == 2 {
            let keyer = t.optional::<KeyerReference>("keyer")?;
            let plates = t
                .optional::<Vec<PlateReference>>("plate")?
                .unwrap_or_default();
            let mut seen = std::collections::BTreeSet::new();
            for (i, p) in plates.iter().enumerate() {
                require(
                    seen.insert((p.graphic_id, &p.shot)),
                    &format!("plate[{i}]"),
                    "duplicate graphic_id and shot",
                )?;
            }
            (keyer, plates)
        } else {
            (None, Vec::new())
        };
        t.finish()?;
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
            keyer,
            plates,
        })
    }

    pub fn to_toml(&self) -> Result<String, FileError> {
        require(
            self.surface == self.crown_fit.surface,
            "surface.crown_fit",
            "fit surface must equal the adopted surface",
        )?;
        let schema = if self.keyer.is_some() || !self.plates.is_empty() {
            2
        } else {
            1
        };
        let mut w = Writer::version("notele-venue", schema);
        w.raw("revision", self.revision);
        w.string("written_by", &self.written_by);
        w.string("reference_sideline", &self.reference_sideline);
        w.empty("survey_correction", self.survey_corrections.is_empty());
        w.empty("not_verifiable", self.not_verifiable.is_empty());
        w.empty("lens", self.lenses.is_empty());
        w.empty("camera", self.cameras.is_empty());
        w.empty("fixed_pose", self.fixed_poses.is_empty());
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
        if let Some(k) = &self.keyer {
            w.table("keyer");
            w.string("preset", &k.preset);
            w.string("sha256", &k.sha256);
        }
        for p in &self.plates {
            w.entry("plate");
            w.raw("graphic_id", p.graphic_id);
            w.string("shot", &p.shot);
            w.string("file", &p.file);
            w.string("sha256", &p.sha256);
            w.raw("revision", p.revision);
        }
        // Refuse malformed in-memory entries too, including every non-finite
        // scalar/array element, before any bytes are returned to the caller.
        Self::parse(&w.0)?;
        Ok(w.0)
    }
}

impl Decode for KeyerReference {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let out = Self {
            preset: t.get("preset")?,
            sha256: t.get("sha256")?,
        };
        relative(&out.preset, &t.key("preset"))?;
        hash(&out.sha256, &t.key("sha256"))?;
        t.finish()?;
        Ok(out)
    }
}
impl Decode for PlateReference {
    fn decode(v: Value, key: &str) -> Result<Self, FileError> {
        let mut t = Table::decode(v, key)?;
        let out = Self {
            graphic_id: t.get("graphic_id")?,
            shot: t.get("shot")?,
            file: t.get("file")?,
            sha256: t.get("sha256")?,
            revision: t.get("revision")?,
        };
        relative(&out.file, &t.key("file"))?;
        hash(&out.sha256, &t.key("sha256"))?;
        require(
            !out.shot.is_empty(),
            &t.key("shot"),
            "expected non-empty shot",
        )?;
        require(
            out.revision >= 1,
            &t.key("revision"),
            "expected revision >= 1",
        )?;
        t.finish()?;
        Ok(out)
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
        w.table("fixed_pose.floor_e95");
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
    for patch in &p.patches {
        w.entry("fixed_pose.patch");
        w.float("u", patch.u);
        w.float("v", patch.v);
        w.raw("size_px", patch.size_px);
        w.float("texture", patch.texture);
        w.string("luma", &patch.luma);
    }
}
