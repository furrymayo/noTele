use super::*;
#[path = "robust.rs"]
mod robust;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Fit {
    pub correction: Option<Correction>,
    pub patches_seen: usize,
    pub patches_used: usize,
    /// Per-channel model used by the final successful fit, not live state.
    pub offset_only: [bool; 3],
    /// Unsupported physical evidence, distinct from an integrity/backstop error.
    pub unsupported_reason: &'static str,
    /// The final proposal refused as `outside_lighting_family` or
    /// `implausible_chroma` (D-055), for reporting; never applied.
    pub refused_proposal: Option<Correction>,
    /// Plate-range check, when it ran: per-channel spread of in-family
    /// explanations from the proposal, and the weighted distance vs `d_lo`.
    pub prediction_spread_codes: Option<[f64; 3]>,
    pub prediction_distance_codes: Option<f64>,
    /// R16 decision 2: a feasible dissenting in-family explanation existed
    /// but every in-family explanation stayed within `d_lo` of the proposal
    /// over the plate colour support, so the frame applied. Checked fit only.
    pub immaterial_ambiguity: bool,
    /// Why no proposal was formed at all (`fewer_than_four_usable_patches`,
    /// `fewer_than_four_consensus_patches`, `fewer_than_four_final_inliers`,
    /// `unidentifiable_patch_consensus`, `unidentifiable_consensus_refit`,
    /// `gain_bounds_or_nonfinite`), so callers count it instead of
    /// inferring it (R20 review item 4). Empty when a proposal was formed.
    pub no_fit_reason: &'static str,
    /// D-065: the decision read ring 2, because ring 1 alone had fewer than
    /// four patches. Diagnostic only; no decision reads it.
    pub ring2_evidence: bool,
}

/// Optional, transient observation of the same fit used by the live caller.
/// No diagnostic history or per-pixel state is retained by the keyer.
#[derive(Clone, Debug)]
pub struct PatchFitDiagnostic {
    pub region: usize,
    pub patch: usize,
    pub pixels: u64,
    pub paintable_pixels: usize,
    pub reason: &'static str,
    /// Vector residual of the patch medians against the robust initial model.
    pub residual_codes: Option<f64>,
    pub plate_median: [f64; 3],
    pub plate_mad: [f64; 3],
    pub frame_median: [f64; 3],
    pub difference_mad: [f64; 3],
    pub spread_limit_codes: [f64; 3],
    pub consensus_budget_codes: [f64; 3],
}

#[derive(Clone, Debug, Default)]
pub struct FitDiagnostics {
    pub patches: Vec<PatchFitDiagnostic>,
    pub initial: Option<Correction>,
    pub rejection_limit_codes: Option<f64>,
    pub final_rms_codes: Option<f64>,
    pub failure_reason: &'static str,
    pub models: [&'static str; 3],
    pub conditioned_span_codes: [f64; 3],
    pub backstop_triggered: bool,
    pub alternative: Option<Correction>,
    pub alternative_inliers: usize,
    /// See `Fit::refused_proposal`.
    pub refused_proposal: Option<Correction>,
    pub consensus_rejected: usize,
    /// Componentwise maximum over admitted patches; per-patch budgets remain available.
    pub residual_budget_codes: [f64; 3],
    /// Offline mechanism split of a plate-range or ambiguity refusal (R15
    /// review F2). Never read by a decision.
    pub plate_range: Option<PlateRangeDiagnostic>,
    /// Input (R24): also rank every admitted four-patch subset by its
    /// distance in `plate_range.subsets`. Slow; set only by
    /// `fit_correction_regions_checked_subset_diagnostic`.
    pub collect_subsets: bool,
}

/// Where a checked fit's plate-range distance comes from. Offline only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PlateRangeDiagnostic {
    /// The drawn plate's colour box, per channel, that the check covers.
    pub plate_range_codes: [[f64; 2]; 3],
    /// The admitted sensor patches' plate colours (natural wood).
    pub sensor_range_codes: [[f64; 2]; 3],
    /// The decision's distance (plate colour support, R16 decision 1),
    /// compared with `d_lo`.
    pub distance_codes: Option<f64>,
    pub spread_codes: Option<[f64; 3]>,
    /// The same check over the drawn colour box (the R15/R16 decision).
    pub box_distance_codes: Option<f64>,
    /// Plate colour support vertices the decision evaluated.
    pub support_vertices: usize,
    /// The same check over the sensor colours only: what the residual
    /// budgets allow with no extrapolation from wood to paint.
    pub sensor_range_distance_codes: Option<f64>,
    pub sensor_range_spread_codes: Option<[f64; 3]>,
    /// Ambiguous frames: weighted distance between the proposal and the
    /// feasibility witness over the plate colour support (the guard uses the
    /// largest in-family distance, `distance_codes`; this is the witness's).
    pub alternative_distance_codes: Option<f64>,
    /// Bounds on the distance if the check covered the drawn plate's actual
    /// colours rather than its per-channel box (lower, upper). Offline only.
    pub support_distance_bounds_codes: Option<(f64, f64)>,
    /// Distinct plate colours behind those bounds.
    pub support_colours: usize,
    /// The proposal the check measured explanations against.
    pub proposal: Option<Correction>,
    /// Per admitted four-patch subset with a joint in-family explanation,
    /// where its distance peaks (R24). The largest `distance_codes` here is
    /// the decision's distance. Offline only.
    pub subsets: Vec<SubsetDistanceDiagnostic>,
}

