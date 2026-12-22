use super::*;

fn scene(
    gain: f32,
    shift: f32,
    occupied: usize,
    fraction: f32,
    uniform: bool,
) -> (PlateView, [Vec<u16>; 3], Vec<f32>) {
    let mut view = PlateView {
        width: 64,
        height: 16,
        y: vec![0.0; 1024],
        cb: vec![0.0; 1024],
        cr: vec![0.0; 1024],
        valid: vec![1; 1024],
        patch: vec![0; 1024],
        support: None,
    };
    let mut pic = [vec![0; 1024], vec![0; 512], vec![0; 512]];
    for row in 0..16 {
        let base = [
            400.0 + if uniform { 0.0 } else { 2.0 * row as f32 },
            480.0,
            520.0,
        ];
        for x in 0..64 {
            let i = row * 64 + x;
            view.y[i] = base[0];
            view.cb[i] = base[1];
            view.cr[i] = base[2];
            view.patch[i] = (row + 1) as u8;
            let noise = if (x / 2) % 2 == 0 { -1.0 } else { 1.0 };
            let mut f = [
                64.0 + gain * (base[0] - 64.0) + noise,
                base[1] + shift + noise,
                base[2] - shift + noise,
            ];
            if row < occupied && (x as f32) < 64.0 * fraction {
                f = match row % 4 {
                    0 => [560.0, 480.0, 540.0], // wood-like tan, deliberately colour-paintable
                    1 => [940.0, 512.0, 512.0], // white jersey
                    2 => [f[0] + 120.0, f[1] + 20.0, f[2] - 15.0], // reflection-like highlight
                    _ => {
                        let d = (x as f32 - 32.0) / 24.0;
                        let factor = 1.0 - 0.35 * (-d * d).exp();
                        [64.0 + (f[0] - 64.0) * factor, f[1], f[2]]
                    }
                };
            }
            pic[0][i] = f[0].round().clamp(4.0, 1019.0) as u16;
            if x % 2 == 0 {
                pic[1][row * 32 + x / 2] = f[1].round() as u16;
                pic[2][row * 32 + x / 2] = f[2].round() as u16;
            }
        }
    }
    // The colour support a capture of this plate would carry (R16 decision 1).
    view.support = PlateSupport::of_view(&view).map(std::sync::Arc::new);
    (view, pic, vec![1.0; 1024]) // strongest case: the colour gate admits every contaminant
}
fn observe(view: &PlateView, pic: &[Vec<u16>; 3], raw: &[f32]) -> (Fit, FitDiagnostics) {
    fit_correction_regions_diagnostic(
        &FrameView::Planar16(PlanarFrame {
            width: view.width,
            height: view.height,
            y: &pic[0],
            cb: &pic[1],
            cr: &pic[2],
        }),
        &[view],
        raw,
    )
    .unwrap()
}
fn check(g: f32, s: f32, bad: usize, fraction: f32, uniform: bool) {
    let (v, p, r) = scene(g, s, bad, fraction, uniform);
    let (fit, d) = observe(&v, &p, &r);
    let c = fit.correction.unwrap_or_else(|| {
        panic!(
            "fit refused g={g} shift={s} bad={bad} fraction={fraction}: {}",
            d.failure_reason
        )
    });
    // No contamination case is rescued by a final physical/backstop rejection.
    assert_eq!(d.failure_reason, "");
    assert!(!d.backstop_triggered);
    let gain_tolerance = if g == 1.0 { 0.01 } else { 0.005 };
    let offset_tolerance = if g == 1.0 && s == 0.0 { 2.0 } else { 1.0 };
    assert!(
        (c.gain[0] - g).abs() <= gain_tolerance,
        "g={g} bad={bad} fraction={fraction} {c:?}"
    );
    assert!(
        (c.offset[0] - 64.0 * (1.0 - g)).abs() <= offset_tolerance,
        "{c:?}"
    );
    // D-055: chroma shares the Y gain about neutral 512. The scene's chroma
    // truth is `plate + shift`, so judge the corrected plate colour itself
    // (Cb 480, Cr 520), not D-050's gain-1 parameters.
    for (ch, plate, expected) in [(1, 480.0, 480.0 + s), (2, 520.0, 520.0 - s)] {
        assert_eq!(c.gain[ch], c.gain[0], "{c:?}");
        let predicted = c.gain[ch] * plate + c.offset[ch];
        assert!((predicted - expected).abs() <= offset_tolerance, "{c:?}");
    }
}
#[test]
fn robust_a_identity_with_one_to_six_partially_or_fully_occupied_patches() {
    for bad in 1..=6 {
        for fraction in [0.3, 0.5, 0.7, 1.0] {
            check(1.0, 0.0, bad, fraction, false);
        }
    }
}
#[test]
fn robust_b_clean_physical_lighting_changes_track() {
    // D-055: inside the family. 0.90/1.10 themselves round outside it
    // (366/336, 370/336 after 10-bit quantisation); see the refusal test.
    for g in [0.92, 0.95, 1.05, 1.08] {
        for s in [-8.0, 8.0] {
            check(g, s, 0, 0.0, false);
        }
    }
}
#[test]
fn robust_c_lighting_changes_and_occupancy_track_together() {
    for g in [0.92, 0.95, 1.05, 1.08] {
        for s in [-8.0, 8.0] {
            for bad in 1..=6 {
                for f in [0.3, 0.5, 0.7, 1.0] {
                    check(g, s, bad, f, false);
                }
            }
        }
    }
}
#[test]
fn robust_d_insufficient_unoccupied_support_uses_existing_hold() {
    let (mut v, mut p, r) = scene(1.0, 0.0, 0, 0.0, true);
    for row in 0..13 {
        for x in 0..64 {
            if x < 32 {
                p[0][row * 64 + x] = 940;
            }
        }
    }
    let (fit, _) = observe(&v, &p, &r);
    assert!(fit.correction.is_none());
    v.patch[3 * 64..].fill(0);
    assert!(observe(&v, &p, &r).0.correction.is_none());
}
#[test]
fn robust_e_uniform_wood_selects_physical_one_parameter_models() {
    for bad in 0..=6 {
        check(1.0, 0.0, bad, 1.0, true);
        let (v, p, r) = scene(1.05, 8.0, bad, 1.0, true);
        let (fit, d) = observe(&v, &p, &r);
        // D-055: no gain-1 offset-only chroma model; chroma shares Y's gain.
        assert_eq!(fit.offset_only, [false; 3]);
        assert_eq!(
            d.models,
            [
                "gain_about_black_64",
                "shared_gain_about_neutral",
                "shared_gain_about_neutral"
            ]
        );
    }
}
#[test]
fn robust_f_recorded_narrow_range_patch_pairs_do_not_replay_ols_blowup() {
    // D3 NFHS 4214 frame0 retained patch means, rounded to 0.1 code.
    // The legacy observer recorded MEANS, not medians/MAD: this is explicitly
    // a consensus-pair replay, not fabricated robust/raw-frame statistics.
    // No picture data is included. Six contaminated pairs, seven clean pairs.
    let pairs: [[f32; 6]; 13] = [
        [571.8, 433.5, 569.7, 571.5, 433.5, 569.8],
        [584.1, 431.4, 571.2, 584.5, 430.8, 571.3],
        [550.6, 436.6, 567.4, 550.6, 436.5, 567.7],
        [575.9, 432.7, 568.8, 193.0, 643.7, 473.6],
        [598.8, 429.1, 572.9, 598.8, 429.0, 573.0],
        [586.8, 430.8, 571.6, 586.3, 430.7, 571.9],
        [603.1, 428.4, 573.5, 603.1, 428.5, 573.3],
        [623.6, 425.2, 575.9, 562.7, 458.3, 584.9],
        [589.4, 430.6, 571.9, 245.3, 629.0, 632.2],
        [566.7, 434.2, 569.2, 246.3, 629.3, 632.8],
        [561.0, 435.0, 568.5, 245.9, 629.6, 633.3],
        [571.9, 433.3, 569.8, 571.2, 433.4, 569.6],
        [579.5, 432.1, 570.8, 523.1, 441.3, 564.1],
    ];
    let (mut v, mut p, mut raw) = scene(1.0, 0.0, 0, 0.0, true);
    for (row, pair) in pairs.iter().enumerate() {
        for x in 0..64 {
            let i = row * 64 + x;
            v.y[i] = pair[0];
            v.cb[i] = pair[1];
            v.cr[i] = pair[2];
            p[0][i] = pair[3].round() as u16;
            if x % 2 == 0 {
                p[1][row * 32 + x / 2] = pair[4].round() as u16;
                p[2][row * 32 + x / 2] = pair[5].round() as u16;
            }
        }
    }
    v.patch[13 * 64..].fill(0);
    raw[13 * 64..].fill(0.0);
    let (fit, d) = observe(&v, &p, &raw);
    let c = fit.correction.unwrap();
    assert_eq!(d.failure_reason, "");
    assert!(!d.backstop_triggered);
    assert!(c.gain.iter().all(|g| (*g - 1.0).abs() <= 0.01), "{c:?}");
    assert!(c.offset.iter().all(|o| o.abs() <= 2.0), "{c:?}");
}

