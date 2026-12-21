//! R16 review decisions on the checked (display) fit, PR #43:
//! 1. the plate-range check covers the plate's actual colour support, not
//!    its per-channel box;
//! 2. ambiguity refuses only when material: when some feasible in-family
//!    explanation lies more than `d_lo` (w_c weighted) from the proposal over
//!    that support. Immaterial ambiguity applies and is counted.
//!
//! The observation-only fit (no preset, `fit_correction_regions*`) has no
//! tolerance to judge materiality and still refuses every feasible dissent;
//! the four-clean boundary, dual-feasible and zero-hold tests in
//! `majority_tests.rs` run there, unchanged.
use super::*;

fn cover(pic: &mut [Vec<u16>; 3], count: usize, colour: [u16; 3]) {
    pic[0][..count * 64].fill(colour[0]);
    pic[1][..count * 32].fill(colour[1]);
    pic[2][..count * 32].fill(colour[2]);
}
fn frame<'a>(view: &PlateView, pic: &'a [Vec<u16>; 3]) -> FrameView<'a> {
    FrameView::Planar16(PlanarFrame {
        width: view.width,
        height: view.height,
        y: &pic[0],
        cb: &pic[1],
        cr: &pic[2],
    })
}
fn params(d_lo: f32, w_c: f32) -> DifferenceParams {
    DifferenceParams {
        d_lo,
        d_hi: d_lo + 64.0,
        w_c,
        ..DifferenceParams::default()
    }
}
fn checked(view: &PlateView, pic: &[Vec<u16>; 3], p: &DifferenceParams) -> (Fit, FitDiagnostics) {
    let raw = vec![1.0; view.valid.len()];
    let fit = fit_correction_regions_checked(&frame(view, pic), &[view], &raw, p).unwrap();
    let (observed, detail) =
        fit_correction_regions_checked_diagnostic(&frame(view, pic), &[view], &raw, p).unwrap();
    assert_eq!(fit, observed, "the diagnostic observes the same decision");
    (fit, detail)
}
/// Nine patches show an in-family g 1.08 lookalike (the proposal), seven show
/// the unchanged plate (a feasible in-family dissent); the live GPU seam test
/// in `notele-tools` uses the same picture. (The 8/8 split of the D-055 dual
/// test refuses earlier, at the consensus, so it never reaches the guard.)
fn dual() -> (PlateView, [Vec<u16>; 3]) {
    let (view, mut pic, _) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 9, [427, 488, 512]);
    (view, pic)
}

#[test]
fn r16_immaterial_dual_explanations_apply_and_are_counted() {
    let (view, pic) = dual();
    // Over the plate's only colour (400, 480, 520) the two explanations differ
    // by about 27 codes in Y and 8 in Cb/Cr: within d_lo 64 at w_c 0.5.
    let (fit, d) = checked(&view, &pic, &params(64.0, 0.5));
    assert!(
        fit.correction.is_some(),
        "immaterial ambiguity must apply: {}",
        d.failure_reason
    );
    assert!(fit.immaterial_ambiguity, "and must be counted");
    assert_eq!(d.failure_reason, "");
    assert!(d.alternative.is_some(), "the dissent is still reported");
    let distance = fit.prediction_distance_codes.unwrap();
    assert!(distance <= 64.0, "{distance}");
    let split = d.plate_range.unwrap();
    assert!(split.alternative_distance_codes.unwrap() <= distance);
    let state = LightingHold::default().update(fit.correction);
    assert_eq!(state.confidence, 1.0);
    assert!(!state.alarm);
    // The observation-only fit still refuses the same frame.
    let raw = vec![1.0; view.valid.len()];
    let (observed, od) =
        fit_correction_regions_diagnostic(&frame(&view, &pic), &[&view], &raw).unwrap();
    assert!(observed.correction.is_none());
    assert_eq!(od.failure_reason, "ambiguous_majority");
}

