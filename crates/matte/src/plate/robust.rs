//! Patch-balanced robust scalar fitting, with no temporal or per-pixel state.
use super::*;
#[path = "feasibility.rs"]
mod feasibility;

const NOISE_FLOOR_CODES: f64 = 6.0;
const NORMAL_MAD: f64 = 1.4826;
const AFFINE_SPAN_CODES: f64 = 64.0;
const PAIR_SPAN_CODES: f64 = 16.0;

#[derive(Default)]
struct Samples {
    plate: [Vec<f64>; 3],
    frame: [Vec<f64>; 3],
    delta: [Vec<f64>; 3],
    paintable: usize,
}
#[derive(Clone, Copy, Default)]
struct Summary {
    p: [f64; 3],
    f: [f64; 3],
    mad: [f64; 3],
}
fn median(values: &mut [f64]) -> f64 {
    values.sort_unstable_by(f64::total_cmp);
    let n = values.len();
    if n.is_multiple_of(2) {
        (values[n / 2 - 1] + values[n / 2]) * 0.5
    } else {
        values[n / 2]
    }
}
fn location_spread(values: &mut [f64]) -> (f64, f64) {
    let m = median(values);
    let mut deviations: Vec<_> = values.iter().map(|x| (x - m).abs()).collect();
    (m, median(&mut deviations))
}
// A strict majority must span 64 codes, not just two leverage endpoints.
fn conditioned_span(mut xs: Vec<f64>) -> f64 {
    xs.sort_unstable_by(f64::total_cmp);
    xs.windows(xs.len() / 2 + 1)
        .map(|w| w[w.len() - 1] - w[0])
        .fold(f64::INFINITY, f64::min)
}
type Solution = (Correction, [bool; 3], [&'static str; 3], [f64; 3]);
fn solve(summaries: &[Summary], usable: &[bool]) -> Option<Solution> {
    let selected: Vec<_> = summaries
        .iter()
        .zip(usable)
        .filter_map(|(s, u)| u.then_some(s))
        .collect();
    if selected.len() < MIN_PATCHES {
        return None;
    }
    let mut c = Correction::IDENTITY;
    let mut offset_only = [false; 3];
    let mut models = [""; 3];
    let mut spans = [0.0; 3];
    for ch in 0..3 {
        spans[ch] = conditioned_span(selected.iter().map(|s| s.p[ch]).collect());
    }
    // Y: D-050's two models. Membership of the D-055 family is checked by the
    // caller on the final proposal, never forced here.
    let (gain, offset) = if spans[0] >= AFFINE_SPAN_CODES {
        // Siegel repeated median: unlike all-pairs Theil-Sen, its replacement
        // breakdown approaches 50%, supporting 6/16 occupied sensor patches.
        let mut slopes = Vec::new();
        for a in &selected {
            let mut inner: Vec<_> = selected
                .iter()
                .filter_map(|b| {
                    let dx = b.p[0] - a.p[0];
                    (dx.abs() >= PAIR_SPAN_CODES).then(|| (b.f[0] - a.f[0]) / dx)
                })
                .collect();
            if !inner.is_empty() {
                slopes.push(median(&mut inner));
            }
        }
        if slopes.len() < MIN_PATCHES {
            return None;
        }
        let g = median(&mut slopes);
        let mut intercepts: Vec<_> = selected.iter().map(|s| s.f[0] - g * s.p[0]).collect();
        models[0] = "affine_repeated_median";
        (g, median(&mut intercepts))
    } else {
        let mut ratios: Vec<_> = selected
            .iter()
            .filter_map(|s| {
                let x = s.p[0] - 64.0;
                (x.abs() >= PAIR_SPAN_CODES).then(|| (s.f[0] - 64.0) / x)
            })
            .collect();
        if ratios.len() < MIN_PATCHES || ratios.len() * 2 <= selected.len() {
            return None;
        }
        let g = median(&mut ratios);
        models[0] = "gain_about_black_64";
        (g, 64.0 * (1.0 - g))
    };
    c.gain[0] = gain as f32;
    c.offset[0] = offset as f32;
    // Cb/Cr (D-055): the same gain about neutral, plus the median shift. One
    // illuminance change scales every encoded channel by one factor.
    let g = f64::from(c.gain[0]);
    for ch in 1..3 {
        let pivot = FAMILY_PIVOT[ch];
        let mut shifts: Vec<_> = selected
            .iter()
            .map(|s| (s.f[ch] - pivot) - g * (s.p[ch] - pivot))
            .collect();
        models[ch] = "shared_gain_about_neutral";
        offset_only[ch] = false;
        c.gain[ch] = c.gain[0];
        c.offset[ch] = (pivot * (1.0 - g) + median(&mut shifts)) as f32;
    }
    Some((c, offset_only, models, spans))
}

/// The drawn plate's colour box over every valid texel, per channel.
fn plate_ranges(views: &[&PlateView]) -> [[f64; 2]; 3] {
    let mut ranges = [[f64::INFINITY, f64::NEG_INFINITY]; 3];
    for view in views {
        for (i, valid) in view.valid.iter().enumerate() {
            if *valid != 0 {
                for (ch, value) in [view.y[i], view.cb[i], view.cr[i]].into_iter().enumerate() {
                    ranges[ch][0] = ranges[ch][0].min(f64::from(value));
                    ranges[ch][1] = ranges[ch][1].max(f64::from(value));
                }
            }
        }
    }
    ranges
}

/// The plate colour support the checked fit evaluates (R16 decision 1): the
/// union of the views' plate hulls. Refuses when a view has none, or when a
/// drawn colour range falls outside the support's bounds (the support was
/// not built from the colours this view shows).
fn plate_support(
    views: &[&PlateView],
    drawn: [[f64; 2]; 3],
) -> Result<Vec<[f64; 3]>, &'static str> {
    let mut vertices = Vec::new();
    let mut bounds = [[f64::INFINITY, f64::NEG_INFINITY]; 3];
    let mut seen: Vec<&std::sync::Arc<PlateSupport>> = Vec::new();
    for view in views {
        let Some(support) = view.support.as_ref() else {
            return Err("plate_support_missing");
        };
        if seen.iter().any(|s| std::sync::Arc::ptr_eq(s, support)) {
            continue;
        }
        seen.push(support);
        vertices.extend_from_slice(support.vertices());
        for (range, own) in bounds.iter_mut().zip(support.bounds()) {
            range[0] = range[0].min(own[0]);
            range[1] = range[1].max(own[1]);
        }
    }
    let covered = drawn.iter().zip(bounds).all(|(d, b)| {
        d[0] > d[1] || (d[0] >= b[0] - SUPPORT_MARGIN_CODES && d[1] <= b[1] + SUPPORT_MARGIN_CODES)
    });
    if vertices.is_empty() || !covered {
        return Err("plate_support_stale");
    }
    Ok(vertices)
}

/// Offline mechanism split of the plate-range check (R15 review F2, R16):
/// the decision's distance (plate colour support), the same check over the
/// drawn colour box (the R15/R16 decision), over the sensor colours only
/// (residual budgets without extrapolation) and bounds over the drawn
/// view's own colours. Never read by a decision.
fn plate_range_split(
    summaries: &[Summary],
    admitted: &[bool],
    c: Correction,
    views: &[&PlateView],
    params: &DifferenceParams,
    support: &[[f64; 3]],
    decision: &feasibility::Prediction,
) -> PlateRangeDiagnostic {
    let ranges = plate_ranges(views);
    let boxed = feasibility::prediction(summaries, admitted, c, ranges, params);
    let sensor = sensor_ranges(summaries, admitted);
    let local = feasibility::prediction(summaries, admitted, c, sensor, params);
    let colours = plate_colours(views);
    PlateRangeDiagnostic {
        plate_range_codes: ranges,
        sensor_range_codes: sensor,
        distance_codes: Some(decision.distance),
        spread_codes: Some(decision.spread),
        box_distance_codes: Some(boxed.distance),
        support_vertices: support.len(),
        sensor_range_distance_codes: Some(local.distance),
        sensor_range_spread_codes: Some(local.spread),
        alternative_distance_codes: None,
        support_distance_bounds_codes: feasibility::support_bounds(
            summaries,
            admitted,
            c,
            &colours,
            f64::from(params.w_c),
            SUPPORT_PROBES,
        ),
        support_colours: colours.len(),
        proposal: Some(c),
        subsets: Vec::new(),
    }
}

/// Exact-joint probes behind the support lower bound (diagnostic).
const SUPPORT_PROBES: usize = 64;

/// The drawn plate's distinct valid colours (diagnostic).
fn plate_colours(views: &[&PlateView]) -> Vec<[f64; 3]> {
    let mut seen = std::collections::HashSet::new();
    let mut colours = Vec::new();
    for view in views {
        for (i, valid) in view.valid.iter().enumerate() {
            let colour = [view.y[i], view.cb[i], view.cr[i]];
            if *valid != 0 && seen.insert(colour.map(f32::to_bits)) {
                colours.push(colour.map(f64::from));
            }
        }
    }
    colours
}

/// The admitted sensor patches' plate colours, per channel (diagnostic).
fn sensor_ranges(summaries: &[Summary], admitted: &[bool]) -> [[f64; 2]; 3] {
    let mut ranges = [[f64::INFINITY, f64::NEG_INFINITY]; 3];
    for (s, _) in summaries.iter().zip(admitted).filter(|(_, a)| **a) {
        for (range, value) in ranges.iter_mut().zip(s.p) {
            range[0] = range[0].min(value);
            range[1] = range[1].max(value);
        }
    }
    ranges
}

/// D-065: the fit reads ring 1 first and adds ring 2 only when ring 1 alone
/// ends with fewer than four usable, consensus or final-inlier patches. Any
/// other ring-1 outcome, applied or refused, is final. Ring-1 labels lie only
/// where `valid` is 1 and ring-2 labels only where it is 0 (D-063 (e)), so a
/// view without ring-2 pixels runs the single stage exactly as before.
pub(super) fn fit(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
    detail: Option<&mut FitDiagnostics>,
    params: Option<&DifferenceParams>,
) -> Result<Fit, PlateError> {
    let ring2 = views.iter().any(|view| {
        view.patch
            .iter()
            .zip(&view.valid)
            .any(|(label, valid)| *label != 0 && *valid == 0)
    });
    if !ring2 {
        return fit_stage(frame, views, colour_raw, detail, params, Rings::All);
    }
    let mut inner_detail = detail.as_ref().map(|d| FitDiagnostics {
        collect_subsets: d.collect_subsets,
        ..FitDiagnostics::default()
    });
    let inner = fit_stage(
        frame,
        views,
        colour_raw,
        inner_detail.as_mut(),
        params,
        Rings::One,
    )?;
    if !matches!(
        inner.no_fit_reason,
        "fewer_than_four_usable_patches"
            | "fewer_than_four_consensus_patches"
            | "fewer_than_four_final_inliers"
    ) {
        if let (Some(d), Some(inner_detail)) = (detail, inner_detail) {
            *d = inner_detail;
        }
        return Ok(inner);
    }
    let mut both = fit_stage(frame, views, colour_raw, detail, params, Rings::All)?;
    both.ring2_evidence = true;
    Ok(both)
}

/// Which drawn patch labels a stage reads (D-065).
#[derive(Clone, Copy, PartialEq)]
enum Rings {
    /// Ring 1 only: labels on valid plate pixels.
    One,
    /// Every drawn label, ring 2's tile pixels included.
    All,
}

fn fit_stage(
    frame: &FrameView<'_>,
    views: &[&PlateView],
    colour_raw: &[f32],
    mut detail: Option<&mut FitDiagnostics>,
    params: Option<&DifferenceParams>,
    rings: Rings,
) -> Result<Fit, PlateError> {
    let count = views
        .len()
        .checked_mul(MAX_PATCHES)
        .ok_or_else(|| error("views", "patch count overflow"))?;
    let mut samples: Vec<Samples> = (0..count).map(|_| Samples::default()).collect();
    for (region, view) in views.iter().enumerate() {
        for (i, raw) in colour_raw.iter().enumerate() {
            // Patch labels mark drawn sensor-patch colour (D-063: ring-2
            // tile pixels have valid 0; the key never reads them).
            if view.patch[i] == 0 || (rings == Rings::One && view.valid[i] == 0) {
                continue;
            }
            let sample = &mut samples[region * MAX_PATCHES + usize::from(view.patch[i] - 1)];
            sample.paintable += usize::from(*raw >= 0.9);
            let p = [view.y[i], view.cb[i], view.cr[i]];
            let f = frame.colour(i % view.width as usize, i / view.width as usize);
            for ch in 0..3 {
                sample.plate[ch].push(f64::from(p[ch]));
                sample.frame[ch].push(f64::from(f[ch]));
                sample.delta[ch].push(f64::from(f[ch]) - f64::from(p[ch]));
            }
        }
    }
    let mut fit = Fit::default();
    let mut summaries = vec![Summary::default(); count];
    let mut usable = vec![false; count];
    let mut diagnostics = Vec::new();
    for (i, sample) in samples.iter_mut().enumerate() {
        let n = sample.plate[0].len();
        let mut plate_mad = [0.0; 3];
        let mut limits = [0.0; 3];
        if n > 0 {
            fit.patches_seen += 1;
            for ch in 0..3 {
                let (p, spread) = location_spread(&mut sample.plate[ch]);
                summaries[i].p[ch] = p;
                plate_mad[ch] = spread;
                summaries[i].f[ch] = median(&mut sample.frame[ch]);
                summaries[i].mad[ch] = location_spread(&mut sample.delta[ch]).1;
                // |g-1| <= 1 for the existing [0.5,2] physical gain limits.
                // Texture scaling allowance + conservative captured-MAD noise
                // allowance. Six-code floor covers quantisation/frame noise.
                // No fitted value appears in this occupancy test.
                limits[ch] = NOISE_FLOOR_CODES + (1.0 + 3.0 * NORMAL_MAD) * spread;
            }
        }
        let reason = if n == 0 {
            "no_samples"
        } else if n < 16 {
            "too_few_pixels"
        } else if sample.paintable * 10 < n * 9 {
            "colour_gate"
        } else if (0..3).any(|ch| summaries[i].mad[ch] > limits[ch]) {
            "difference_spread"
        } else {
            usable[i] = true;
            "used"
        };
        if detail.is_some() {
            diagnostics.push(PatchFitDiagnostic {
                region: i / MAX_PATCHES,
                patch: i % MAX_PATCHES + 1,
                pixels: n as u64,
                paintable_pixels: sample.paintable,
                reason,
                residual_codes: None,
                plate_median: summaries[i].p,
                plate_mad,
                frame_median: summaries[i].f,
                difference_mad: summaries[i].mad,
                spread_limit_codes: limits,
                consensus_budget_codes: summaries[i]
                    .mad
                    .map(|m| NOISE_FLOOR_CODES + NORMAL_MAD * m),
            });
        }
    }
    fit.patches_used = usable.iter().filter(|u| **u).count();
    if let Some(d) = detail.as_deref_mut() {
        d.patches = diagnostics;
        for (summary, admitted) in summaries.iter().zip(&usable) {
            if *admitted {
                for ch in 0..3 {
                    d.residual_budget_codes[ch] = d.residual_budget_codes[ch]
                        .max(NOISE_FLOOR_CODES + NORMAL_MAD * summary.mad[ch]);
                }
            }
        }
    }
    if fit.patches_used < MIN_PATCHES {
        fit.no_fit_reason = "fewer_than_four_usable_patches";
        if let Some(d) = detail {
            d.failure_reason = "fewer_than_four_usable_patches";
        }
        return Ok(fit);
    }
    let Some((initial, _, _, _)) = solve(&summaries, &usable) else {
        fit.no_fit_reason = "unidentifiable_patch_consensus";
        if let Some(d) = detail {
            d.failure_reason = "unidentifiable_patch_consensus";
        }
        return Ok(fit);
    };
    if let Some(d) = detail.as_deref_mut() {
        d.initial = Some(initial);
        d.rejection_limit_codes = Some(NOISE_FLOOR_CODES);
    }
    let admitted = usable.clone();
    for i in 0..count {
        if !usable[i] {
            continue;
        }
        let s = &summaries[i];
        let mut sq = 0.0;
        let mut consistent = true;
        for ch in 0..3 {
            let r =
                s.f[ch] - (f64::from(initial.gain[ch]) * s.p[ch] + f64::from(initial.offset[ch]));
            sq += r * r;
            consistent &= r.abs() <= NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch];
        }
        usable[i] = consistent;
        if let Some(d) = detail.as_deref_mut() {
            d.patches[i].residual_codes = Some(sq.sqrt());
            if !consistent {
                d.patches[i].reason = "consensus_outlier";
            }
        }
    }
    fit.patches_used = usable.iter().filter(|u| **u).count();
    let rejected: Vec<_> = admitted
        .iter()
        .zip(&usable)
        .map(|(a, u)| *a && !*u)
        .collect();
    if let Some(d) = detail.as_deref_mut() {
        d.consensus_rejected = rejected.iter().filter(|r| **r).count();
    }
    if fit.patches_used < MIN_PATCHES {
        fit.no_fit_reason = "fewer_than_four_consensus_patches";
        if let Some(d) = detail {
            d.failure_reason = "fewer_than_four_consensus_patches";
        }
        return Ok(fit);
    }
    let Some((c, offset_only, models, spans)) = solve(&summaries, &usable) else {
        fit.no_fit_reason = "unidentifiable_consensus_refit";
        if let Some(d) = detail {
            d.failure_reason = "unidentifiable_consensus_refit";
        }
        return Ok(fit);
    };
    if c.family_reason() == "implausible_chroma" {
        fit.unsupported_reason = "implausible_chroma";
        fit.refused_proposal = Some(c);
        if let Some(d) = detail {
            d.failure_reason = "implausible_chroma";
            d.refused_proposal = Some(c);
        }
        return Ok(fit);
    }
    if c.check().is_err() {
        fit.no_fit_reason = "gain_bounds_or_nonfinite";
        if let Some(d) = detail {
            d.backstop_triggered = true;
            d.failure_reason = "gain_bounds_or_nonfinite";
        }
        return Ok(fit);
    }
    // D-055: a proposal outside the declared family is refused and reported,
    // never moved into range.
    if !c.family_reason().is_empty() {
        fit.unsupported_reason = "outside_lighting_family";
        fit.refused_proposal = Some(c);
        if let Some(d) = detail {
            d.failure_reason = "outside_lighting_family";
            d.refused_proposal = Some(c);
        }
        return Ok(fit);
    }
    // A refit can change which observations it supports. Never certify the
    // final proposal with the initial point estimate's inlier mask.
    for (s, u) in summaries.iter().zip(&mut usable) {
        *u &= (0..3).all(|ch| {
            (s.f[ch] - (f64::from(c.gain[ch]) * s.p[ch] + f64::from(c.offset[ch]))).abs()
                <= NOISE_FLOOR_CODES + NORMAL_MAD * s.mad[ch]
        });
    }
    fit.patches_used = usable.iter().filter(|u| **u).count();
    if fit.patches_used < MIN_PATCHES {
        fit.no_fit_reason = "fewer_than_four_final_inliers";
        if let Some(d) = detail {
            d.failure_reason = "fewer_than_four_final_inliers";
        }
        return Ok(fit);
    }
    let conflict = match feasibility::competing(&summaries, &admitted, c) {
        feasibility::Decision::Conflict(alternative) => Some(alternative),
        feasibility::Decision::Exhausted => {
            fit.unsupported_reason = "feasibility_budget_exhausted";
            if let Some(d) = detail {
                d.failure_reason = "feasibility_budget_exhausted";
            }
            return Ok(fit);
        }
        feasibility::Decision::Clear => None,
    };
    let Some(params) = params else {
        // Observation-only fit: no preset, so no materiality tolerance. Any
        // feasible dissenting explanation refuses, as before.
        if let Some(alternative) = conflict {
            fit.unsupported_reason = "ambiguous_majority";
            if let Some(d) = detail {
                d.failure_reason = "ambiguous_majority";
                d.alternative = Some(alternative);
                // The witness is a feasibility result on exactly four joint
                // observations, not a second point fit's estimated support.
                d.alternative_inliers = MIN_PATCHES;
            }
            return Ok(fit);
        }
        return Ok(applied(
            fit,
            c,
            offset_only,
            models,
            spans,
            &summaries,
            &usable,
            detail,
        ));
    };
    // R16 decision 1: the plate-range check covers the plate's actual colour
    // support, never a substitute for it.
    let support = match plate_support(views, plate_ranges(views)) {
        Ok(support) => support,
        Err(reason) => {
            fit.unsupported_reason = reason;
            if let Some(d) = detail {
                d.failure_reason = reason;
                d.alternative = conflict;
            }
            return Ok(fit);
        }
    };
    let prediction = feasibility::prediction_over(
        &summaries,
        &admitted,
        c,
        &support,
        SUPPORT_MARGIN_CODES,
        params,
    );
    fit.prediction_spread_codes = Some(prediction.spread);
    fit.prediction_distance_codes = Some(prediction.distance);
    if let Some(d) = detail.as_deref_mut() {
        // Offline mechanism only (R15 review F2). Never read by the decision.
        let mut split = plate_range_split(
            &summaries,
            &admitted,
            c,
            views,
            params,
            &support,
            &prediction,
        );
        if d.collect_subsets {
            split.subsets = feasibility::subset_distances(
                &summaries,
                &admitted,
                c,
                &support,
                SUPPORT_MARGIN_CODES,
                f64::from(params.w_c),
            );
        }
        if let Some(alternative) = conflict {
            split.alternative_distance_codes = Some(feasibility::correction_distance_over(
                c,
                alternative,
                &support,
                f64::from(params.w_c),
            ));
        }
        d.plate_range = Some(split);
        d.alternative = conflict;
    }
    // R16 decision 2: a dissenting in-family explanation refuses only if some
    // feasible in-family explanation (the dissenting one included) lies more
    // than d_lo from the proposal over the support, i.e. exactly when the
    // plate-range check above refuses. Otherwise it is immaterial: the frame
    // applies and the ambiguity is counted, never silent.
    let mut reason = prediction.reason;
    if conflict.is_some() {
        if reason == "unbounded_plate_prediction" {
            reason = "ambiguous_majority";
            if let Some(d) = detail.as_deref_mut() {
                d.alternative_inliers = MIN_PATCHES;
            }
        } else if reason.is_empty() {
            fit.immaterial_ambiguity = true;
        }
    }
    if !reason.is_empty() {
        fit.unsupported_reason = reason;
        if let Some(d) = detail {
            d.failure_reason = reason;
        }
        return Ok(fit);
    }
    Ok(applied(
        fit,
        c,
        offset_only,
        models,
        spans,
        &summaries,
        &usable,
        detail,
    ))
}

#[allow(clippy::too_many_arguments)]
fn applied(
    mut fit: Fit,
    c: Correction,
    offset_only: [bool; 3],
    models: [&'static str; 3],
    spans: [f64; 3],
    summaries: &[Summary],
    usable: &[bool],
    detail: Option<&mut FitDiagnostics>,
) -> Fit {
    fit.correction = Some(c);
    fit.offset_only = offset_only;
    if let Some(d) = detail {
        d.models = models;
        d.conditioned_span_codes = spans;
        let mut sum = 0.0;
        for (s, u) in summaries.iter().zip(usable) {
            if *u {
                for ch in 0..3 {
                    sum += (s.f[ch] - (f64::from(c.gain[ch]) * s.p[ch] + f64::from(c.offset[ch])))
                        .powi(2);
                }
            }
        }
        d.final_rms_codes = Some((sum / fit.patches_used as f64).sqrt());
    }
    fit
}