#[test]
fn robust_g_six_fully_occupied_patches_with_one_adversarial_colour() {
    for colour in [[560, 480, 540], [940, 512, 512], [180, 600, 632]] {
        let (v, mut p, raw) = scene(1.0, 0.0, 0, 0.0, false);
        p[0][..6 * 64].fill(colour[0]);
        p[1][..6 * 32].fill(colour[1]);
        p[2][..6 * 32].fill(colour[2]);
        let (fit, d) = observe(&v, &p, &raw);
        assert!(!d.backstop_triggered);
        if let Some(c) = fit.correction {
            assert!(c.gain.iter().all(|g| (*g - 1.0).abs() <= 0.01), "{c:?}");
            assert!(c.offset.iter().all(|o| o.abs() <= 2.0), "{c:?}");
        } else {
            // D-050 revised availability cost: six identical jerseys may hold.
            assert_eq!(d.failure_reason, "ambiguous_majority");
            assert!(d.alternative_inliers >= MIN_PATCHES);
            assert_eq!(
                LightingHold::default().update(None).correction,
                Correction::IDENTITY
            );
        }
    }
}

#[test]
fn robust_h_conditioned_affine_consensus_tolerates_six_occupied_patches() {
    let (v, mut p, raw, expected) = fit_fixture();
    p[0][..6 * 32].fill(940);
    p[1][..6 * 16].fill(512);
    p[2][..6 * 16].fill(512);
    let (fit, d) = observe(&v, &p, &raw);
    assert!(!d.backstop_triggered);
    if let Some(c) = fit.correction {
        assert_eq!(
            d.models,
            [
                "affine_repeated_median",
                "shared_gain_about_neutral",
                "shared_gain_about_neutral"
            ]
        );
        for ch in 0..3 {
            assert!((c.gain[ch] - expected.gain[ch]).abs() < 1e-5, "{c:?}");
            assert!((c.offset[ch] - expected.offset[ch]).abs() < 1e-3, "{c:?}");
        }
    } else {
        // D-050: coherent dissent from six identical white jerseys costs tracking.
        assert_eq!(d.failure_reason, "ambiguous_majority");
        assert!(d.alternative_inliers >= MIN_PATCHES);
    }
}

