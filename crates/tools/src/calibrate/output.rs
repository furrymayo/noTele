//! Persist the fit and measure calibration-time pixel evidence.
use super::{cli::Options, contrast, input, observe, patches};
use crate::annotate::{
    self,
    check::CentreLine,
    format::{Annotations, Split},
};
use notele_core::{
    camera::{CameraModel, Projection},
    field::{MarkingClass, Surface},
    geometry::{ImagePoint, SurfacePoint},
    sport::SportDefinition,
    venue::{Calibration, DropReason, file::*},
};
use std::{collections::BTreeMap, path::Path};

pub fn atomic(path: &Path, text: &str) -> Result<(), String> {
    let dir = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let temp = path.with_extension(format!("toml.{}.writing", std::process::id()));
    std::fs::write(&temp, text)
        .and_then(|()| std::fs::rename(&temp, path))
        .map_err(|e| format!("{}: {e}", path.display()))
}

pub fn revision(path: &Path, explicit: Option<u64>) -> Result<u64, String> {
    if let Some(n) = explicit {
        return Ok(n);
    }
    match std::fs::read_to_string(path)
        .ok()
        .and_then(|s| VenueFile::parse(&s).ok())
    {
        Some(old) => old
            .revision
            .checked_add(1)
            .ok_or_else(|| "previous venue revision overflow; supply --revision".into()),
        None => Ok(1),
    }
}

pub fn curve_length(c: CentreLine) -> f64 {
    match c {
        CentreLine::Stripe(s) => (s.b.0 - s.a.0).hypot(s.b.1 - s.a.1),
        CentreLine::Arc(a) => a.radius_m * a.sweep_rad.abs(),
    }
}

fn masked(u: f64, v: f64, frames: &[&annotate::format::FrameAnn], reflections: bool) -> bool {
    frames.iter().any(|f| {
        f.occluders
            .iter()
            .chain(f.reflections.iter().filter(|_| reflections))
            .any(|p| observe::in_polygon(u, v, &p.vertices))
    })
}

pub fn patches_allowed(
    cam: &CameraModel,
    field: &notele_core::field::FieldModel,
    boxes: &[(f64, f64, f64, f64)],
    frames: &[&annotate::format::FrameAnn],
    u: f64,
    v: f64,
) -> bool {
    if masked(u, v, frames, true) {
        return false;
    }
    let Some(p) = cam
        .pixel_ray(ImagePoint::new(u, v))
        .and_then(|r| field.intersect(&r))
    else {
        return false;
    };
    let e = field.extent;
    p.x >= e.x_min_m
        && p.x <= e.x_max_m
        && p.y >= e.y_min_m
        && p.y <= e.y_max_m
        && !boxes
            .iter()
            .any(|&(x0, y0, x1, y1)| p.x >= x0 && p.x <= x1 && p.y >= y0 && p.y <= y1)
}

