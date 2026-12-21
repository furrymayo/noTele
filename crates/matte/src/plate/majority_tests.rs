//! Requested qualified contract; the four-clean boundary regression below
//! remains failing as an open finding, not an established universal guarantee.
//! with at least MIN_PATCHES (4) unoccluded sensor patches, every frame either
//! holds (`ambiguous_majority` / no fit → hold path) or applies a correction
//! whose residual on every unoccluded patch is within that frame's consensus
//! residual budget per channel (6 codes + 1.4826·MAD(F−P)). A coherent occluder
//! group can therefore bias an applied correction by at most the residual budget
//! at the sensor-patch levels; it can never produce a correction outside it.
//! With 3 or fewer clean patches a coherent lighting-like group (chroma within
//! 24 codes) can be accepted: known limit, pinned by test 4. Availability cost:
//! a genuine lighting change with ≥ 4 patches under one identical colour holds
//! instead of tracking (NFHS4302 shows it: 2 ambiguous frames).
use super::*;

fn cover(pic: &mut [Vec<u16>; 3], count: usize, colour: [u16; 3]) {
    pic[0][..count * 64].fill(colour[0]);
    pic[1][..count * 32].fill(colour[1]);
    pic[2][..count * 32].fill(colour[2]);
}
fn identity_or_hold(c: Correction) -> bool {
    c.gain.iter().all(|g| (*g - 1.0).abs() <= 0.01) && c.offset.iter().all(|o| o.abs() <= 2.0)
}
#[test]
fn e0_coherent_majority_never_applies_a_wrong_identity_correction() {
    let mut failures = Vec::new();
    for count in [9, 10] {
        for colour in [[560, 480, 540], [940, 512, 512]] {
            let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
            cover(&mut pic, count, colour);
            let (fit, detail) = observe(&view, &pic, &raw);
            let applied = LightingHold::default().update(fit.correction);
            let safe = identity_or_hold(applied.correction);
            println!(
                "E0 majority={count} colour={colour:?} candidate={:?} reason={} applied={applied:?} safe={safe}",
                fit.correction, detail.failure_reason
            );
            if !safe {
                failures.push((count, colour));
            }
        }
    }
    assert!(
        failures.is_empty(),
        "confident wrong corrections: {failures:?}"
    );
}
#[test]
fn e0_chroma_plausibility_is_unsupported_not_a_backstop() {
    let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    pic[1].fill(505);
    let (fit, detail) = observe(&view, &pic, &raw);
    assert!(fit.correction.is_none());
    assert_eq!(detail.failure_reason, "implausible_chroma");
    assert!(!detail.backstop_triggered);
}
#[test]
fn e0_lighting_like_tan_majority_also_requires_identity_or_hold() {
    // D-055: the lookalike mimics an in-family step, so the family itself
    // cannot reject it; only the guard can.
    let (cv, cp, cr) = scene(1.08, 8.0, 0, 0.0, true);
    let clean = LightingHold::default().update(observe(&cv, &cp, &cr).0.correction);
    assert!((clean.correction.gain[0] - 1.08).abs() <= 0.005);
    for count in [9, 10] {
        let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
        cover(&mut pic, count, [427, 488, 512]);
        let (fit, d) = observe(&view, &pic, &raw);
        let applied = LightingHold::default().update(fit.correction);
        println!(
            "E0 close tan {count}: {applied:?} reason={}",
            d.failure_reason
        );
        assert!(identity_or_hold(applied.correction));
    }
}
#[test]
fn e0_sustained_original_tan_majority_cannot_become_a_supported_light_step() {
    let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 9, [560, 480, 540]);
    let mut hold = LightingHold::default();
    for n in 1..=40 {
        let (fit, _) = observe(&view, &pic, &raw);
        let state = hold.update(fit.correction);
        assert!(identity_or_hold(state.correction), "frame{n}: {state:?}");
        if n > HOLD_FRAMES {
            assert!(state.alarm);
        }
    }
}
#[test]
fn e0_genuine_in_family_steps_with_at_most_three_independent_occluders_track_immediately() {
    // D-055: 1.25/0.80 steps are outside the family and are refused (see
    // e0_out_of_family_steps_refuse_with_the_reason_reported).
    for gain in [1.08, 0.92] {
        for count in 0..=3 {
            let (view, mut pic, raw) = scene(gain, 8.0, 0, 0.0, true);
            for (row, colour) in [[560, 480, 540], [940, 512, 512], [180, 600, 632]]
                .into_iter()
                .take(count)
                .enumerate()
            {
                pic[0][row * 64..(row + 1) * 64].fill(colour[0]);
                pic[1][row * 32..(row + 1) * 32].fill(colour[1]);
                pic[2][row * 32..(row + 1) * 32].fill(colour[2]);
            }
            let (fit, d) = observe(&view, &pic, &raw);
            let s = LightingHold::default().update(fit.correction);
            assert!(fit.correction.is_some(), "{}", d.failure_reason);
            assert_eq!(s.held_frames, 0, "g={gain} bad={count} {s:?}");
            assert!(!s.alarm);
            assert!((s.correction.gain[0] - gain).abs() <= 0.005);
            for (ch, plate, expected) in [(1, 480.0, 488.0), (2, 520.0, 512.0)] {
                let predicted = s.correction.gain[ch] * plate + s.correction.offset[ch];
                assert!((predicted - expected).abs() <= 1.0, "{s:?}");
            }
        }
    }
}
#[test]
fn e0_out_of_family_steps_refuse_with_the_reason_reported() {
    for gain in [1.25, 0.80] {
        for count in 0..=3 {
            let (view, mut pic, raw) = scene(gain, 8.0, 0, 0.0, true);
            for (row, colour) in [[560, 480, 540], [940, 512, 512], [180, 600, 632]]
                .into_iter()
                .take(count)
                .enumerate()
            {
                pic[0][row * 64..(row + 1) * 64].fill(colour[0]);
                pic[1][row * 32..(row + 1) * 32].fill(colour[1]);
                pic[2][row * 32..(row + 1) * 32].fill(colour[2]);
            }
            let (fit, d) = observe(&view, &pic, &raw);
            assert!(fit.correction.is_none(), "g={gain} bad={count}");
            assert_eq!(d.failure_reason, "outside_lighting_family");
            let refused = fit.refused_proposal.unwrap();
            assert!((refused.gain[0] - gain).abs() <= 0.005, "{refused:?}");
            let s = LightingHold::default().update(fit.correction);
            assert!(s.alarm);
        }
    }
}
#[test]
fn e0_three_identical_occluders_track_but_four_are_ambiguous() {
    // D-055: dissent counts only when the dissenters have an in-family
    // explanation. Four tan jerseys (Y 560 over plate 400 = gain 1.48) are
    // not a lighting state any more, so they are outliers and the step
    // tracks; four patches showing the unchanged plate colour (identity) are
    // a genuine in-family alternative and stay ambiguous.
    for count in [3, 4] {
        let (view, mut pic, raw) = scene(1.08, 8.0, 0, 0.0, true);
        cover(&mut pic, count, [560, 480, 540]);
        let c = observe(&view, &pic, &raw).0.correction.unwrap();
        assert!((c.gain[0] - 1.08).abs() <= 0.005, "tan count={count} {c:?}");
    }
    for count in [3, 4] {
        let (view, mut pic, raw) = scene(1.08, 8.0, 0, 0.0, true);
        cover(&mut pic, count, [400, 480, 520]);
        let (fit, d) = observe(&view, &pic, &raw);
        if count == 3 {
            let c = fit.correction.unwrap();
            assert!((c.gain[0] - 1.08).abs() <= 0.005);
            for (ch, plate, expected) in [(1, 480.0, 488.0), (2, 520.0, 512.0)] {
                assert!(
                    (c.gain[ch] * plate + c.offset[ch] - expected).abs() <= 1.0,
                    "{c:?}"
                );
            }
        } else {
            assert!(fit.correction.is_none());
            assert_eq!(d.failure_reason, "ambiguous_majority");
            assert!(!d.backstop_triggered);
        }
    }
}
/// D-050 known limit: three clean patches cannot establish coherent dissent;
/// a lighting-like coherent majority with plausible chroma may be accepted.
#[test]
fn e0_thirteen_lighting_like_patches_pin_the_three_clean_patch_limit() {
    // D-055: the lookalike is an in-family step (g 1.08); an out-of-family
    // one would now be refused by the family check, hiding the limit.
    let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 13, [427, 488, 512]);
    let (fit, d) = observe(&view, &pic, &raw);
    let s = LightingHold::default().update(fit.correction);
    assert!(fit.correction.is_some(), "{}", d.failure_reason);
    assert_eq!(s.held_frames, 0);
    assert!(!s.alarm);
    assert_eq!(s.correction.family_reason(), "");
    assert!(!identity_or_hold(s.correction));
    println!("E0 KNOWN LIMIT {s:?}");
}

