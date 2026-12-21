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
fn per_channel_extremes_at_different_gains_are_not_one_explanation() {
    // R15 review F1. Four identical patches: Y plate 400 read 405, Cb at
    // neutral read 517, Cr at neutral read 512 (budget 6 each). The family
    // admits g in about [0.9732, 1.0565]. Over the plate box Y 400..940,
    // Cb 300..512, Cr 512: Y's worst case (about 41.5 codes at Y 940) needs
    // g at the top of the interval, Cb's (about 16.7 at Cb 300) needs g at
    // the bottom. One explanation has one g: the joint worst case is about
    // 50.4 (top of the interval, Cb 13.0 there), not
    // sqrt(41.5^2 + (2*16.7)^2 + (2*6)^2) = 54.6 from mixing two gains.
    let s = vec![summary([400.0, 512.0, 512.0], [405.0, 517.0, 512.0]); 4];
    let ranges = [[400.0, 940.0], [300.0, 512.0], [512.0, 512.0]];
    let params = DifferenceParams {
        d_lo: 52.5,
        d_hi: 105.0,
        w_c: 2.0,
        ..DifferenceParams::default()
    };
    let p = prediction(&s, &[true; 4], Correction::IDENTITY, ranges, &params);
    assert!(
        (50.3..=50.6).contains(&p.distance),
        "joint distance {} (spread {:?})",
        p.distance,
        p.spread
    );
    assert_eq!(p.reason, "", "one explanation is within d_lo");
    // The per-channel split stays reported, as a diagnostic only: combining
    // it would refuse.
    assert!((p.spread[0] - 41.5).abs() < 0.1, "{:?}", p.spread);
    assert!((p.spread[1] - 16.7).abs() < 0.1, "{:?}", p.spread);
    let mixed =
        (p.spread[0].powi(2) + 4.0 * p.spread[1].powi(2) + 4.0 * p.spread[2].powi(2)).sqrt();
    assert!(mixed > 52.5, "{mixed}");
}

#[test]
fn support_bounds_bracket_the_joint_distance() {
    // Offline diagnostic (R15 review F2 mechanism). With the box's eight
    // corners as the colour support, the exact-joint lower bound is the box
    // distance and the per-channel envelope bound is the mixed one; with one
    // interior colour both are below the box distance.
    let s = vec![summary([400.0, 512.0, 512.0], [405.0, 517.0, 512.0]); 4];
    let ranges = [[400.0, 940.0], [300.0, 512.0], [512.0, 512.0]];
    let params = DifferenceParams {
        d_lo: 52.5,
        d_hi: 105.0,
        w_c: 2.0,
        ..DifferenceParams::default()
    };
    let p = prediction(&s, &[true; 4], Correction::IDENTITY, ranges, &params);
    let corners: Vec<[f64; 3]> = (0..8)
        .map(|k| std::array::from_fn(|ch| ranges[ch][(k >> ch) & 1]))
        .collect();
    let (lower, upper) =
        support_bounds(&s, &[true; 4], Correction::IDENTITY, &corners, 2.0, 8).unwrap();
    assert!(
        (lower - p.distance).abs() < 1e-2,
        "{lower} vs {}",
        p.distance
    );
    let mixed =
        (p.spread[0].powi(2) + 4.0 * p.spread[1].powi(2) + 4.0 * p.spread[2].powi(2)).sqrt();
    assert!(
        upper >= lower && (upper - mixed).abs() < 1e-2,
        "{upper} vs {mixed}"
    );
    let (lower, upper) = support_bounds(
        &s,
        &[true; 4],
        Correction::IDENTITY,
        &[[600.0, 450.0, 512.0]],
        2.0,
        8,
    )
    .unwrap();
    assert!(
        lower <= upper && upper < p.distance,
        "{lower} {upper} {}",
        p.distance
    );
    assert!(support_bounds(&s, &[true; 4], Correction::IDENTITY, &[], 2.0, 8).is_none());
}