fn pixel_evidence(
    v: &mut VenueFile,
    fit: &Calibration,
    plan: &CalibrationPlan,
    loaded: &[(PlanFile, Annotations)],
    sport: &SportDefinition,
    dir: &Path,
    configured: f64,
) -> Result<(), String> {
    // `v` is the venue being written (`save`), with no planes and no venue
    // markings, so the binding's nominal `sport` is already its final sport
    // (review R2-S2: nothing here reads another venue's planes).
    if !v.planes.is_empty() || !v.venue_markings.is_empty() {
        return Err("calibrate venue writes no venue planes or markings".into());
    }
    let field = sport.field_model(v.surface.clone(), v.revision);
    let idx = annotate::field_index(sport);
    let boxes = crate::synth::logo_boxes(sport);
    if boxes.is_empty() {
        v.calibration.notes.push("Sport exposes no default logo regions; no logo exclusion was available for stillness patches.".into());
    }
    for fixed in &mut v.fixed_poses {
        let solved = fit
            .fixed_poses
            .iter()
            .find(|p| p.shot == fixed.shot)
            .ok_or("missing fixed fit")?;
        let profile = &fit
            .lenses
            .iter()
            .find(|l| l.lens == fixed.lens)
            .ok_or("missing fixed lens")?
            .profile;
        let cam = CameraModel::from_profile(fit.mount.mount.clone(), profile, fixed.ptz())
            .ok_or("fixed pose outside lens profile")?;
        let files: Vec<_> = loaded
            .iter()
            .filter(|(f, a)| {
                a.split == Some(Split::Tuning)
                    && f.role == PlanRole::Locked
                    && f.shot.as_deref() == Some(&fixed.shot)
            })
            .collect();
        let masks: Vec<_> = files.iter().flat_map(|(_, a)| a.frames.values()).collect();
        let mut chosen = false;
        let mut measured: BTreeMap<String, f64> = BTreeMap::new();
        for (file, ann) in files {
            let nums: Vec<_> = ann
                .frames
                .keys()
                .copied()
                .filter(|n| solved.frames.contains(&format!("{}#{n}", file.annotations)))
                .collect();
            if nums.is_empty() {
                continue;
            }
            let source =
                input::bound_clip(dir, ann).map_err(|e| format!("{}: {e}", file.annotations))?;
            for note in &source.notes {
                v.calibration.notes.push(note.clone());
            }
            let decoded = annotate::clip::decode(&source, &nums)?;
            for (n, img) in nums.iter().zip(decoded) {
                if !chosen {
                    let picks = patches::choose_patches(
                        &img.y,
                        img.width,
                        img.height,
                        &|u, v| patches_allowed(&cam, &field, &boxes, &masks, u, v),
                        64,
                        32,
                    );
                    for p in picks {
                        let shift = patches::measure_shift(&p, &img.y, img.width, img.height)
                            .ok_or("stillness reference NCC self-check failed")?;
                        if shift.0 != 0.0 || shift.1 != 0.0 {
                            return Err("stillness reference has non-zero self-shift".into());
                        }
                        fixed.patches.push(StillnessPatch {
                            u: p.u,
                            v: p.v,
                            size_px: p.size,
                            texture: p.texture,
                            luma: p.luma.iter().map(|x| format!("{x:03x}")).collect(),
                        });
                    }
                    println!(
                        "stillness {}: {} patches, size 32, maximum 64; reference NCC self-check PASS",
                        fixed.shot,
                        fixed.patches.len()
                    );
                    if fixed.patches.len() < 8 {
                        v.calibration.notes.push(format!("{}: fewer than 8 stillness patches; the stillness gate will cut (SPEC §7.6)",fixed.shot));
                    }
                    chosen = true;
                }
                let frame = ann
                    .frames
                    .get(n)
                    .ok_or("missing decoded annotation frame")?;
                for marking in idx
                    .markings
                    .iter()
                    .filter(|m| m.class == MarkingClass::Line)
                {
                    let Some(curve) = marking.centre_line() else {
                        continue;
                    };
                    let count = (curve_length(curve) / 0.25).ceil() as usize;
                    let centre = |t: f64| {
                        let xy = curve.point(t);
                        let (dx, dy) = match curve {
                            CentreLine::Stripe(s) => {
                                let len = curve_length(curve);
                                ((s.b.0 - s.a.0) / len, (s.b.1 - s.a.1) / len)
                            }
                            CentreLine::Arc(a) => {
                                let angle = a.start_rad + t * a.sweep_rad;
                                (-angle.sin(), angle.cos())
                            }
                        };
                        // Full stripe width from the centre: half-width outside the edge.
                        let w = curve.width_m();
                        let project = |x, y| {
                            cam.project(field.point(SurfacePoint::new(x, y)))
                                .map(|p| (p.u, p.v))
                        };
                        Some((
                            project(xy.0, xy.1)?,
                            project(xy.0 - dy * w, xy.1 + dx * w)?,
                            project(xy.0 + dy * w, xy.1 - dx * w)?,
                        ))
                    };
                    let keep = |u, v| !masked(u, v, &[frame], false);
                    if let Some(stat) = contrast::line_contrast(
                        &img.y, img.width, img.height, &centre, count, &keep,
                    ) {
                        measured
                            .entry(marking.id.clone())
                            .and_modify(|x| *x = x.min(stat.median_codes))
                            .or_insert(stat.median_codes);
                    } else if (0..count).any(|i| {
                        let xy = curve.point(i as f64 / (count - 1) as f64);
                        cam.project(field.point(SurfacePoint::new(xy.0, xy.1)))
                            .is_some_and(|p| {
                                p.u >= 0.0
                                    && p.v >= 0.0
                                    && p.u < img.width as f64
                                    && p.v < img.height as f64
                            })
                    }) {
                        // No usable evidence is not a verifiable marking. Zero is
                        // the fail-closed persisted sentinel, not a measurement.
                        measured.insert(marking.id.clone(), 0.0);
                        let note = format!(
                            "{} {}: no valid contrast samples; not_verifiable (stored contrast 0 is a sentinel, not a measurement)",
                            fixed.shot, marking.id
                        );
                        if !v.calibration.notes.contains(&note) {
                            v.calibration.notes.push(note);
                        }
                    }
                }
            }
        }
        if !chosen {
            return Err(format!("{}: no tuning reference frame", fixed.shot));
        }
        for (marking, codes) in measured {
            let stat = contrast::ContrastStat {
                median_codes: codes,
                valid: 1,
                total: 1,
            };
            let flag = contrast::not_verifiable(&stat, configured);
            println!(
                "contrast {} {marking}: {codes:.3} codes; required {:.3}; {}",
                fixed.shot,
                2.0 * configured,
                if flag { "not_verifiable" } else { "verifiable" }
            );
            if flag {
                v.not_verifiable.push(NotVerifiable {
                    camera: plan.camera.clone(),
                    shot: fixed.shot.clone(),
                    marking,
                    contrast_codes: codes,
                    required_codes: 2.0 * configured,
                });
            }
        }
    }
    Ok(())
}

