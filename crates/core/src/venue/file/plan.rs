use super::codec::{Table, Writer, filename, require, shot};
use super::{CalibrationPlan, FileError, PlanFile, PlanOptic, PlanRole};
use std::collections::{BTreeMap, BTreeSet};

impl CalibrationPlan {
    pub fn parse(text: &str) -> Result<Self, FileError> {
        let mut t = Table::root(text, "notele-calibration-plan")?;
        let camera = t.get("camera")?;
        let approx_centre = t.get("approx_centre")?;
        let optics = t
            .get::<Vec<Table>>("optic")?
            .into_iter()
            .map(|mut t| {
                let o = PlanOptic {
                    id: t.get("id")?,
                    extender_factor: t.get("extender_factor")?,
                    fixed_focal: t.optional("fixed_focal")?.unwrap_or(false),
                };
                t.finish()?;
                Ok(o)
            })
            .collect::<Result<Vec<_>, FileError>>()?;
        let files = t
            .get::<Vec<Table>>("file")?
            .into_iter()
            .map(|mut t| {
                let f = PlanFile {
                    annotations: t.get("annotations")?,
                    role: t.get("role")?,
                    optic: t.get("optic")?,
                    shot: t.optional("shot")?,
                };
                t.finish()?;
                Ok(f)
            })
            .collect::<Result<Vec<_>, FileError>>()?;
        t.finish()?;
        let p = Self {
            camera,
            approx_centre,
            optics,
            files,
        };
        p.check()?;
        Ok(p)
    }

    fn check(&self) -> Result<(), FileError> {
        let mut ids = BTreeSet::new();
        for (i, optic) in self.optics.iter().enumerate() {
            require(
                ids.insert(&optic.id),
                &format!("optic[{i}].id"),
                "duplicate optic id",
            )?;
            require(
                optic.extender_factor.is_finite() && optic.extender_factor >= 1.0,
                &format!("optic[{i}].extender_factor"),
                "expected finite extender factor >= 1",
            )?;
            // D-052: fixed-focal optics share one principal point (one head
            // and lens), so they must describe the same optical path.
            require(
                !optic.fixed_focal
                    || self
                        .optics
                        .iter()
                        .filter(|o| o.fixed_focal)
                        .all(|o| o.extender_factor == optic.extender_factor),
                &format!("optic[{i}].extender_factor"),
                "fixed-focal optics share one principal point and must have the same extender factor (D-052)",
            )?;
        }
        let mut files = BTreeSet::new();
        let mut shots = BTreeMap::new();
        let mut fixed_shots = BTreeMap::new();
        for (i, file) in self.files.iter().enumerate() {
            filename(&file.annotations, &format!("file[{i}].annotations"))?;
            require(
                files.insert(&file.annotations),
                &format!("file[{i}].annotations"),
                "duplicate file",
            )?;
            require(
                ids.contains(&file.optic),
                &format!("file[{i}].optic"),
                "unknown optic",
            )?;
            shot(file.role, file.shot.as_deref(), &format!("file[{i}].shot"))?;
            let fixed = self
                .optics
                .iter()
                .any(|o| o.id == file.optic && o.fixed_focal);
            require(
                !(fixed && file.role == PlanRole::Sweep),
                &format!("file[{i}].role"),
                "a fixed-focal optic takes no sweep (D-052)",
            )?;
            if fixed
                && let Some(shot) = &file.shot
                && let Some(previous) = fixed_shots.insert(&file.optic, shot)
            {
                require(
                    previous == shot,
                    &format!("file[{i}].shot"),
                    "a fixed-focal optic carries exactly one locked shot (D-052)",
                )?;
            }
            if let Some(shot) = &file.shot
                && let Some(previous) = shots.insert(shot, &file.optic)
            {
                require(
                    previous == &file.optic,
                    &format!("file[{i}].optic"),
                    "locked shot names different optics",
                )?;
            }
        }
        Ok(())
    }

    pub fn to_toml(&self) -> Result<String, FileError> {
        self.check()?;
        let mut w = Writer::new("notele-calibration-plan");
        w.string("camera", &self.camera);
        let p = self.approx_centre;
        w.array("approx_centre", &[p.x, p.y, p.z]);
        w.empty("optic", self.optics.is_empty());
        w.empty("file", self.files.is_empty());
        for optic in &self.optics {
            w.entry("optic");
            w.string("id", &optic.id);
            w.float("extender_factor", optic.extender_factor);
            if optic.fixed_focal {
                w.raw("fixed_focal", "true");
            }
        }
        for file in &self.files {
            w.entry("file");
            w.string("annotations", &file.annotations);
            w.string("role", file.role.as_str());
            w.string("optic", &file.optic);
            if let Some(shot) = &file.shot {
                w.string("shot", shot);
            }
        }
        // The same checks apply to manually constructed and parsed values.
        Self::parse(&w.0)?;
        Ok(w.0)
    }
}
