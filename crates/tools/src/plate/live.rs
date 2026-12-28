//! Per-region scalar lighting/health state and cached draws of immutable plates.
use super::*;
use crate::matte::{GpuKeyer, Keyed};
use crate::synth::colour::Planar;
use notele_matte::lut::Lut;
use notele_matte::plate::{self, Correction, LightingHold, PlateHealth, PlateView};
use serde_json::{Value, json};

#[cfg(test)]
#[path = "diagnostic_run.rs"]
mod diagnostic_run;
#[cfg(test)]
#[path = "diagnostic_tests.rs"]
mod diagnostic_tests;
#[cfg(test)]
#[path = "r21_timing_tests.rs"]
mod r21_timing_tests;
#[cfg(test)]
#[path = "r23_attribution_tests.rs"]
mod r23_attribution_tests;
#[cfg(test)]
#[path = "r23_layout_experiment_tests.rs"]
mod r23_layout_experiment_tests;
#[cfg(test)]
#[path = "r24_attribution_tests.rs"]
mod r24_attribution_tests;
#[cfg(test)]
#[path = "r25_twin_patch_tests.rs"]
mod r25_twin_patch_tests;
#[cfg(test)]
#[path = "reset_diagnostic_tests.rs"]
mod reset_diagnostic_tests;
#[cfg(test)]
#[path = "tuning_tests.rs"]
mod tuning_tests;

struct Region {
    plate: Plate,
    health: PlateHealth,
    cached: Option<(CameraModel, PlateView)>,
}

#[derive(Default)]
pub struct PlateStats {
    samples: u64,
    fit_samples: u64,
    patches_min: Option<usize>,
    patches_sum: u64,
    paintable_min: Option<f64>,
    paintable_sum: f64,
    pub lighting_hold_frames: u64,
    pub lighting_alarms: u64,
    pub implausible_chroma: u64,
    pub ambiguous_majority_frames: u64,
    pub unbounded_plate_prediction_frames: u64,
    pub feasibility_budget_exhausted_frames: u64,
    /// D-055: proposals refused as outside the declared lighting family.
    pub outside_lighting_family_frames: u64,
    /// R16 decision 1: the plate's colour support was missing, or did not
    /// cover the drawn colours (stale); the checked fit refused.
    pub plate_support_missing_frames: u64,
    pub plate_support_stale_frames: u64,
    /// R16 decision 2: a feasible dissent existed but every in-family
    /// explanation stayed within d_lo of the proposal; the frame applied.
    pub immaterial_ambiguity_frames: u64,
    /// Frames on which no proposal was formed, by reason (`Fit::no_fit_reason`;
    /// R20 review item 4): counted, never inferred from the other counters.
    pub fewer_than_four_usable_patches_frames: u64,
    pub fewer_than_four_consensus_patches_frames: u64,
    pub fewer_than_four_final_inliers_frames: u64,
    pub other_no_fit_frames: u64,
    /// D-065: frames whose fit read ring 2 because ring 1 alone had fewer
    /// than four patches (`Fit::ring2_evidence`). Diagnostic only.
    pub ring2_evidence_frames: u64,
    /// Extent of verified (applied) corrections: gain [min, max] and the
    /// largest |shift| about the D-055 pivots per channel.
    pub applied_gain: Option<[f64; 2]>,
    pub applied_shift_max_abs: [f64; 3],
    /// The same for refused proposals (`outside_lighting_family`,
    /// `implausible_chroma`): what the fit wanted, reported, never applied.
    pub refused_gain: Option<[f64; 2]>,
    pub refused_shift_max_abs: [f64; 3],
    /// Plate-range check (diagnostic, scalar running sums only): frames it
    /// ran on, weighted distance min/sum/max, per-channel spread sum/max.
    pub prediction_frames: u64,
    pub prediction_distance: Option<[f64; 2]>,
    pub prediction_distance_sum: f64,
    pub prediction_spread_sum: [f64; 3],
    pub prediction_spread_max: [f64; 3],
    pub longest_lighting_hold: u32,
    pub stale_alarms: u64,
    pub offset_only: [u64; 3],
    pub gain_offset: [u64; 3],
    pub draws: u64,
}
impl PlateStats {
    pub fn json(&self) -> Value {
        json!({
            "region_frame_samples": self.samples,
            "patches_used_min": self.patches_min,
            "patches_used_mean": self.patches_sum as f64 / self.fit_samples.max(1) as f64,
            "region_paintable_min": self.paintable_min,
            "region_paintable_mean": self.paintable_sum / self.samples.max(1) as f64,
            "lighting_hold_frames": self.lighting_hold_frames,
            "lighting_alarms": self.lighting_alarms,
            "implausible_chroma": self.implausible_chroma,
            "ambiguous_majority_frames": self.ambiguous_majority_frames,
            "unbounded_plate_prediction_frames": self.unbounded_plate_prediction_frames,
            "feasibility_budget_exhausted_frames": self.feasibility_budget_exhausted_frames,
            "outside_lighting_family_frames": self.outside_lighting_family_frames,
            "plate_support_missing_frames": self.plate_support_missing_frames,
            "plate_support_stale_frames": self.plate_support_stale_frames,
            "immaterial_ambiguity_frames": self.immaterial_ambiguity_frames,
            "fewer_than_four_usable_patches_frames": self.fewer_than_four_usable_patches_frames,
            "fewer_than_four_consensus_patches_frames": self.fewer_than_four_consensus_patches_frames,
            "fewer_than_four_final_inliers_frames": self.fewer_than_four_final_inliers_frames,
            "other_no_fit_frames": self.other_no_fit_frames,
            "ring2_evidence_frames": self.ring2_evidence_frames,
            "applied_gain_min_max": self.applied_gain,
            "applied_shift_max_abs_y_cb_cr": self.applied_shift_max_abs,
            "refused_gain_min_max": self.refused_gain,
            "refused_shift_max_abs_y_cb_cr": self.refused_shift_max_abs,
            "prediction_checked_frames": self.prediction_frames,
            "prediction_distance_min_max": self.prediction_distance,
            "prediction_distance_mean": (self.prediction_frames > 0)
                .then(|| self.prediction_distance_sum / self.prediction_frames as f64),
            "prediction_spread_mean_y_cb_cr": (self.prediction_frames > 0)
                .then(|| self.prediction_spread_sum.map(|s| s / self.prediction_frames as f64)),
            "prediction_spread_max_y_cb_cr": self.prediction_spread_max,
            "longest_lighting_hold": self.longest_lighting_hold,
            "stale_alarms": self.stale_alarms,
            "offset_only_fits_y_cb_cr": self.offset_only,
            "gain_offset_fits_y_cb_cr": self.gain_offset,
            "plate_draws": self.draws,
        })
    }
}