pub fn save(
    o: &Options,
    plan: &CalibrationPlan,
    loaded: &[(PlanFile, Annotations)],
    sport: &SportDefinition,
    binding: SportEntry,
    fit: &Calibration,
    reflections: u64,
) -> Result<(), String> {
    let out = o.out.as_deref().ok_or("missing output path")?;
    let m = &fit.mount.mount;
    let mut v = VenueFile {
        planes: Vec::new(),
        venue_markings: Vec::new(),
        references: Vec::new(),
        priors: Vec::new(),
        revision: revision(out, o.revision)?,
        written_by: "notele-tools calibrate venue (M2-03)".into(),
        sport: binding,
        reference_sideline: REFERENCE_SIDELINE.into(),
        surface: fit.crown.surface.clone(),
        crown_fit: fit.crown.clone(),
        survey_corrections: vec![],
        not_verifiable: vec![],
        lenses: vec![],
        cameras: vec![CameraEntry {
            id: plan.camera.clone(),
            rotation_centre: m.rotation_centre,
            roll_rad: m.attitude.roll_rad,
            pitch_rad: m.attitude.pitch_rad,
            nodal_offset_m: m.nodal_offset_m,
            se: fit.mount.se,
        }],
        fixed_poses: fit
            .fixed_poses
            .iter()
            .map(|p| FixedPoseEntry {
                camera: plan.camera.clone(),
                shot: p.shot.clone(),
                lens: p.lens.clone(),
                pan_rad: p.ptz.pan_rad,
                tilt_rad: p.ptz.tilt_rad,
                focal_px: p.ptz.focal_px,
                k1: p.distortion.k1,
                k2: p.distortion.k2,
                covariance: p.covariance.m,
                markings_matched: p.quality.markings_matched,
                inliers: p.quality.inliers,
                residual_px_rms: p.quality.residual_px_rms,
                iterations: p.quality.iterations,
                frames: p.frames.clone(),
                held_out_rms_px: None,
                patches: vec![],
                floor_e95: p.floor_e95.clone(),
            })
            .collect(),
        calibration: CalibrationSummary {
            residual_px_rms: fit.residual_px_rms,
            iterations: fit.iterations,
            dropped_outside_extent: fit
                .dropped
                .iter()
                .filter(|d| matches!(d.reason, DropReason::OutsideExtent { .. }))
                .count() as u64,
            dropped_outliers: fit
                .dropped
                .iter()
                .filter(|d| matches!(d.reason, DropReason::Outlier { .. }))
                .count() as u64,
            skipped_frames: fit.skipped.len() as u64,
            reflection_points_used: reflections,
            notes: fit.notes.clone(),
            sources: loaded
                .iter()
                .map(|(f, a)| {
                    Ok(SourceEntry {
                        annotations: f.annotations.clone(),
                        clip_sha256: a.clip.sha256.clone(),
                        split: a.split.ok_or("missing split")?.as_str().into(),
                        role: f.role,
                        lens: f.optic.clone(),
                        shot: f.shot.clone(),
                    })
                })
                .collect::<Result<_, String>>()?,
        },
    };
    pixel_evidence(&mut v, fit, plan, loaded, sport, &o.annotations, o.contrast)?;
    let mut files = Vec::new();
    for l in &fit.lenses {
        let factor = plan
            .optics
            .iter()
            .find(|p| p.id == l.lens)
            .ok_or("missing plan optic")?
            .extender_factor;
        let contents = LensFile::from_fit(l, factor)
            .to_toml()
            .map_err(|e| e.to_string())?;
        let mut hash = notele_core::hash::Sha256::new();
        hash.update(contents.as_bytes());
        let name = format!("lenses/{}.toml", l.lens);
        v.lenses.push(LensReference {
            id: l.lens.clone(),
            file: name.clone(),
            sha256: notele_core::hash::hex(&hash.finish()),
        });
        files.push((name, contents));
    }
    let contents = v.to_toml().map_err(|e| e.to_string())?;
    let parent = out.parent().unwrap_or(Path::new("."));
    for (name, contents) in files {
        atomic(&parent.join(name), &contents)?;
    }
    atomic(out, &contents)?;
    report(fit, &v);
    println!("venue: {} revision {}", out.display(), v.revision);
    Ok(())
}

