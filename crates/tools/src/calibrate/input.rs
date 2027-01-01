//! Binding and tuning-only conversion. Held-out coordinates never reach solve.
use super::observe;
use crate::annotate::{
    self,
    check::FieldIndex,
    clip,
    format::{self, Annotations, Split, SportRef},
};
use notele_core::{
    CameraId,
    geometry::ImageSize,
    sport::{LoadOptions, SportDefinition},
    venue::{
        CalFrame, CalInput, CalSettings, FrameRole,
        file::{CalibrationPlan, PlanFile, PlanRole, SportEntry},
    },
};
use std::path::{Path, PathBuf};

pub fn text(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

pub fn sport(entry: &SportEntry) -> Result<(SportDefinition, SportRef), String> {
    let params: Vec<_> = entry
        .params
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let mut options = LoadOptions {
        preset: Some(entry.preset.clone()),
        ..LoadOptions::default()
    };
    for (k, v) in &params {
        options = options.with_override(k, v);
    }
    let def = crate::synth::load_sport(&crate::synth::SportRef {
        path: PathBuf::from(&entry.file),
        options,
    })?;
    // This is the name annotate records for the built-in court presets.
    let recorded = if def.id() == "basketball" {
        format!("bb-{}", entry.preset)
    } else if def.id() == "baseball" {
        // Card MB-04: annotate records the ballpark presets by their prefix
        // name (D-081 a).
        format!("bsb-{}", entry.preset)
    } else {
        Path::new(&entry.file)
            .file_stem()
            .ok_or("sport file has no stem")?
            .to_string_lossy()
            .into_owned()
    };
    let identity = annotate::sport_ref(&def, &recorded, &params)?;
    if !entry.id.is_empty()
        && (entry.id != identity.id || entry.field_digest != identity.field_digest)
    {
        return Err("venue sport.id or sport.field_digest differs from resolved field".into());
    }
    Ok((def, identity))
}

pub fn check_annotation(name: &str, ann: &Annotations, identity: &SportRef) -> Result<(), String> {
    observe::check_identity(ann, identity).map_err(|e| format!("{name}: {e}"))
}

pub fn safe_optic(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id == "."
        || id.contains("..")
        || !id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
    {
        return Err(format!(
            "optic id `{id}` must be a safe file-name component"
        ));
    }
    Ok(())
}

pub fn plan(dir: &Path) -> Result<CalibrationPlan, String> {
    let path = dir.join("calibration.toml");
    let contents = text(&path).map_err(|e| format!("{e}\nExpected calibration.toml (SPEC §9.2 / D-047):\nformat = \"notele-calibration-plan\"\nschema_version = 1\ncamera = \"cam1\"\napprox_centre = [0.0, -15.0, 7.0]\n[[optic]]\nid = \"lens1\"\nextender_factor = 1.0\n[[file]]\nannotations = \"sweep-tuning.json\"\nrole = \"sweep\"\noptic = \"lens1\""))?;
    let plan = CalibrationPlan::parse(&contents).map_err(|e| format!("{}: {e}", path.display()))?;
    for optic in &plan.optics {
        safe_optic(&optic.id)?;
    }
    Ok(plan)
}

pub fn load(
    dir: &Path,
    plan: &CalibrationPlan,
    identity: &SportRef,
) -> Result<Vec<(PlanFile, Annotations)>, String> {
    let loaded = plan
        .files
        .iter()
        .map(|file| {
            let ann = format::read(&dir.join(&file.annotations))?;
            check_annotation(&file.annotations, &ann, identity)?;
            Ok((file.clone(), ann))
        })
        .collect::<Result<Vec<_>, String>>()?;
    check_sweep_clips(&loaded)?;
    Ok(loaded)
}

/// Schema 1 names a sweep by optic, so its files must describe one locked
/// head. Check both splits' metadata without interpreting held-out features.
fn check_sweep_clips(loaded: &[(PlanFile, Annotations)]) -> Result<(), String> {
    let mut sweeps = std::collections::BTreeMap::new();
    for (file, ann) in loaded {
        if file.role != PlanRole::Sweep {
            continue;
        }
        let (name, hash) = sweeps
            .entry(&file.optic)
            .or_insert((&file.annotations, &ann.clip.sha256));
        if *hash != &ann.clip.sha256 {
            return Err(format!(
                "optic {}: sweep files {name} and {} come from different clips (clip.sha256 differs); one optic's sweep is one locked head, and plan schema 1 has no named sweeps",
                file.optic, file.annotations
            ));
        }
    }
    Ok(())
}

pub fn role(file: &PlanFile) -> Result<FrameRole, String> {
    Ok(match file.role {
        PlanRole::Sweep => FrameRole::Sweep {
            sweep: file.shot.clone().unwrap_or_else(|| file.optic.clone()),
        },
        PlanRole::Moving => FrameRole::Moving,
        PlanRole::Locked => FrameRole::Locked {
            shot: file
                .shot
                .clone()
                .ok_or_else(|| format!("{}: missing locked shot", file.annotations))?,
        },
    })
}

pub fn build_input(
    plan: &CalibrationPlan,
    loaded: &[(PlanFile, Annotations)],
    idx: &FieldIndex,
) -> Result<(CalInput, u64), String> {
    check_sweep_clips(loaded)?;
    let mut raster = None;
    let mut frames = Vec::new();
    let mut reflections = 0;
    for (file, ann) in loaded {
        if ann.split != Some(Split::Tuning) {
            continue;
        }
        let size = ImageSize {
            width: ann.clip.width,
            height: ann.clip.height,
        };
        if raster
            .replace(size)
            .is_some_and(|previous| previous != size)
        {
            return Err(format!(
                "{}: clip raster differs from tuning set",
                file.annotations
            ));
        }
        for (&n, frame) in &ann.frames {
            let id = format!("{}#{n}", file.annotations);
            let observed = observe::observations(frame, idx).map_err(|e| format!("{id}: {e}"))?;
            reflections += observed.in_reflections as u64;
            frames.push(CalFrame {
                id,
                role: role(file)?,
                lens: file.optic.clone(),
                obs: observed.obs,
            });
        }
    }
    Ok((
        CalInput {
            camera: CameraId(plan.camera.clone()),
            raster: raster.ok_or("no tuning files in calibration plan")?,
            approx_centre: plan.approx_centre,
            crown_half_width_m: (idx.extent.3 - idx.extent.2) / 2.0,
            frames,
            settings: CalSettings::DEFAULT,
            fixed_focal: plan
                .optics
                .iter()
                .filter(|o| o.fixed_focal)
                .map(|o| o.id.clone())
                .collect(),
        },
        reflections,
    ))
}

pub fn clip_path(dir: &Path, ann: &Annotations) -> PathBuf {
    dir.join(&ann.clip.path)
}

pub fn bound_clip(dir: &Path, ann: &Annotations) -> Result<clip::ClipSource, String> {
    let source = clip::open(&clip_path(dir, ann))?;
    if source.sha256 != ann.clip.sha256 {
        return Err(format!(
            "{}: clip.sha256 differs from file bytes (D-043)",
            ann.clip.path
        ));
    }
    if (
        source.width,
        source.height,
        source.frames,
        source.rate_num,
        source.rate_den,
    ) != (
        ann.clip.width,
        ann.clip.height,
        ann.clip.frames,
        ann.clip.rate_num,
        ann.clip.rate_den,
    ) {
        return Err(format!(
            "{}: clip raster, length or rate differs from annotations",
            ann.clip.path
        ));
    }
    Ok(source)
}
