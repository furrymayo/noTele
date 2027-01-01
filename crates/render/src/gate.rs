//! The fixed-pose rendering gate (SPEC §7.6, §8.4; card M3-07): the one
//! place a locked camera's graphic gets its gain.
//!
//! Each frame it measures the stillness of the floor against the
//! calibration's reference crops and scores the verifier along every
//! verifiable line of the calibrated pose, feeds both with the graphic's
//! fixed-pose `e95_m` into the SPEC §8.4 state machine, and returns the
//! state machine's alpha. The draw pass's [`crate::DrawItem::gain`] for the
//! graphic is [`item_gain`] of that alpha and the operator's fade, never a
//! caller-chosen number.
//!
//! The matte is an input: whatever keyer is live (the M2-04 colour keyer
//! today, the M2-15 hardwood keyer when it lands) supplies the 16-bit key
//! as a [`MatteView`]; the gate only asks which pixels are paintable.

use notele_core::gate::{
    Gate, GateInput, GateOutput, GateThresholds, GraphicConfidence, StillnessReading,
};
use notele_core::time::FrameId;
use notele_core::tracking::PoseSource;

use crate::stillness::{MatteView, StillnessCheck};
use crate::verifier::{MIN_VALID_SAMPLES, SampleTriple, VerifierScore, verify_groups};

/// One frame as the gate sees it.
#[derive(Clone, Copy, Debug)]
pub struct GateFrame<'a> {
    pub frame: FrameId,
    /// 10-bit luma, row-major.
    pub luma: &'a [u16],
    pub width: u32,
    pub height: u32,
    pub matte: MatteView<'a>,
    pub emergency: bool,
    pub input_lost: bool,
}

/// What one step measured and decided.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateStep {
    pub output: GateOutput,
    pub stillness: StillnessReading,
    pub verifier: VerifierScore,
    pub e95_m: f64,
    /// The confidence the gate was fed (reported to control, SPEC §13.3).
    pub confidence: GraphicConfidence,
}

/// One frame's readings for the fixed-pose gate (see
/// [`FixedGraphicGate::measure`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FrameMeasure {
    pub stillness: StillnessReading,
    pub verifier: VerifierScore,
}

/// The gate of one graphic on one fixed pose.
#[derive(Clone, Debug)]
pub struct FixedGraphicGate {
    check: StillnessCheck,
    groups: Vec<(String, Vec<SampleTriple>)>,
    contrast_codes: f64,
    min_valid: u32,
    e95_m: f64,
    revision: u64,
    gate: Gate,
}

impl FixedGraphicGate {
    /// `groups`: the verifier positions of the calibrated pose per marking
    /// (every verifiable line in view, `verifier::calibration_verifiable`); `e95_m`: the
    /// graphic's fixed-pose value (`notele_core::gate::fixed::graphic_e95_m`,
    /// infinite outside the evidenced region); `revision`: the calibration
    /// it all came from.
    pub fn new(
        thresholds: GateThresholds,
        check: StillnessCheck,
        groups: Vec<(String, Vec<SampleTriple>)>,
        contrast_codes: f64,
        e95_m: f64,
        revision: u64,
    ) -> FixedGraphicGate {
        FixedGraphicGate {
            check,
            groups,
            contrast_codes,
            min_valid: MIN_VALID_SAMPLES,
            e95_m,
            revision,
            gate: Gate::new(thresholds),
        }
    }

    pub fn step(&mut self, f: &GateFrame<'_>) -> GateStep {
        let m = self.measure(f);
        self.step_measured(f, m)
    }

    /// The frame-level readings of [`FixedGraphicGate::step`]: stillness
    /// and verifier depend only on the frame and the pose, not on the
    /// graphic, so a render with several graphics on one pose measures once
    /// per frame and steps every graphic's gate with the same readings.
    pub fn measure(&self, f: &GateFrame<'_>) -> FrameMeasure {
        FrameMeasure {
            stillness: self.check.measure(f.luma, f.width, f.height, &f.matte),
            verifier: verify_groups(
                &self.groups,
                f.luma,
                f.width,
                f.height,
                &f.matte,
                self.contrast_codes,
            ),
        }
    }

    /// Whether `other` measures exactly as this gate does (same stillness
    /// crops, verifier samples and contrast), so its [`FrameMeasure`] may
    /// step this gate.
    pub fn measures_like(&self, other: &FixedGraphicGate) -> bool {
        self.check == other.check
            && self.groups == other.groups
            && self.contrast_codes == other.contrast_codes
            && self.min_valid == other.min_valid
    }