/// Widen a reported gain range and per-channel |shift| maxima (D-055 terms).
fn extent(gain: &mut Option<[f64; 2]>, shift_max: &mut [f64; 3], c: Correction) {
    let g = f64::from(c.gain[0]);
    *gain = Some(gain.map_or([g, g], |[lo, hi]| [lo.min(g), hi.max(g)]));
    for (max, s) in shift_max.iter_mut().zip(c.family_shift()) {
        *max = max.max(s.abs());
    }
}

pub struct Session {
    regions: Vec<Region>,
    hold: LightingHold,
    lut: Lut,
    pub stats: PlateStats,
}
impl Session {
    pub fn from_dir(
        dir: &Path,
        regions: &[RegionRect],
        preset: &notele_matte::KeyerPreset,
    ) -> Result<Self, String> {
        let mut plates = Vec::new();
        for r in regions {
            let header = dir.join(format!("plate-{}.toml", r.graphic_id));
            match std::fs::symlink_metadata(&header) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{}: {e}", header.display())),
                Ok(_) => {}
            }
            let plate = load(&header)?;
            if plate.region().graphic != r.graphic || plate.region().region != r.region {
                return Err(format!(
                    "graphic {}: plate region differs from resolved graphics",
                    r.graphic_id
                ));
            }
            plates.push(plate);
        }
        Self::new(plates, preset)
    }

    pub fn from_venue(
        path: &Path,
        evidence: &EvidenceSet,
        shot: &str,
        preset: &notele_matte::KeyerPreset,
    ) -> Result<Self, String> {
        let mut plates = Vec::new();
        for entry in evidence.venue.plates.iter().filter(|p| p.shot == shot) {
            let header = path.parent().unwrap_or(Path::new(".")).join(&entry.file);
            if crate::fileio::sha256(&header)? != entry.sha256 {
                return Err(format!(
                    "{}: plate.sha256 differs from header bytes",
                    header.display()
                ));
            }
            let plate = load(&header)?;
            if plate.region().graphic_id != entry.graphic_id
                || plate.revision() != entry.revision
                || plate.source().view != shot
            {
                return Err(format!(
                    "{}: plate graphic_id/revision/source.view differs from venue",
                    header.display()
                ));
            }
            plates.push(plate);
        }
        Self::new(plates, preset)
    }

    fn new(mut plates: Vec<Plate>, preset: &notele_matte::KeyerPreset) -> Result<Self, String> {
        preset.check().map_err(|e| e.to_string())?;
        plates.sort_by_key(|p| p.region().graphic_id);
        if plates
            .windows(2)
            .any(|ps| ps[0].region().graphic_id == ps[1].region().graphic_id)
        {
            return Err("duplicate plate graphic_id".into());
        }
        Ok(Self {
            regions: plates
                .into_iter()
                .map(|plate| Region {
                    plate,
                    health: PlateHealth::default(),
                    cached: None,
                })
                .collect(),
            hold: LightingHold::default(),
            lut: Lut::bake(preset),
            stats: PlateStats::default(),
        })
    }

    pub fn regions(&self) -> Vec<RegionRect> {
        self.regions
            .iter()
            .map(|r| RegionRect {
                graphic_id: r.plate.region().graphic_id,
                graphic: r.plate.region().graphic,
                region: r.plate.region().region,
            })
            .collect()
    }

    pub fn matches_regions(&self, regions: &[RegionRect]) -> bool {
        self.regions().iter().all(|r| regions.contains(r))
    }

    /// Union of the immutable draws, before any lighting correction. Used by
    /// eval only to count colour-only fallback, never as a new keying mask.
    pub fn drawn_validity(&self) -> Vec<u8> {
        let mut valid = Vec::new();
        for region in &self.regions {
            if let Some((_, view)) = &region.cached {
                if valid.is_empty() {
                    valid.resize(view.valid.len(), 0);
                }
                for (target, source) in valid.iter_mut().zip(&view.valid) {
                    *target |= source;
                }
            }
        }
        valid
    }

    pub fn key(
        &mut self,
        keyer: &mut GpuKeyer,
        planar: &Planar,
        mask: Option<&[u8]>,
        frame: u64,
        cam: &CameraModel,
        surface: &SurfaceModel,
    ) -> Result<Keyed, String> {
        let params = keyer
            .preset
            .difference
            .ok_or("plate key requires preset [difference]")?;
        let (combined, confidence) = self.prepare_impl(planar, cam, surface, Some(&params))?;
        let mut keyed = keyer.key_with_plate(planar, mask, frame, &combined, &params)?;
        keyed.lighting_confidence = confidence;
        self.health(&keyed.matte);
        Ok(keyed)
    }

    /// Offline tuning seam (D-061 (e)): the checked fit and corrected plate
    /// for one (`d_lo`, `w_c`) pair, so every (mode, `d_hi`) of that pair can
    /// be keyed from the same lighting decision. Never the live path.
    #[cfg(test)]
    pub(crate) fn prepare_checked(
        &mut self,
        planar: &Planar,
        cam: &CameraModel,
        surface: &SurfaceModel,
        params: &plate::DifferenceParams,
    ) -> Result<(PlateView, f32), String> {
        self.prepare_impl(planar, cam, surface, Some(params))
    }

    /// Legacy observation-only diagnostic seam. Never display authorization.
    #[cfg(test)]
    fn prepare(
        &mut self,
        planar: &Planar,
        cam: &CameraModel,
        surface: &SurfaceModel,
    ) -> Result<PlateView, String> {
        self.prepare_impl(planar, cam, surface, None)
            .map(|(view, _)| view)
    }

    fn prepare_impl(
        &mut self,
        planar: &Planar,
        cam: &CameraModel,
        surface: &SurfaceModel,
        params: Option<&plate::DifferenceParams>,
    ) -> Result<(PlateView, f32), String> {
        let frame = FrameView::Planar16(PlanarFrame {
            width: planar.width,
            height: planar.height,
            y: &planar.y,
            cb: &planar.cb,
            cr: &planar.cr,
        });
        frame.check().map_err(|e| e.to_string())?;
        if cam.raster.width != planar.width || cam.raster.height != planar.height {
            return Err("plate draw camera raster differs from frame".into());
        }
        let raw = notele_matte::reference::raw_key(&frame, &self.lut);
        let n = planar.width as usize * planar.height as usize;
        let mut combined = PlateView {
            width: planar.width,
            height: planar.height,
            y: vec![0.0; n],
            cb: vec![0.0; n],
            cr: vec![0.0; n],
            valid: vec![0; n],
            patch: vec![0; n],
            support: None,
        };
        for region in &mut self.regions {
            if region
                .cached
                .as_ref()
                .is_none_or(|(previous, _)| previous != cam)
            {
                region.cached = Some((cam.clone(), plate::draw(&region.plate, cam, surface, 0)));
                self.stats.draws += 1;
            }
        }
        let views: Vec<&PlateView> = self
            .regions
            .iter()
            .map(|r| {
                r.cached
                    .as_ref()
                    .map(|(_, view)| view)
                    .ok_or("plate draw cache unavailable")
            })
            .collect::<Result<_, _>>()?;
        let fit = match params {
            Some(params) => plate::fit_correction_regions_checked(&frame, &views, &raw, params),
            None => plate::fit_correction_regions(&frame, &views, &raw),
        }
        .map_err(|e| format!("plate integrity: {e}"))?;
        self.stats.fit_samples += 1;
        self.stats.patches_min = Some(
            self.stats
                .patches_min
                .map_or(fit.patches_used, |v| v.min(fit.patches_used)),
        );
        self.stats.patches_sum += fit.patches_used as u64;
        if fit.correction.is_some() {
            for ch in 0..3 {
                if fit.offset_only[ch] {
                    self.stats.offset_only[ch] += 1;
                } else {
                    self.stats.gain_offset[ch] += 1;
                }
            }
        }
        let lighting = self.hold.update(fit.correction);
        self.stats.implausible_chroma += u64::from(fit.unsupported_reason == "implausible_chroma");
        self.stats.ambiguous_majority_frames +=
            u64::from(fit.unsupported_reason == "ambiguous_majority");
        self.stats.unbounded_plate_prediction_frames +=
            u64::from(fit.unsupported_reason == "unbounded_plate_prediction");
        self.stats.feasibility_budget_exhausted_frames +=
            u64::from(fit.unsupported_reason == "feasibility_budget_exhausted");
        self.stats.outside_lighting_family_frames +=
            u64::from(fit.unsupported_reason == "outside_lighting_family");
        self.stats.plate_support_missing_frames +=
            u64::from(fit.unsupported_reason == "plate_support_missing");
        self.stats.plate_support_stale_frames +=
            u64::from(fit.unsupported_reason == "plate_support_stale");
        self.stats.immaterial_ambiguity_frames += u64::from(fit.immaterial_ambiguity);
        self.stats.ring2_evidence_frames += u64::from(fit.ring2_evidence);
        match fit.no_fit_reason {
            "" => {}
            "fewer_than_four_usable_patches" => {
                self.stats.fewer_than_four_usable_patches_frames += 1
            }
            "fewer_than_four_consensus_patches" => {
                self.stats.fewer_than_four_consensus_patches_frames += 1
            }
            "fewer_than_four_final_inliers" => self.stats.fewer_than_four_final_inliers_frames += 1,
            _ => self.stats.other_no_fit_frames += 1,
        }
        if lighting.confidence > 0.0 {
            extent(
                &mut self.stats.applied_gain,
                &mut self.stats.applied_shift_max_abs,
                lighting.correction,
            );
        }
        if let (Some(spread), Some(distance)) =
            (fit.prediction_spread_codes, fit.prediction_distance_codes)
        {
            let s = &mut self.stats;
            s.prediction_frames += 1;
            s.prediction_distance = Some(
                s.prediction_distance
                    .map_or([distance, distance], |[lo, hi]| {
                        [lo.min(distance), hi.max(distance)]
                    }),
            );
            s.prediction_distance_sum += distance;
            for ch in 0..3 {
                s.prediction_spread_sum[ch] += spread[ch];
                s.prediction_spread_max[ch] = s.prediction_spread_max[ch].max(spread[ch]);
            }
        }
        if let Some(refused) = fit.refused_proposal {
            extent(
                &mut self.stats.refused_gain,
                &mut self.stats.refused_shift_max_abs,
                refused,
            );
        }
        self.stats.longest_lighting_hold =
            self.stats.longest_lighting_hold.max(lighting.held_frames);
        for view in views {
            correct_into(&mut combined, view, lighting.correction)?;
        }
        self.stats.lighting_hold_frames += u64::from(lighting.held_frames > 0);
        self.stats.lighting_alarms += u64::from(lighting.alarm);
        Ok((combined, lighting.confidence))
    }

    fn health(&mut self, matte: &[u16]) {
        let mut stale = false;
        for region in &mut self.regions {
            if let Some((_, view)) = &region.cached {
                let mut n = 0u64;
                let mut paintable = 0u64;
                for (valid, key) in view.valid.iter().zip(matte) {
                    if *valid != 0 {
                        n += 1;
                        paintable += u64::from(*key >= 58982);
                    }
                }
                let fraction = paintable as f64 / n.max(1) as f64;
                stale |= region.health.update(fraction as f32);
                self.stats.samples += 1;
                self.stats.paintable_min = Some(
                    self.stats
                        .paintable_min
                        .map_or(fraction, |f| f.min(fraction)),
                );
                self.stats.paintable_sum += fraction;
            }
        }
        self.stats.stale_alarms += u64::from(stale);
    }
}