fn report(fit: &Calibration, v: &VenueFile) {
    for f in &fit.frames {
        println!(
            "frame {} {:?} lens {} focal {:.6} residual RMS {:.6} px residuals {} dropped {}",
            f.id, f.role, f.lens, f.ptz.focal_px, f.residual_px_rms, f.residuals, f.dropped
        );
    }
    for l in &fit.lenses {
        println!(
            "lens {} principal point ({:.6}, {:.6}) +/- ({:.6}, {:.6}) px",
            l.lens,
            l.profile.principal_point.u,
            l.profile.principal_point.v,
            l.principal_point_se_px[0],
            l.principal_point_se_px[1]
        );
        println!("  focal_px k1 +/- se k2 +/- se residual_RMS_px residuals frame");
        for s in &l.steps {
            println!(
                "  {:.6} {:.9} +/- {:.9} {:.9} +/- {:.9} {:.6} {} {}",
                s.focal_px,
                s.distortion.k1,
                s.se_k[0],
                s.distortion.k2,
                s.se_k[1],
                s.residual_px_rms,
                s.residuals,
                s.frame
            );
        }
    }
    let m = &fit.mount.mount;
    println!(
        "mount [x,y,z,roll,pitch,nodal] {:?} +/- {:?} (m, rad)",
        [
            m.rotation_centre.x,
            m.rotation_centre.y,
            m.rotation_centre.z,
            m.attitude.roll_rad,
            m.attitude.pitch_rad,
            m.nodal_offset_m
        ],
        fit.mount.se
    );
    println!(
        "crown h {:.9} +/- {:.9} m: {}; adopt only h > 2*se and h > 0.005 m (SPEC §4.2, D-031 h)",
        fit.crown.height_m,
        fit.crown.se_m,
        if fit.crown.adopted {
            "Crown: both tests satisfied"
        } else {
            "Flat: significance or minimum height not satisfied"
        }
    );
    for p in &fit.fixed_poses {
        println!(
            "fixed {} pan {:.9} tilt {:.9} focal {:.6}; sqrt(diag(cov)) {:?} (rad, rad, ln focal)",
            p.shot,
            p.ptz.pan_rad,
            p.ptz.tilt_rad,
            p.ptz.focal_px,
            std::array::from_fn::<_, 3, _>(|i| p.covariance.m[i][i].sqrt())
        );
    }
    println!(
        "calibration residual RMS {:.6} px; dropped extent {} outlier {}; skipped {}; observations inside reflections {}",
        fit.residual_px_rms,
        v.calibration.dropped_outside_extent,
        v.calibration.dropped_outliers,
        v.calibration.skipped_frames,
        v.calibration.reflection_points_used
    );
    println!(
        "calibration error model: within sigma {:.6} px; between sigma used {:.6} px (estimated {:.6} px); clusters {} (D-049)",
        fit.error_model.within_px,
        fit.error_model.between_px,
        fit.error_model.between_estimated_px,
        fit.error_model.clusters
    );
    for d in &fit.dropped {
        println!("dropped {} {}: {:?}", d.frame, d.label, d.reason);
    }
    for s in &fit.skipped {
        println!("skipped {}: {}", s.frame, s.reason);
    }
    for note in &v.calibration.notes {
        println!("note: {note}");
    }
}