/// Deterministic xorshift64*, test-only, so the brute-force cases are fixed.
struct Rng(u64);
impl Rng {
    fn unit(&mut self) -> f64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

#[test]
fn joint_bound_is_never_exceeded_by_brute_force_sampling_and_is_tight() {
    // R15 review F1 (b). Independent of the production envelope and
    // breakpoint code: an in-family explanation is any (g, sY, sCb, sCr) with
    // g in the family range, |s| within the family bound, and every patch of
    // some admitted four-subset within its budget in every channel. Sample a
    // dense g grid, both shift extremes plus interior shifts, and box corners
    // plus interior plate colours; the weighted distance must never exceed
    // the computed bound (soundness), and the densest samples must come within
    // a grid-step allowance of it (no gross over-bounding).
    let mut rng = Rng(0x5eed_2026_1221);
    let mut checked = 0;
    for case in 0..12 {
        let truth_g = rng.range(0.93, 1.07);
        let truth_s = [
            rng.range(-4.0, 4.0),
            rng.range(-12.0, 12.0),
            rng.range(-12.0, 12.0),
        ];
        let mut s = Vec::new();
        for k in 0..6 {
            let p = [
                rng.range(300.0, 760.0),
                rng.range(430.0, 600.0),
                rng.range(430.0, 600.0),
            ];
            let mut f = [0.0; 3];
            let mut mad = [0.0; 3];
            for ch in 0..3 {
                let pivot = FAMILY_PIVOT[ch];
                f[ch] = pivot + truth_g * (p[ch] - pivot) + truth_s[ch] + rng.range(-4.0, 4.0);
                mad[ch] = rng.range(0.0, 2.0);
            }
            if k == 5 && case % 2 == 0 {
                // A coherent occluder: some subsets are infeasible.
                f[0] += rng.range(15.0, 40.0);
            }
            s.push(Summary { p, f, mad });
        }
        let g = rng.range(0.97, 1.03);
        let candidate = Correction {
            gain: [g as f32; 3],
            offset: std::array::from_fn(|ch| {
                (FAMILY_PIVOT[ch] * (1.0 - g) + truth_s[ch] + rng.range(-2.0, 2.0)) as f32
            }),
        };
        let ranges = [
            [rng.range(64.0, 400.0), rng.range(600.0, 940.0)],
            [rng.range(380.0, 500.0), rng.range(520.0, 650.0)],
            [rng.range(380.0, 500.0), rng.range(520.0, 650.0)],
        ];
        let w_c = [0.5_f32, 1.0, 2.0][case % 3];
        let params = DifferenceParams {
            d_lo: 1.0e6,
            d_hi: 2.0e6,
            w_c,
            ..DifferenceParams::default()
        };
        let bound = prediction(&s, &[true; 6], candidate, ranges, &params).distance;
        assert!(bound.is_finite(), "case {case}");
        let w = f64::from(w_c);
        let mut sampled = f64::NEG_INFINITY;
        const STEPS: usize = 4000;
        for subset in [
            [0, 1, 2, 3],
            [0, 1, 2, 4],
            [0, 1, 2, 5],
            [0, 1, 3, 4],
            [0, 1, 3, 5],
            [0, 1, 4, 5],
            [0, 2, 3, 4],
            [0, 2, 3, 5],
            [0, 2, 4, 5],
            [0, 3, 4, 5],
            [1, 2, 3, 4],
            [1, 2, 3, 5],
            [1, 2, 4, 5],
            [1, 3, 4, 5],
            [2, 3, 4, 5],
        ] {
            for step in 0..=STEPS {
                let g =
                    FAMILY_GAIN[0] + (FAMILY_GAIN[1] - FAMILY_GAIN[0]) * step as f64 / STEPS as f64;
                // Exact shift interval per channel at this g (no rounding).
                let mut interval = [[0.0; 2]; 3];
                let mut feasible = true;
                for ch in 0..3 {
                    let (pivot, sigma) = (FAMILY_PIVOT[ch], FAMILY_SHIFT[ch]);
                    let (mut lo, mut hi) = (-sigma, sigma);
                    for i in subset {
                        let budget = 6.0 + 1.4826 * s[i].mad[ch];
                        let fit = s[i].f[ch] - pivot - g * (s[i].p[ch] - pivot);
                        lo = lo.max(fit - budget);
                        hi = hi.min(fit + budget);
                    }
                    feasible &= lo <= hi;
                    interval[ch] = [lo, hi];
                }
                if !feasible {
                    continue;
                }
                checked += 1;
                // Corners (both shift extremes x both plate ends per channel),
                // then a few interior points of the explanation and the box.
                let mut points = Vec::new();
                for corner in 0..64 {
                    points.push(std::array::from_fn::<_, 3, _>(|ch| {
                        let shift = interval[ch][(corner >> (2 * ch)) & 1];
                        let value = ranges[ch][(corner >> (2 * ch + 1)) & 1];
                        (shift, value)
                    }));
                }
                for _ in 0..4 {
                    points.push(std::array::from_fn(|ch| {
                        (
                            rng.range(interval[ch][0], interval[ch][1]),
                            rng.range(ranges[ch][0], ranges[ch][1]),
                        )
                    }));
                }
                for point in points {
                    let mut sum = 0.0;
                    for ch in 0..3 {
                        let (shift, value) = point[ch];
                        let pivot = FAMILY_PIVOT[ch];
                        let other = pivot + g * (value - pivot) + shift;
                        let proposed =
                            f64::from(candidate.gain[ch]) * value + f64::from(candidate.offset[ch]);
                        let weight = if ch == 0 { 1.0 } else { w };
                        sum += (weight * (other - proposed)).powi(2);
                    }
                    let distance = sum.sqrt();
                    assert!(
                        distance <= bound,
                        "case {case}: sampled {distance} > bound {bound} at g {g}"
                    );
                    sampled = sampled.max(distance);
                }
            }
        }
        // Grid step 5e-5 in g; the distance moves under 4096 * 3 codes per
        // unit gain with w_c <= 2, so at most about 0.6 codes between samples.
        eprintln!("brute-force case {case}: bound {bound:.4} sampled {sampled:.4}");
        assert!(
            sampled >= bound - 0.7,
            "case {case}: bound {bound} not approached (sampled {sampled})"
        );
    }
    assert!(checked > 10_000, "too few feasible samples: {checked}");
}

#[test]
fn vertex_range_covers_the_family_extremes_and_conditions_release() {
    // D-055: four patches at Y 400 (budget 6) admit g in about [0.958, 1.042]
    // with |sY| <= 8, so the prediction at Y 940 spans [911.5, 968.5]
    // (64 + 876 (342 - s)/336 + s at s = -8, and the 330 bound at s = +8).
    // D-050's box spanned at least [664, 1486] here.
    let s = vec![summary([400.0, 480.0, 520.0], [400.0, 480.0, 520.0]); 4];
    let gain = joint_gain(&s, [0, 1, 2, 3]).unwrap();
    // Every in-family explanation's Y prediction at 940: each candidate gain
    // with both ends of its shift interval (the extremes of a linear
    // function over the explanation set).
    let at: Vec<f64> = candidate_gains(&s, [0, 1, 2, 3], gain)
        .into_iter()
        .flat_map(|g| {
            shift_interval(&s, [0, 1, 2, 3], 0, g).map(|shift| 64.0 + g * (940.0 - 64.0) + shift)
        })
        .collect();
    let lo = at.iter().copied().fold(f64::INFINITY, f64::min);
    let hi = at.iter().copied().fold(f64::NEG_INFINITY, f64::max);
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

#[test]
fn r16_support_bound_is_sound_over_every_actual_colour_and_tight() {
    // R16 decision 1. The decision evaluates the plate's colour hull
    // vertices (snapped to 1/16 code, each widened by the support margin).
    // Soundness against every actual (unsnapped) plate colour, two ways:
    // (a) the same explanation enumeration over all colours, with no hull and
    //     no margin, never exceeds it, and comes within a few hundredths;
    // (b) an independent brute force (dense g grid, its own shift intervals,
    //     shift extremes, every colour) never exceeds it either.
    use crate::plate::{PlateSupport, SUPPORT_MARGIN_CODES};
    let mut rng = Rng(0x5eed_2026_1221_0171);
    const SUBSETS: [[usize; 4]; 15] = [
        [0, 1, 2, 3],
        [0, 1, 2, 4],
        [0, 1, 2, 5],
        [0, 1, 3, 4],
        [0, 1, 3, 5],
        [0, 1, 4, 5],
        [0, 2, 3, 4],
        [0, 2, 3, 5],
        [0, 2, 4, 5],
        [0, 3, 4, 5],
        [1, 2, 3, 4],
        [1, 2, 3, 5],
        [1, 2, 4, 5],
        [1, 3, 4, 5],
        [2, 3, 4, 5],
    ];
    for case in 0..10 {
        let truth_g = rng.range(0.93, 1.07);
        let truth_s = [
            rng.range(-4.0, 4.0),
            rng.range(-12.0, 12.0),
            rng.range(-12.0, 12.0),
        ];
        let mut s = Vec::new();
        for k in 0..6 {
            let p = [
                rng.range(380.0, 520.0),
                rng.range(460.0, 520.0),
                rng.range(500.0, 560.0),
            ];
            let mut f = [0.0; 3];
            let mut mad = [0.0; 3];
            for ch in 0..3 {
                let pivot = FAMILY_PIVOT[ch];
                f[ch] = pivot + truth_g * (p[ch] - pivot) + truth_s[ch] + rng.range(-4.0, 4.0);
                mad[ch] = rng.range(0.0, 2.0);
            }
            if k == 5 && case % 2 == 0 {
                f[0] += rng.range(15.0, 40.0);
            }
            s.push(Summary { p, f, mad });
        }
        let g = rng.range(0.97, 1.03);
        let candidate = Correction {
            gain: [g as f32; 3],
            offset: std::array::from_fn(|ch| {
                (FAMILY_PIVOT[ch] * (1.0 - g) + truth_s[ch] + rng.range(-2.0, 2.0)) as f32
            }),
        };
        // A wood ramp with noise plus two paint groups (unsnapped f32).
        let colours: Vec<[f32; 3]> = (0..300)
            .map(|k| {
                let t = rng.unit();
                match k % 5 {
                    0 => [
                        rng.range(880.0, 940.0) as f32,
                        rng.range(505.0, 519.0) as f32,
                        rng.range(505.0, 519.0) as f32,
                    ],
                    1 => [
                        rng.range(150.0, 220.0) as f32,
                        rng.range(600.0, 660.0) as f32,
                        rng.range(380.0, 420.0) as f32,
                    ],
                    _ => [
                        (380.0 + 160.0 * t + rng.range(-3.0, 3.0)) as f32,
                        (470.0 - 20.0 * t + rng.range(-2.0, 2.0)) as f32,
                        (520.0 + 25.0 * t + rng.range(-2.0, 2.0)) as f32,
                    ],
                }
            })
            .collect();
        let support = PlateSupport::from_colours(colours.iter().copied()).unwrap();
        let all: Vec<[f64; 3]> = colours.iter().map(|c| c.map(f64::from)).collect();
        let w_c = [0.5_f32, 1.0, 2.0][case % 3];
        let params = DifferenceParams {
            d_lo: 1.0e6,
            d_hi: 2.0e6,
            w_c,
            ..DifferenceParams::default()
        };
        let bound = prediction_over(
            &s,
            &[true; 6],
            candidate,
            support.vertices(),
            SUPPORT_MARGIN_CODES,
            &params,
        )
        .distance;
        let every = prediction_over(&s, &[true; 6], candidate, &all, 0.0, &params).distance;
        assert!(bound.is_finite() && every.is_finite(), "case {case}");
        assert!(
            every <= bound,
            "case {case}: every colour {every} > hull {bound}"
        );
        assert!(bound - every < 0.05, "case {case}: hull {bound} vs {every}");
        let w = f64::from(w_c);
        let mut sampled = f64::NEG_INFINITY;
        const STEPS: usize = 400;
        for subset in SUBSETS {
            for step in 0..=STEPS {
                let g =
                    FAMILY_GAIN[0] + (FAMILY_GAIN[1] - FAMILY_GAIN[0]) * step as f64 / STEPS as f64;
                let mut interval = [[0.0; 2]; 3];
                let mut feasible = true;
                for ch in 0..3 {
                    let (pivot, sigma) = (FAMILY_PIVOT[ch], FAMILY_SHIFT[ch]);
                    let (mut lo, mut hi) = (-sigma, sigma);
                    for i in subset {
                        let budget = 6.0 + 1.4826 * s[i].mad[ch];
                        let fit = s[i].f[ch] - pivot - g * (s[i].p[ch] - pivot);
                        lo = lo.max(fit - budget);
                        hi = hi.min(fit + budget);
                    }
                    feasible &= lo <= hi;
                    interval[ch] = [lo, hi];
                }
                if !feasible {
                    continue;
                }
                for colour in &all {
                    for corner in 0..8 {
                        let mut sum = 0.0;
                        for ch in 0..3 {
                            let pivot = FAMILY_PIVOT[ch];
                            let shift = interval[ch][(corner >> ch) & 1];
                            let other = pivot + g * (colour[ch] - pivot) + shift;
                            let proposed = f64::from(candidate.gain[ch]) * colour[ch]
                                + f64::from(candidate.offset[ch]);
                            let weight = if ch == 0 { 1.0 } else { w };
                            sum += (weight * (other - proposed)).powi(2);
                        }
                        let distance = sum.sqrt();
                        assert!(
                            distance <= bound,
                            "case {case}: sampled {distance} > bound {bound} at g {g}"
                        );
                        sampled = sampled.max(distance);
                    }
                }
            }
        }
        eprintln!(
            "support case {case}: {} colours -> {} vertices; hull {bound:.4} every {every:.4} sampled {sampled:.4}",
            colours.len(),
            support.vertices().len()
        );
        // Grid step 5e-4 in g; at plate values below about 1000 codes the
        // distance moves well under 3 codes between samples.
        assert!(sampled >= bound - 3.0, "case {case}: {sampled} vs {bound}");
    }
}