#[test]
fn r16_material_dual_explanations_refuse_and_alarm_on_the_first_frame() {
    // Default preset (d_lo 24, w_c 2): sqrt(27^2 + (2*8)^2 * 2) is about 35.
    let (view, pic) = dual();
    let (fit, d) = checked(&view, &pic, &DifferenceParams::default());
    assert!(fit.correction.is_none(), "{fit:?}");
    assert_eq!(fit.unsupported_reason, "ambiguous_majority");
    assert!(!fit.immaterial_ambiguity);
    assert!(fit.prediction_distance_codes.unwrap() > 24.0);
    assert!(d.alternative.is_some());
    let state = LightingHold::default().update(fit.correction);
    assert_eq!(state.held_frames, 1);
    assert!(state.alarm);
    assert_eq!(state.confidence, 0.0);
}

#[test]
fn r16_ambiguity_refuses_just_over_d_lo_and_applies_just_under() {
    let (view, pic) = dual();
    let (fit, _) = checked(&view, &pic, &params(64.0, 0.5));
    let distance = fit.prediction_distance_codes.unwrap() as f32;
    // d_lo a hundredth of a code below the largest in-family distance: one
    // explanation is just over d_lo, so the dissent is material.
    let (over, d) = checked(&view, &pic, &params(distance - 0.01, 0.5));
    assert!(over.correction.is_none(), "{distance}: {over:?}");
    assert_eq!(over.unsupported_reason, "ambiguous_majority");
    assert_eq!(d.failure_reason, "ambiguous_majority");
    assert!(!over.immaterial_ambiguity);
    assert!(LightingHold::default().update(over.correction).alarm);
    let (under, _) = checked(&view, &pic, &params(distance + 0.01, 0.5));
    assert!(under.correction.is_some(), "{distance}: {under:?}");
    assert!(under.immaterial_ambiguity);
}

/// Plate texels outside the sensor patches (patch 0) at (700, 480, 520) and
/// (400, 600, 600): the per-channel box adds the corner (700, 600, 600), which
/// is not a plate colour.
fn two_paints() -> (PlateView, [Vec<u16>; 3]) {
    let (mut view, pic, _) = scene(1.0, 0.0, 0, 0.0, true);
    for (i, colour) in [(0, [700.0, 480.0, 520.0]), (1, [400.0, 600.0, 600.0])] {
        view.patch[i] = 0;
        view.y[i] = colour[0];
        view.cb[i] = colour[1];
        view.cr[i] = colour[2];
    }
    view.support = PlateSupport::of_view(&view).map(std::sync::Arc::new);
    (view, pic)
}

/// Support and box distances of `two_paints` at w_c 2, measured at a d_lo
/// that refuses nothing. Pinned so the RED control on 8589c4a (box decision)
/// can use a literal d_lo between them.
const TWO_PAINTS_SUPPORT: f64 = 35.1129;
const TWO_PAINTS_BOX: f64 = 40.3787;

#[test]
fn r16_plate_range_covers_actual_colours_not_box_corners() {
    let (view, pic) = two_paints();
    let (fit, d) = checked(&view, &pic, &params(1000.0, 2.0));
    let split = d.plate_range.unwrap();
    let (support, boxed) = (
        split.distance_codes.unwrap(),
        split.box_distance_codes.unwrap(),
    );
    eprintln!(
        "two paints: support {support:.4} box {boxed:.4} vertices {}",
        split.support_vertices
    );
    assert!(fit.correction.is_some());
    assert!(support + 1.0 < boxed, "{support} vs {boxed}");
    assert!((support - TWO_PAINTS_SUPPORT).abs() < 0.05, "{support}");
    assert!((boxed - TWO_PAINTS_BOX).abs() < 0.05, "{boxed}");
    // Between the two: the actual colours are within d_lo, the box is not.
    let d_lo = ((support + boxed) / 2.0) as f32;
    let (fit, d) = checked(&view, &pic, &params(d_lo, 2.0));
    assert!(fit.correction.is_some(), "{}", d.failure_reason);
    assert!(!fit.immaterial_ambiguity);
}