#[path = "robust_effects_tests.rs"]
mod effects_tests;

#[path = "majority_tests.rs"]
mod majority_tests;

#[test]
fn checked_fit_accepts_bounded_sensor_colours_and_matches_diagnostics() {
    let (view, pic, raw) = scene(1.05, 8.0, 0, 0.0, true);
    let frame = FrameView::Planar16(PlanarFrame {
        width: view.width,
        height: view.height,
        y: &pic[0],
        cb: &pic[1],
        cr: &pic[2],
    });
    let params = DifferenceParams {
        d_lo: 64.0,
        d_hi: 128.0,
        w_c: 0.5,
        ..DifferenceParams::default()
    };
    let fit = fit_correction_regions_checked(&frame, &[&view], &raw, &params).unwrap();
    let (observed, detail) =
        fit_correction_regions_checked_diagnostic(&frame, &[&view], &raw, &params).unwrap();
    assert_eq!(fit, observed);
    assert!(
        fit.correction.is_some(),
        "bounded predictions must remain available: {}",
        detail.failure_reason
    );
    let state = LightingHold::default().update(fit.correction);
    assert_eq!(state.confidence, 1.0);
    assert!(!state.alarm);
    let mut invalid = params;
    invalid.w_c = f32::NAN;
    assert!(fit_correction_regions_checked(&frame, &[&view], &raw, &invalid).is_err());
}

