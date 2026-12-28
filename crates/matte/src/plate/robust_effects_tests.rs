use super::*;

#[test]
fn robust_i_jerseys_plus_separate_reflection_and_contact_shadow() {
    let mut changes = vec![(1.0, 0.0)];
    for gain in [0.92, 0.95, 1.05, 1.08] {
        changes.extend([(gain, -8.0), (gain, 8.0)]);
    }
    for (gain, shift) in changes {
        for jerseys in 1..=6 {
            for fraction in [0.3, 0.5, 0.7, 1.0] {
                let (view, mut pic, raw) = scene(gain, shift, 0, 0.0, false);
                // The jersey count does NOT consume the two separate floor-
                // effect patches: all six jerseys may be fully occupied.
                for row in 0..jerseys {
                    let colour = if row % 2 == 0 {
                        [560, 480, 540]
                    } else {
                        [940, 512, 512]
                    };
                    for x in 0..64 {
                        if (x as f32) < 64.0 * fraction {
                            pic[0][row * 64 + x] = colour[0];
                            if x % 2 == 0 {
                                pic[1][row * 32 + x / 2] = colour[1];
                                pic[2][row * 32 + x / 2] = colour[2];
                            }
                        }
                    }
                }
                for value in &mut pic[0][14 * 64..15 * 64] {
                    *value = value.saturating_add(120).min(1019);
                }
                for value in &mut pic[1][14 * 32..15 * 32] {
                    *value += 20;
                }
                for value in &mut pic[2][14 * 32..15 * 32] {
                    *value -= 15;
                }
                for x in 0..64 {
                    let i = 15 * 64 + x;
                    let d = (x as f32 - 32.0) / 24.0;
                    let factor = 1.0 - 0.35 * (-d * d).exp();
                    pic[0][i] = (64.0 + (f32::from(pic[0][i]) - 64.0) * factor).round() as u16;
                }
                let (fit, detail) = observe(&view, &pic, &raw);
                let correction = fit.correction.unwrap_or_else(|| {
                    panic!(
                        "g={gain} shift={shift} jerseys={jerseys} fraction={fraction}: {}",
                        detail.failure_reason
                    )
                });
                assert!(!detail.backstop_triggered);
                assert!((correction.gain[0] - gain).abs() <= 0.005, "{correction:?}");
                assert!(
                    (correction.offset[0] - 64.0 * (1.0 - gain)).abs() <= 1.0,
                    "{correction:?}"
                );
                // D-055: chroma shares the gain; judge the corrected plate
                // colour (scene chroma truth is plate + shift).
                for (ch, plate, expected) in [(1, 480.0, 480.0 + shift), (2, 520.0, 520.0 - shift)]
                {
                    assert_eq!(correction.gain[ch], correction.gain[0], "{correction:?}");
                    let predicted = correction.gain[ch] * plate + correction.offset[ch];
                    assert!((predicted - expected).abs() <= 1.0, "{correction:?}");
                }
            }
        }
    }
}
