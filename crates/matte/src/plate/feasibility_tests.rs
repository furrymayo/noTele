use super::*;
use crate::plate::DifferenceParams;

fn summary(p: [f64; 3], f: [f64; 3]) -> Summary {
    Summary {
        p,
        f,
        mad: [0.0; 3],
    }
}

#[test]
fn inclusive_boundary_feasibility_is_not_a_point_estimate() {
    let s: Vec<_> = [
        (400.0, 406.0),
        (401.0, 407.0),
        (402.0, 396.0),
        (403.0, 397.0),
    ]
    .into_iter()
    .map(|(p, f)| summary([p, 480.0, 520.0], [f, 480.0, 520.0]))
    .collect();
    assert!(witness(&s, [0, 1, 2, 3]).is_some());
    assert!(matches!(
        competing(&s, &[true; 4], Correction::IDENTITY),
        Decision::Clear
    ));
    let wrong = Correction {
        gain: [1.1, 1.0, 1.0],
        offset: [0.0; 3],
    };
    assert!(matches!(
        competing(&s, &[true; 4], wrong),
        Decision::Conflict(_)
    ));
}

#[test]
fn physical_infeasibility_and_joint_channel_identity_are_respected() {
    let s = vec![summary([400.0, 480.0, 520.0], [400.0, 480.0, 520.0]); 4];
    assert!(witness(&s, [0, 1, 2, 3]).is_some());
    let mut bad = s.clone();
    bad[0].f[0] += 13.0; // shared input level cannot fit both within six codes
    assert!(witness(&bad, [0, 1, 2, 3]).is_none());
    bad = s.clone();
    for v in &mut bad {
        v.f[1] = 1000.0;
    } // gain<=2 plus chroma offset<=24
    assert!(witness(&bad, [0, 1, 2, 3]).is_none());
    // Individually each channel has a clean four-set, but no joint four-set.
    let mut disjoint = Vec::new();
    for i in 0..6 {
        let mut f = [400.0, 480.0, 520.0];
        f[i / 2] += 50.0;
        disjoint.push(summary([400.0, 480.0, 520.0], f));
    }
    let candidate = Correction {
        gain: [1.0; 3],
        offset: [17.0; 3],
    };
    assert!(matches!(
        competing(&disjoint, &[true; 6], candidate),
        Decision::Clear
    ));
}

#[test]
fn a_mixed_initial_inlier_outlier_subset_cannot_be_skipped_and_order_does_not_matter() {
    // Only three observations are violated. They jointly support identity with
    // an inlier, whereas checking rejected-only four-sets would miss it.
    let mut s = vec![summary([400.0, 480.0, 520.0], [400.0, 480.0, 520.0]); 4];
    s[0].p[0] = 0.0;
    s[0].f[0] = 0.0;
    let candidate = Correction {
        gain: [1.1, 1.0, 1.0],
        offset: [0.0; 3],
    };
    for rotation in 0..4 {
        s.rotate_left(rotation);
        assert!(matches!(
            competing(&s, &[true; 4], candidate),
            Decision::Conflict(_)
        ));
    }
}

#[test]
fn bounded_subset_work_exhaustion_refuses_instead_of_certifying() {
    let s = vec![summary([400.0, 480.0, 520.0], [400.0, 480.0, 520.0]); 38];
    assert!(matches!(
        competing(&s, &[true; 38], Correction::IDENTITY),
        Decision::Exhausted
    ));
}

#[test]
fn vertex_range_covers_the_family_extremes_and_conditions_release() {
    // D-055: four patches at Y 400 (budget 6) admit g in about [0.958, 1.042]
    // with |sY| <= 8, so the prediction at Y 940 spans [911.5, 968.5]
    // (64 + 876 (342 - s)/336 + s at s = -8, and the 330 bound at s = +8).
    // D-050's box spanned at least [664, 1486] here.
    let s = vec![summary([400.0, 480.0, 520.0], [400.0, 480.0, 520.0]); 4];
    let gain = joint_gain(&s, [0, 1, 2, 3]).unwrap();
    let points = vertices(&s, [0, 1, 2, 3], 0, gain).unwrap();
    let at = |p: &[f64; 2]| 64.0 + p[0] * (940.0 - 64.0) + p[1];
    let lo = points.iter().map(at).fold(f64::INFINITY, f64::min);
    let hi = points.iter().map(at).fold(f64::NEG_INFINITY, f64::max);
    assert!(lo <= 911.6 && hi >= 968.4, "covers: {lo}..{hi}");
    assert!(lo >= 911.4 && hi <= 968.6, "family-bounded: {lo}..{hi}");
    let params = DifferenceParams {
        d_lo: 64.0,
        d_hi: 128.0,
        w_c: 0.5,
        ..DifferenceParams::default()
    };
    let ranges = [[400.0; 2], [480.0; 2], [520.0; 2]];
    assert_eq!(
        prediction_reason(&s, &[true; 4], Correction::IDENTITY, ranges, &params),
        ""
    );
    let mut wide = ranges;
    wide[0][1] = 940.0;
    // The reported Y spread is the family's extreme at 940 (968.5 - 940).
    let reported = prediction(&s, &[true; 4], Correction::IDENTITY, wide, &params);
    assert_eq!(reported.reason, "");
    assert!(
        (reported.spread[0] - 28.5).abs() < 0.1,
        "{:?}",
        reported.spread
    );
    assert!(reported.distance >= reported.spread[0] && reported.distance <= 64.0);
    // Within d_lo 64 inside the family; the same extrapolation refuses at 16.
    assert_eq!(
        prediction_reason(&s, &[true; 4], Correction::IDENTITY, wide, &params),
        ""
    );
    let strict = DifferenceParams {
        d_lo: 16.0,
        d_hi: 64.0,
        ..params
    };
    assert_eq!(
        prediction_reason(&s, &[true; 4], Correction::IDENTITY, wide, &strict),
        "unbounded_plate_prediction"
    );
    wide[0][1] = f64::NAN;
    assert_eq!(
        prediction_reason(&s, &[true; 4], Correction::IDENTITY, wide, &params),
        "unbounded_plate_prediction"
    );
}