    /// [`FixedGraphicGate::step`] with readings from [`FixedGraphicGate::measure`]
    /// of this frame (of this gate or one that [`measures_like`] it).
    ///
    /// [`measures_like`]: FixedGraphicGate::measures_like
    pub fn step_measured(&mut self, f: &GateFrame<'_>, m: FrameMeasure) -> GateStep {
        let FrameMeasure {
            stillness,
            verifier,
        } = m;
        let confidence = GraphicConfidence {
            frame: f.frame,
            e95_m: self.e95_m,
            identity_p: 1.0,
            verifier: verifier.fixed_score(self.min_valid),
        };
        let input = GateInput {
            emergency: f.emergency,
            input_lost: f.input_lost,
            source: Some(PoseSource::Fixed {
                calibration_revision: self.revision,
            }),
            confidence,
            identity_epoch: self.revision,
            stillness: Some(stillness),
            not_registered: None,
        };
        GateStep {
            output: self.gate.step(&input),
            stillness,
            verifier,
            e95_m: self.e95_m,
            confidence,
        }
    }
}

/// The draw pass's gain for a graphic: the gate's alpha times the
/// operator's take/out fade (SPEC §8.4: the gate multiplies into it), in
/// `0..=1`; anything not finite is 0.
pub fn item_gain(gate: &GateOutput, operator_fade: f64) -> f32 {
    let g = gate.alpha * operator_fade;
    if g.is_finite() {
        g.clamp(0.0, 1.0) as f32
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stillness::choose_patches;
    use notele_core::conformance::SplitMix64;
    use notele_core::gate::{CutReason, GateDecision, GateState, STILL_LOW_PATCH_FRAMES};

    const W: u32 = 192;
    const H: u32 = 128;

    /// Textured "floor" with a vertical 4 px painted line at x 94..98 and a
    /// horizontal one at y 60..64 (the verifier needs lines across both
    /// image directions, D-054).
    fn picture(shift: f64) -> Vec<u16> {
        let mut rng = SplitMix64::new(9);
        let raw: Vec<f64> = (0..(W + 40) * H).map(|_| rng.range(300.0, 700.0)).collect();
        let base = |x: f64, y: u32| -> f64 {
            let xi = (x.floor() as i64).clamp(0, i64::from(W) + 38) as usize;
            let a = x - x.floor();
            let row = y as usize * (W + 40) as usize;
            let s = |i: usize| (raw[row + i] + raw[row + i + 1]) * 0.5;
            (1.0 - a) * s(xi) + a * s(xi + 1)
        };
        (0..H)
            .flat_map(|y| {
                (0..W).map(move |x| {
                    let u = f64::from(x) + 20.0 - shift;
                    let line = (114.0..118.0).contains(&u) || (60..64).contains(&y);
                    if line { 950 } else { base(u, y).round() as u16 }
                })
            })
            .collect()
    }

    fn samples() -> Vec<(String, Vec<SampleTriple>)> {
        let across: Vec<SampleTriple> = (0..56)
            .map(|i| f64::from(i) * 3.0 + 4.5)
            .filter(|u| !(80.0..112.0).contains(u))
            .map(|u| ((u, 62.0), (u, 58.0), (u, 66.0)))
            .collect();
        vec![
            ("line".to_owned(), samples_flat()),
            ("across".to_owned(), across),
        ]
    }

    fn samples_flat() -> Vec<SampleTriple> {
        (0..34)
            .map(|i| {
                let v = 4.5 + 3.0 * f64::from(i);
                let v = if v > 52.0 { v + 20.0 } else { v };
                ((96.0, v), (92.0, v), (100.0, v))
            })
            .collect()
    }

    fn gate(e95_m: f64) -> FixedGraphicGate {
        let p = picture(0.0);
        let check = StillnessCheck::new(choose_patches(
            &p,
            W,
            H,
            &|u, v| !(86.0..106.0).contains(&u) && !(52.0..72.0).contains(&v),
            64,
            16,
        ));
        FixedGraphicGate::new(
            GateThresholds::for_limit(0.0762),
            check,
            samples(),
            20.0,
            e95_m,
            5,
        )
    }

    fn frame<'a>(luma: &'a [u16], matte: &'a [u16], n: u64) -> GateFrame<'a> {
        GateFrame {
            frame: FrameId(n),
            luma,
            width: W,
            height: H,
            matte: MatteView {
                data: matte,
                width: W,
                height: H,
            },
            emergency: false,
            input_lost: false,
        }
    }

    #[test]
    fn measuring_once_and_stepping_matches_step_frame_for_frame() {
        // Two graphics on one pose: one measured per frame, the other
        // stepped with those readings, against independent full steps.
        let (mut a, mut b) = (gate(0.005), gate(0.005));
        let (mut c, mut d) = (gate(0.02), gate(0.02));
        assert!(a.measures_like(&c));
        let still = picture(0.0);
        let bumped = picture(3.0);
        let clear = vec![65535; (W * H) as usize];
        for n in 0..60u64 {
            let p = if n == 45 { &bumped } else { &still };
            let f = frame(p, &clear, n);
            let m = a.measure(&f);
            assert_eq!(a.step_measured(&f, m), b.step(&f), "frame {n}");
            assert_eq!(c.step_measured(&f, m), d.step(&f), "frame {n}");
        }
        // Different crops never measure alike.
        let other = FixedGraphicGate::new(
            GateThresholds::for_limit(0.0762),
            StillnessCheck::new(Vec::new()),
            samples(),
            20.0,
            0.005,
            5,
        );
        assert!(!a.measures_like(&other));
    }

    #[test]
    fn a_still_verified_view_comes_on_and_a_bump_cuts_it() {
        let mut g = gate(0.005);
        let still = picture(0.0);
        let clear = vec![65535; (W * H) as usize];
        let mut on = None;
        for n in 0..40 {
            let s = g.step(&frame(&still, &clear, n));
            assert_eq!(s.verifier.hits, s.verifier.valid);
            assert!(s.verifier.valid >= 70, "{}", s.verifier.valid);
            assert_eq!(s.verifier.worst_direction, Some(1.0));
            assert_eq!(s.stillness.displacement_px, Some(0.0));
            if on.is_none() && s.output.state == GateState::On {
                on = Some(n);
            }
        }
        assert_eq!(on, Some(24));
        assert_eq!(
            item_gain(&g.step(&frame(&still, &clear, 40)).output, 1.0),
            1.0
        );
        assert_eq!(
            item_gain(&g.step(&frame(&still, &clear, 41)).output, 0.5),
            0.5
        );
        // A 3 px bump: stillness above the cut threshold on that frame.
        let bumped = picture(3.0);
        let s = g.step(&frame(&bumped, &clear, 42));
        assert_eq!(s.output.decision, GateDecision::Cut(CutReason::CameraMoved));
        assert_eq!(item_gain(&s.output, 1.0), 0.0);
    }

    #[test]
    fn players_over_every_patch_cut_only_after_the_low_patch_frames() {
        let mut g = gate(0.005);
        let still = picture(0.0);
        let clear = vec![65535; (W * H) as usize];
        for n in 0..30 {
            g.step(&frame(&still, &clear, n));
        }
        // Players over every stillness patch, the line itself clear: no
        // patch usable, the verifier still sees the line.
        let covered: Vec<u16> = (0..H)
            .flat_map(|y| {
                (0..W).map(move |x| {
                    if (88..104).contains(&x) || (54..70).contains(&y) {
                        65535
                    } else {
                        0
                    }
                })
            })
            .collect();
        for n in 0..STILL_LOW_PATCH_FRAMES {
            let s = g.step(&frame(&still, &covered, 30 + u64::from(n)));
            assert_eq!(s.stillness.displacement_px, None);
            assert_eq!(s.output.alpha, 1.0, "frame {n}");
        }
        let s = g.step(&frame(&still, &covered, 99));
        assert_eq!(s.output.alpha, 0.0);
    }

    #[test]
    fn outside_the_evidenced_region_nothing_ever_shows() {
        let mut g = gate(f64::INFINITY);
        let still = picture(0.0);
        let clear = vec![65535; (W * H) as usize];
        for n in 0..100 {
            assert_eq!(g.step(&frame(&still, &clear, n)).output.alpha, 0.0);
        }
    }

    #[test]
    fn gain_is_bounded_and_fails_closed() {
        let mut g = gate(0.005);
        let still = picture(0.0);
        let clear = vec![65535; (W * H) as usize];
        let out = g.step(&frame(&still, &clear, 0)).output;
        assert_eq!(item_gain(&out, f64::NAN), 0.0);
        assert_eq!(item_gain(&out, 2.0), 0.0);
    }
}