#[test]
fn checked_fit_rejects_white_marking_extrapolation_even_if_every_sensor_is_an_inlier() {
    let (mut view, pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    // Remove one pixel from sensor membership, not plate coverage. A full affine
    // family at the narrow sensor colour leaves the white paint unidentified.
    view.patch[0] = 0;
    view.y[0] = 940.0;
    let stale = view.clone();
    // The white texel is part of this plate's capture, so its support has it.
    view.support = PlateSupport::of_view(&view).map(std::sync::Arc::new);
    let frame = FrameView::Planar16(PlanarFrame {
        width: view.width,
        height: view.height,
        y: &pic[0],
        cb: &pic[1],
        cr: &pic[2],
    });
    assert!(
        fit_correction_regions(&frame, &[&view], &raw)
            .unwrap()
            .correction
            .is_some()
    );
    let checked =
        fit_correction_regions_checked(&frame, &[&view], &raw, &DifferenceParams::default())
            .unwrap();
    assert!(
        checked.correction.is_none(),
        "white marking has feasible materially different predictions: {checked:?}"
    );
    assert_eq!(checked.unsupported_reason, "unbounded_plate_prediction");
    // R16 decision 1: a support built without the white texel is stale for
    // this view and refuses, rather than certifying over the wrong colours.
    let refused =
        fit_correction_regions_checked(&frame, &[&stale], &raw, &DifferenceParams::default())
            .unwrap();
    assert!(refused.correction.is_none());
    assert_eq!(refused.unsupported_reason, "plate_support_stale");
    let mut missing = view.clone();
    missing.support = None;
    let refused =
        fit_correction_regions_checked(&frame, &[&missing], &raw, &DifferenceParams::default())
            .unwrap();
    assert!(refused.correction.is_none());
    assert_eq!(refused.unsupported_reason, "plate_support_missing");
    // R15 review F2 mechanism diagnostic: the refusal comes from
    // extrapolating to the white texel, not from the sensor colours' budgets.
    let params = DifferenceParams::default();
    let (observed, detail) =
        fit_correction_regions_checked_diagnostic(&frame, &[&view], &raw, &params).unwrap();
    assert_eq!(
        observed, checked,
        "the diagnostic observes the same decision"
    );
    let split = detail.plate_range.expect("plate-range mechanism recorded");
    assert_eq!(split.distance_codes, checked.prediction_distance_codes);
    let (full, local) = (
        split.distance_codes.unwrap(),
        split.sensor_range_distance_codes.unwrap(),
    );
    assert!(full > f64::from(params.d_lo), "{full}");
    assert!(
        local <= f64::from(params.d_lo) && local <= full,
        "{local} vs {full}"
    );
    assert_eq!(split.plate_range_codes[0][1], 940.0);
    assert!(split.sensor_range_codes[0][1] < 940.0);
}

/// D-055 (d): lighting outside the declared family is refused with its own
/// reason and the refused proposal is reported, never clamped into range.
#[test]
fn d055_lighting_outside_the_family_is_refused_and_reported_not_clamped() {
    for g in [0.80, 0.88, 1.12, 1.25] {
        let (v, p, r) = scene(g, 0.0, 0, 0.0, true);
        let (fit, d) = observe(&v, &p, &r);
        assert!(fit.correction.is_none(), "g={g}: {fit:?}");
        assert_eq!(fit.unsupported_reason, "outside_lighting_family");
        assert_eq!(d.failure_reason, "outside_lighting_family");
        assert!(!d.backstop_triggered);
        let refused = fit.refused_proposal.expect("refusal is reported");
        assert_eq!(d.refused_proposal, Some(refused));
        // The reported proposal is the fit itself, not a clamped value.
        assert!((refused.gain[0] - g).abs() <= 0.005, "{refused:?}");
        let state = LightingHold::default().update(fit.correction);
        assert!(state.alarm);
        assert_eq!(state.confidence, 0.0);
    }
    // A black-level shift beyond 8 codes at unit gain is outside too. (On a
    // narrow-span plate the Y model is gain about black, so a pedestal there
    // is read as a gain; this checks the membership test itself.)
    let pedestal = Correction {
        gain: [1.0; 3],
        offset: [12.0, 0.0, 0.0],
    };
    assert_eq!(pedestal.family_reason(), "outside_lighting_family");
    assert_eq!(
        LightingHold::default().update(Some(pedestal)).confidence,
        0.0
    );
    // The hold applies the same membership test to whatever it is given.
    let outside = Correction {
        gain: [1.12; 3],
        offset: [64.0 * -0.12, 512.0 * -0.12, 512.0 * -0.12],
    };
    assert!(outside.check().is_ok());
    assert_eq!(outside.family_reason(), "outside_lighting_family");
    let state = LightingHold::default().update(Some(outside));
    assert!(state.alarm);
    assert_eq!(state.correction, Correction::IDENTITY);
    let split = Correction {
        gain: [1.0, 1.05, 1.0],
        offset: [0.0, -25.6, 0.0],
    };
    assert_eq!(split.family_reason(), "outside_lighting_family");
}

#[test]
fn no_fit_reason_names_the_stop_instead_of_leaving_it_to_inference() {
    // R20 review item 4: a frame with fewer than four sensor patches is
    // reported by name on the fit itself, not inferred from other counters.
    let (mut v, p, r) = scene(1.0, 0.0, 0, 0.0, true);
    let (fit, d) = observe(&v, &p, &r);
    assert!(fit.correction.is_some());
    assert_eq!(fit.no_fit_reason, "");
    v.patch[3 * 64..].fill(0);
    let (fit, d3) = observe(&v, &p, &r);
    assert!(fit.correction.is_none());
    assert_eq!(fit.no_fit_reason, "fewer_than_four_usable_patches");
    assert_eq!(d3.failure_reason, fit.no_fit_reason);
    assert_eq!(
        fit.unsupported_reason, "",
        "not an unsupported-evidence refusal"
    );
    assert_eq!(d.failure_reason, "");
}

#[path = "materiality_tests.rs"]
mod materiality_tests;