/// D-050 qualified bound also covers four clean patches at the noise budget.
/// Identity is a feasible correction for all four; the alternative solver's
/// point estimate must not hide their support and admit a wrong majority fit.
#[test]
fn e0_four_clean_budget_boundary_patches_must_hold_or_stay_bounded() {
    let (mut view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 12, [434, 488, 512]);
    for (index, (plate_y, noise)) in [(400_i32, 6), (401, 6), (402, -6), (403, -6)]
        .into_iter()
        .enumerate()
    {
        let row = 12 + index;
        view.y[row * 64..(row + 1) * 64].fill(plate_y as f32);
        pic[0][row * 64..(row + 1) * 64].fill((plate_y + noise) as u16);
        pic[1][row * 32..(row + 1) * 32].fill(480);
        pic[2][row * 32..(row + 1) * 32].fill(520);
    }
    let (fit, detail) = observe(&view, &pic, &raw);
    let state = LightingHold::default().update(fit.correction);
    println!(
        "E0 FOUR CLEAN BOUNDARY candidate={:?} alternative={:?} alternative_inliers={} rejected={} budget={:?} reason={} state={state:?}",
        fit.correction,
        detail.alternative,
        detail.alternative_inliers,
        detail.consensus_rejected,
        detail.residual_budget_codes,
        detail.failure_reason
    );
    for patch in &detail.patches[12..16] {
        for ch in 0..3 {
            assert!(
                (patch.plate_median[ch] - patch.frame_median[ch]).abs()
                    <= patch.consensus_budget_codes[ch],
                "identity must support all four clean patches"
            );
        }
    }
    if let Some(correction) = fit.correction {
        for patch in &detail.patches[12..16] {
            for ch in 0..3 {
                let residual = (f64::from(correction.gain[ch]) * patch.plate_median[ch]
                    + f64::from(correction.offset[ch])
                    - patch.frame_median[ch])
                    .abs();
                assert!(
                    residual <= detail.residual_budget_codes[ch],
                    "clean patch {} channel {ch}: applied residual {residual} exceeds frame budget {}",
                    patch.patch,
                    detail.residual_budget_codes[ch]
                );
            }
        }
    } else {
        assert_eq!(state.held_frames, 1);
    }
}