/// One four-patch subset's explanation farthest from the proposal over the
/// plate colour support (R24 attribution). Offline only.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SubsetDistanceDiagnostic {
    /// Indices into `FitDiagnostics::patches`.
    pub patch_indices: [usize; 4],
    /// The subset's joint shared-gain interval.
    pub gain_interval: [f64; 2],
    /// The shared gain, support colour and weighted distance at the peak.
    pub gain: f64,
    pub colour: [f64; 3],
    pub distance: f64,
    /// Per channel at the peak: |difference| bound, explanation gain minus
    /// proposal gain, and the half width of the admitted shift interval.
    pub channel_codes: [f64; 3],
    pub slope: [f64; 3],
    pub half_width_codes: [f64; 3],
}

/// Independent per-frame fit. Patch membership is fixed at capture/draw;
/// masking only admits/rejects scalar patches, never partitions the key.
/// Observation-only: use `fit_correction_regions_checked` for display authorization.
/// Shape/value errors must not masquerade as insufficient usable patch data.
pub fn fit_correction(
    frame: &FrameView<'_>,
    view: &PlateView,
    colour_raw: &[f32],
) -> Result<Fit, PlateError> {
    fit_correction_regions(frame, &[view], colour_raw)
}

/// Equal-weight robust capture-patch summaries across regions yield one global
/// per-frame fit. This has no temporal state; callers retain one LightingHold.
pub fn fit_correction_regions(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
) -> Result<Fit, PlateError> {
    fit_regions(frame, views, colour_raw, None, None)
}

/// Display authorization also needs the preset's materiality budget over the
/// drawn plate's full colour range, not only agreement at sensor colours.
pub fn fit_correction_regions_checked(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
    params: &DifferenceParams,
) -> Result<Fit, PlateError> {
    params.check()?;
    fit_regions(frame, views, colour_raw, None, Some(params))
}

/// Offline inspection only; observes the identical fit/rejection decisions.
pub fn fit_correction_regions_diagnostic(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
) -> Result<(Fit, FitDiagnostics), PlateError> {
    let mut detail = FitDiagnostics::default();
    let fit = fit_regions(frame, views, colour_raw, Some(&mut detail), None)?;
    Ok((fit, detail))
}

/// Diagnostic observation of the same checked fit used for display. The caller
/// supplies the actual selected preset, never an implicit error allowance.
pub fn fit_correction_regions_checked_diagnostic(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
    params: &DifferenceParams,
) -> Result<(Fit, FitDiagnostics), PlateError> {
    params.check()?;
    let mut detail = FitDiagnostics::default();
    let fit = fit_regions(frame, views, colour_raw, Some(&mut detail), Some(params))?;
    Ok((fit, detail))
}

/// As `fit_correction_regions_checked_diagnostic`, plus the R24 per-subset
/// distances (offline attribution only; observes the identical decision).
pub fn fit_correction_regions_checked_subset_diagnostic(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
    params: &DifferenceParams,
) -> Result<(Fit, FitDiagnostics), PlateError> {
    params.check()?;
    let mut detail = FitDiagnostics {
        collect_subsets: true,
        ..FitDiagnostics::default()
    };
    let fit = fit_regions(frame, views, colour_raw, Some(&mut detail), Some(params))?;
    Ok((fit, detail))
}

fn fit_regions(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
    detail: Option<&mut FitDiagnostics>,
    params: Option<&DifferenceParams>,
) -> Result<Fit, PlateError> {
    frame.check().map_err(|e| error("frame", &e.to_string()))?;
    for view in views {
        view.check_frame(frame)?;
    }
    if colour_raw.len() != frame.width() as usize * frame.height() as usize {
        return Err(error("colour_raw", "length differs from view raster"));
    }
    if colour_raw
        .iter()
        .any(|v| !v.is_finite() || !(0.0..=1.0).contains(v))
    {
        return Err(error("colour_raw", "expected finite keys in [0, 1]"));
    }
    robust::fit(frame, views, colour_raw, detail, params)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LightingState {
    pub correction: Correction,
    pub held_frames: u32,
    pub alarm: bool,
    /// Zero on every unsupported frame; stored scalars are diagnostic only.
    pub confidence: f32,
    pub unsupported_reason: &'static str,
}
/// Exactly six correction scalars and one hold counter, independent of raster.
pub struct LightingHold {
    correction: Correction,
    held_frames: u32,
}
impl Default for LightingHold {
    fn default() -> Self {
        Self {
            correction: Correction::IDENTITY,
            held_frames: 0,
        }
    }
}
impl LightingHold {
    pub fn update(&mut self, fit: Option<Correction>) -> LightingState {
        let unsupported_reason = fit.map_or("no_fit", |c| {
            if c.check().is_err() {
                "invalid_correction"
            } else {
                // D-055 membership, including `implausible_chroma`.
                c.family_reason()
            }
        });
        if let Some(c) = fit.filter(|_| unsupported_reason.is_empty()) {
            self.correction = c;
            self.held_frames = 0;
        } else {
            self.held_frames = self.held_frames.saturating_add(1);
        }
        LightingState {
            correction: self.correction,
            held_frames: self.held_frames,
            alarm: self.held_frames > HOLD_FRAMES,
            confidence: if self.held_frames == 0 { 1.0 } else { 0.0 },
            unsupported_reason,
        }
    }
}