/// The first graphic id wins an overlapping margin. Only captured colours are
/// cached; corrected views are transient per-frame inputs, never learned state.
fn correct_into(
    target: &mut PlateView,
    view: &PlateView,
    correction: Correction,
) -> Result<(), String> {
    view.check().map_err(|e| e.to_string())?;
    correction.check().map_err(|e| e.to_string())?;
    if target.width != view.width || target.height != view.height {
        return Err("plate raster mismatch".into());
    }
    for i in 0..view.valid.len() {
        if view.valid[i] == 1 && target.valid[i] == 0 {
            target.y[i] = correction.gain[0] * view.y[i] + correction.offset[0];
            target.cb[i] = correction.gain[1] * view.cb[i] + correction.offset[1];
            target.cr[i] = correction.gain[2] * view.cr[i] + correction.offset[2];
            target.valid[i] = 1;
        }
    }
    target.check().map_err(|e| e.to_string())
}

pub fn venue_preset(path: &Path, evidence: &EvidenceSet) -> Result<PathBuf, String> {
    let keyer = evidence
        .venue
        .keyer
        .as_ref()
        .ok_or("venue has no [keyer] preset")?;
    let preset = path.parent().unwrap_or(Path::new(".")).join(&keyer.preset);
    if crate::fileio::sha256(&preset)? != keyer.sha256 {
        return Err(format!(
            "{}: keyer.sha256 differs from preset bytes",
            preset.display()
        ));
    }
    Ok(preset)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_files_are_deferred_until_view_but_corrupt_plates_are_not() {
        let dir = std::env::temp_dir().join(format!("notele-plate-partial-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let preset =
            crate::matte::load_preset(&crate::matte::default_preset_path().unwrap()).unwrap();
        let regions = vec![RegionRect {
            graphic_id: 1001,
            graphic: [-0.1, 0.1, -0.1, 0.1],
            region: [-0.6, 0.6, -0.6, 0.6],
        }];
        let session = Session::from_dir(&dir, &regions, &preset).unwrap();
        assert!(session.regions().is_empty());
        assert!(session.matches_regions(&regions));
        std::fs::write(dir.join("plate-1001.toml"), "corrupt").unwrap();
        assert!(Session::from_dir(&dir, &regions, &preset).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn view() -> PlateView {
        PlateView {
            width: 2,
            height: 1,
            y: vec![400.0; 2],
            cb: vec![480.0; 2],
            cr: vec![520.0; 2],
            valid: vec![1, 0],
            patch: vec![0; 2],
            support: None,
        }
    }

    #[test]
    fn corrected_views_are_transient_and_overlap_order_is_stable() {
        let source = view();
        let mut combined = view();
        combined.valid.fill(0);
        correct_into(
            &mut combined,
            &source,
            Correction {
                gain: [1.5, 0.5, 2.0],
                offset: [3.0, -4.0, 5.0],
            },
        )
        .unwrap();
        assert_eq!(combined.y, vec![603.0, 400.0]);
        assert_eq!(combined.cb[0], 236.0);
        assert_eq!(combined.cr[0], 1045.0);
        assert_eq!(source, view());
        let before = combined.clone();
        correct_into(&mut combined, &source, Correction::IDENTITY).unwrap();
        assert_eq!(combined, before);
        let mut bad = source;
        bad.width = 4;
        assert!(correct_into(&mut combined, &bad, Correction::IDENTITY).is_err());
    }

    #[test]
    fn immutable_draw_cache_changes_only_with_view_and_shape_errors_do_not_hold() {
        let plate = crate::plate::tests::fixture();
        let bytes = plate.data_bytes();
        let mut session = Session {
            regions: vec![Region {
                plate,
                health: PlateHealth::default(),
                cached: None,
            }],
            hold: LightingHold::default(),
            lut: Lut {
                nodes: vec![1.0; notele_matte::lut::LUT_LEN],
            },
            stats: PlateStats::default(),
        };
        let mut cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(4101),
        );
        cam.raster = notele_core::geometry::ImageSize {
            width: 48,
            height: 24,
        };
        cam.principal_point = notele_core::geometry::ImagePoint::new(24.0, 12.0);
        let mut picture = Planar {
            width: 48,
            height: 24,
            y: vec![400; 48 * 24],
            cb: vec![480; 24 * 24],
            cr: vec![520; 24 * 24],
        };
        let first = session
            .prepare(&picture, &cam, &SurfaceModel::Flat)
            .unwrap();
        let second = session
            .prepare(&picture, &cam, &SurfaceModel::Flat)
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(session.stats.draws, 1);
        cam.pose.ptz.pan_rad += 0.001;
        session
            .prepare(&picture, &cam, &SurfaceModel::Flat)
            .unwrap();
        assert_eq!(session.stats.draws, 2);
        assert_eq!(session.regions[0].plate.data_bytes(), bytes);
        let holds = session.stats.lighting_hold_frames;
        picture.y.pop();
        assert!(
            session
                .prepare(&picture, &cam, &SurfaceModel::Flat)
                .is_err()
        );
        assert_eq!(session.stats.lighting_hold_frames, holds);
    }

    #[test]
    fn multi_region_hold_is_global_and_region_order_is_not_identity() {
        let mut session = Session {
            regions: [1001, 1002]
                .into_iter()
                .map(|id| Region {
                    plate: crate::plate::tests::fixture_with_id(id),
                    health: PlateHealth::default(),
                    cached: None,
                })
                .collect(),
            hold: LightingHold::default(),
            lut: Lut {
                nodes: vec![0.0; notele_matte::lut::LUT_LEN],
            },
            stats: PlateStats::default(),
        };
        let mut expected = session.regions();
        expected.reverse();
        assert!(session.matches_regions(&expected));
        expected[0].graphic[0] += 0.01;
        assert!(!session.matches_regions(&expected));
        let mut cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(4101),
        );
        cam.raster = notele_core::geometry::ImageSize {
            width: 48,
            height: 24,
        };
        cam.principal_point = notele_core::geometry::ImagePoint::new(24.0, 12.0);
        let picture = Planar {
            width: 48,
            height: 24,
            y: vec![400; 48 * 24],
            cb: vec![480; 24 * 24],
            cr: vec![520; 24 * 24],
        };
        // Zero colour key deliberately makes every sensor patch unusable.
        for _ in 0..30 {
            session
                .prepare(&picture, &cam, &SurfaceModel::Flat)
                .unwrap();
        }
        assert_eq!(session.stats.lighting_hold_frames, 30);
        assert_eq!(session.stats.lighting_alarms, 30);
        assert_eq!(session.stats.draws, 2);
        session
            .prepare(&picture, &cam, &SurfaceModel::Flat)
            .unwrap();
        assert_eq!(session.stats.lighting_alarms, 31);
        assert_eq!(session.stats.fit_samples, 31);
    }

    #[test]
    fn empty_plate_stats_are_explicit_not_fabricated_samples() {
        let stats = PlateStats::default().json();
        assert_eq!(stats["region_frame_samples"], 0);
        assert!(stats["region_paintable_min"].is_null());
        assert!(stats["patches_used_min"].is_null());
    }

    #[test]
    fn verified_gpu_output_recovers_after_ambiguity_without_a_rate_bypass() {
        // R16 decision 2: at d_lo 64 / w_c 0.5 every in-family explanation of
        // this plate stays within d_lo of the proposal (Y at most ~42 codes
        // from identity on a Y 400 plate), so the dissent is immaterial and
        // the frame applies, counted. At the default preset tolerance
        // (d_lo 24, w_c 2) the same dissent is material: refuse, alarm,
        // suppress, then recover on the next verified frame.
        for (tolerance, material) in [((24.0, 88.0, 2.0), true), ((64.0, 128.0, 0.5), false)] {
            recovers_after_ambiguity(tolerance, material);
        }
    }

    fn recovers_after_ambiguity((d_lo, d_hi, w_c): (f32, f32, f32), material: bool) {
        let mut preset =
            crate::matte::load_preset(&crate::matte::default_preset_path().unwrap()).unwrap();
        preset.include.truncate(1);
        preset.include[0].centre = notele_matte::YCbCr10 {
            y: 400,
            cb: 480,
            cr: 520,
        };
        preset.include[0].inner = [64.0; 3];
        preset.include[0].outer = [128.0; 3];
        preset.exclude.clear();
        preset.blend.clear();
        preset.difference = Some(plate::DifferenceParams {
            d_lo,
            d_hi,
            w_c,
            ..plate::DifferenceParams::default()
        });
        let mut cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(4101),
        );
        cam.raster = notele_core::geometry::ImageSize {
            width: 64,
            height: 16,
        };
        let mut view = PlateView {
            width: 64,
            height: 16,
            y: vec![400.0; 1024],
            cb: vec![480.0; 1024],
            cr: vec![520.0; 1024],
            valid: vec![1; 1024],
            patch: (0..1024).map(|i| (i / 64 + 1) as u8).collect(),
            support: None,
        };
        view.support = plate::PlateSupport::of_view(&view).map(std::sync::Arc::new);
        let mut session = Session::new(vec![crate::plate::tests::fixture()], &preset).unwrap();
        session.regions[0].cached = Some((cam.clone(), view));
        let mut keyer = GpuKeyer::new(notele_render::GpuContext::new().unwrap(), preset);
        let clean = Planar {
            width: 64,
            height: 16,
            y: vec![400; 1024],
            cb: vec![480; 512],
            cr: vec![520; 512],
        };
        let mut ambiguous = clean.clone();
        // D-055: an in-family lookalike (g 1.08), so the refusal is genuine
        // ambiguity rather than an out-of-family proposal.
        ambiguous.y[..576].fill(427);
        ambiguous.cb[..288].fill(488);
        ambiguous.cr[..288].fill(512);
        for (n, picture, verified) in [
            (0, &clean, true),
            (1, &ambiguous, !material),
            (2, &clean, true),
        ] {
            let keyed = session
                .key(&mut keyer, picture, None, n, &cam, &SurfaceModel::Flat)
                .unwrap();
            assert_eq!(keyed.lighting_confidence == 1.0, verified);
            if verified {
                assert!(keyed.output_matte().iter().all(|k| *k > 60000));
            } else {
                assert!(keyed.output_matte().iter().all(|k| *k == 0));
            }
        }
        let refused = u64::from(material);
        assert_eq!(session.stats.lighting_alarms, refused);
        assert_eq!(session.stats.ambiguous_majority_frames, refused);
        assert_eq!(session.stats.immaterial_ambiguity_frames, 1 - refused);
        assert_eq!(session.stats.longest_lighting_hold, refused as u32);
    }

    #[test]
    fn unsupported_first_frame_suppresses_the_real_key_composite_seam() {
        let mut preset =
            crate::matte::load_preset(&crate::matte::default_preset_path().unwrap()).unwrap();
        preset.include.truncate(1);
        preset.include[0].centre = notele_matte::YCbCr10 {
            y: 400,
            cb: 480,
            cr: 520,
        };
        preset.include[0].inner = [64.0; 3];
        preset.include[0].outer = [128.0; 3];
        preset.exclude.clear();
        preset.blend.clear();
        preset.difference = Some(plate::DifferenceParams::default());
        let mut session = Session::new(vec![], &preset).unwrap();
        let mut keyer = GpuKeyer::new(notele_render::GpuContext::new().unwrap(), preset);
        let mut cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(4101),
        );
        cam.raster = notele_core::geometry::ImageSize {
            width: 16,
            height: 8,
        };
        let picture = Planar {
            width: 16,
            height: 8,
            y: vec![400; 128],
            cb: vec![480; 64],
            cr: vec![520; 64],
        };
        let keyed = session
            .key(&mut keyer, &picture, None, 0, &cam, &SurfaceModel::Flat)
            .unwrap();
        assert!(
            keyed.matte.iter().all(|k| *k > 60000),
            "fixture must expose visible raw paint"
        );
        let stripe = vec![1.0; 128];
        let composed = crate::matte::sheet::stripe_tile(&picture, &keyed.output_matte(), &stripe);
        let clean = crate::matte::sheet::picture_tile(&picture);
        assert!(
            composed.rgb == clean.rgb,
            "unverified first-frame output must be clean video"
        );
        assert_eq!(keyed.lighting_confidence, 0.0);
        assert_eq!(session.stats.lighting_alarms, 1);
        // No plate in view at all: zero usable patches, counted by name.
        assert_eq!(session.stats.fewer_than_four_usable_patches_frames, 1);
    }

    #[test]
    fn fewer_than_four_usable_patches_is_an_explicit_per_clip_counter() {
        // R20 review item 4: three flat sensor patches only. The frame
        // refuses and suppresses, and the reason is counted in the clip's
        // plate_stats rather than inferred from the absence of others.
        let mut preset =
            crate::matte::load_preset(&crate::matte::default_preset_path().unwrap()).unwrap();
        preset.include.truncate(1);
        preset.include[0].centre = notele_matte::YCbCr10 {
            y: 400,
            cb: 480,
            cr: 520,
        };
        preset.include[0].inner = [64.0; 3];
        preset.include[0].outer = [128.0; 3];
        preset.exclude.clear();
        preset.blend.clear();
        preset.difference = Some(plate::DifferenceParams::default());
        let mut cam = notele_core::conformance::random_camera(
            &mut notele_core::conformance::SplitMix64::new(4101),
        );
        cam.raster = notele_core::geometry::ImageSize {
            width: 64,
            height: 16,
        };
        let mut view = PlateView {
            width: 64,
            height: 16,
            y: vec![400.0; 1024],
            cb: vec![480.0; 1024],
            cr: vec![520.0; 1024],
            valid: vec![1; 1024],
            patch: (0..1024)
                .map(|i| if i / 64 < 3 { (i / 64 + 1) as u8 } else { 0 })
                .collect(),
            support: None,
        };
        view.support = plate::PlateSupport::of_view(&view).map(std::sync::Arc::new);
        let mut session = Session::new(vec![crate::plate::tests::fixture()], &preset).unwrap();
        session.regions[0].cached = Some((cam.clone(), view));
        let mut keyer = GpuKeyer::new(notele_render::GpuContext::new().unwrap(), preset);
        let clean = Planar {
            width: 64,
            height: 16,
            y: vec![400; 1024],
            cb: vec![480; 512],
            cr: vec![520; 512],
        };
        for n in 0..2 {
            let keyed = session
                .key(&mut keyer, &clean, None, n, &cam, &SurfaceModel::Flat)
                .unwrap();
            assert_eq!(keyed.lighting_confidence, 0.0);
            assert!(keyed.output_matte().iter().all(|k| *k == 0));
        }
        assert_eq!(session.stats.fewer_than_four_usable_patches_frames, 2);
        assert_eq!(session.stats.fewer_than_four_consensus_patches_frames, 0);
        assert_eq!(session.stats.other_no_fit_frames, 0);
        assert_eq!(session.stats.ambiguous_majority_frames, 0);
        let json = session.stats.json();
        assert_eq!(json["fewer_than_four_usable_patches_frames"], 2);
        assert_eq!(json["patches_used_min"], 3);
    }
}