/// Reset contract: two physical explanations require an immediate alarm, not
/// thirty frames of silently treating the stored identity as verified.
#[test]
fn e0_two_feasible_explanations_alarm_on_the_first_frame() {
    let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 8, [434, 488, 512]);
    let (fit, detail) = observe(&view, &pic, &raw);
    // Both groups really support a different physical correction. This checks
    // the fixture itself rather than assuming a jersey colour proves it.
    let alternatives = [
        Correction {
            gain: [370.0 / 336.0, 1.0, 1.0],
            offset: [64.0 * (1.0 - 370.0 / 336.0), 8.0, -8.0],
        },
        Correction::IDENTITY,
    ];
    for (group, correction) in alternatives.iter().enumerate() {
        assert!(correction.check().is_ok());
        for patch in &detail.patches[group * 8..(group + 1) * 8] {
            for ch in 0..3 {
                let residual = (f64::from(correction.gain[ch]) * patch.plate_median[ch]
                    + f64::from(correction.offset[ch])
                    - patch.frame_median[ch])
                    .abs();
                assert!(residual <= patch.consensus_budget_codes[ch]);
            }
        }
    }
    assert!(
        fit.correction.is_none(),
        "competing feasible explanations: {fit:?}"
    );
    let state = LightingHold::default().update(fit.correction);
    assert_eq!(state.held_frames, 1);
    assert!(
        state.alarm,
        "ambiguity must alarm on its first frame: {state:?}"
    );
}

/// D-050 qualified bound: inlier-only coherent shifts are bounded, not identity.
#[test]
fn e0_coherent_shift_inside_consensus_budget_is_not_a_clean_patch_limit() {
    for count in [9, 10, 12] {
        let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
        cover(&mut pic, count, [405, 485, 515]);
        assert!(16 - count >= MIN_PATCHES);
        let (fit, d) = observe(&view, &pic, &raw);
        let s = LightingHold::default().update(fit.correction);
        println!(
            "E0 WITHIN BUDGET covered={count} clean={} used={} rejected={} alternative_inliers={} reason={} candidate={:?} applied={s:?}",
            16 - count,
            fit.patches_used,
            d.consensus_rejected,
            d.alternative_inliers,
            d.failure_reason,
            fit.correction
        );
        let c = fit.correction.unwrap();
        assert_eq!(s.held_frames, 0);
        for patch in &d.patches[count..16] {
            for ch in 0..3 {
                let budget = d.rejection_limit_codes.unwrap() + 1.4826 * patch.difference_mad[ch];
                let residual = (f64::from(c.gain[ch]) * patch.plate_median[ch]
                    + f64::from(c.offset[ch])
                    - patch.frame_median[ch])
                    .abs();
                assert!(
                    residual <= budget,
                    "clean patch {} channel{ch}: residual={residual}, budget={budget}",
                    patch.patch
                );
            }
        }
    }
    let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 12, [420, 500, 500]);
    let (fit, d) = observe(&view, &pic, &raw);
    assert!(fit.correction.is_none());
    assert_eq!(d.failure_reason, "ambiguous_majority");
}

/// D-055 (e) twin of the unchanged four-clean boundary regression above: the
/// coherent twelve-patch group now mimics an IN-family step (g 1.08), so the
/// family check cannot be what rejects it. Same assertion: hold, or every
/// clean patch within the frame budget.
#[test]
fn d055_four_clean_budget_boundary_with_an_in_family_lookalike_holds_or_stays_bounded() {
    let (mut view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 12, [427, 488, 512]);
    for (index, (plate_y, noise)) in [(400_i32, 6), (401, 6), (402, -6), (403, -6)]
        .into_iter()
        .enumerate()
    {
        let row = 12 + index;
        view.y[row * 64..(row + 1) * 64].fill(plate_y as f32);
        pic[0][row * 64..(row + 1) * 64].fill((plate_y + noise) as u16);
        pic[1][row * 32..(row + 1) * 32].fill(480);
        pic[2][row * 32..(row + 1) * 32].fill(520);
    }
    let (fit, detail) = observe(&view, &pic, &raw);
    let state = LightingHold::default().update(fit.correction);
    println!(
        "D-055 FOUR CLEAN IN-FAMILY candidate={:?} reason={} state={state:?}",
        fit.correction, detail.failure_reason
    );
    if let Some(correction) = fit.correction {
        assert_eq!(correction.family_reason(), "");
        for patch in &detail.patches[12..16] {
            for ch in 0..3 {
                let residual = (f64::from(correction.gain[ch]) * patch.plate_median[ch]
                    + f64::from(correction.offset[ch])
                    - patch.frame_median[ch])
                    .abs();
                assert!(residual <= detail.residual_budget_codes[ch]);
            }
        }
    } else {
        assert_eq!(state.held_frames, 1);
        assert!(state.alarm);
    }
}

/// D-055 (e) twin of the dual-explanation test: both explanations are family
/// members, so ambiguity survives the family and must still alarm at once.
#[test]
fn d055_two_in_family_explanations_alarm_on_the_first_frame() {
    let (view, mut pic, raw) = scene(1.0, 0.0, 0, 0.0, true);
    cover(&mut pic, 8, [427, 488, 512]);
    let (fit, detail) = observe(&view, &pic, &raw);
    let g = 363.0 / 336.0;
    let alternatives = [
        Correction {
            gain: [g; 3],
            offset: [
                64.0 * (1.0 - g),
                512.0 * (1.0 - g) + (-24.0 + 32.0 * g),
                512.0 * (1.0 - g) - 8.0 * g,
            ],
        },
        Correction::IDENTITY,
    ];
    for (group, correction) in alternatives.iter().enumerate() {
        assert_eq!(correction.family_reason(), "", "{correction:?}");
        for patch in &detail.patches[group * 8..(group + 1) * 8] {
            for ch in 0..3 {
                let residual = (f64::from(correction.gain[ch]) * patch.plate_median[ch]
                    + f64::from(correction.offset[ch])
                    - patch.frame_median[ch])
                    .abs();
                assert!(
                    residual <= patch.consensus_budget_codes[ch],
                    "{group} {ch} {residual}"
                );
            }
        }
    }
    assert!(
        fit.correction.is_none(),
        "competing in-family explanations: {fit:?}"
    );
    assert_ne!(detail.failure_reason, "outside_lighting_family");
    let state = LightingHold::default().update(fit.correction);
    assert_eq!(state.held_frames, 1);
    assert!(state.alarm);
}
