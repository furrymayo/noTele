//! Confidence gating (SPEC §8, brief §2.1 "never air a wrong line").
//!
//! A graphic anchored to the field is shown only while the expected error of
//! the camera solve *at that graphic* is small, the identity of repeated
//! markings is certain, and an independent check on the frame being aired
//! agrees. Thresholds, states and (card M3-07) the per-graphic state machine
//! of SPEC §8.4 ([`Gate`]) with the fixed-pose rows (stillness and the
//! 15-frame verifier rule, SPEC §7.6), and [`fixed`]: `e95_m` for a fixed
//! pose (SPEC §8.2, D-054). Tracked poses feed the same machine from M3-05.

pub mod fixed;

use crate::pose::registered::RegistrationRefusal;
use crate::time::FrameId;
use crate::tracking::PoseSource;

/// 6 inches in metres: a frame showing a line further than this from truth
/// on the field is a wrong-line frame (brief §6). The gate thresholds below
/// keep a safety margin under it.
pub const WRONG_LINE_LIMIT_M: f64 = 0.1524;

/// The smallest wrong-graphic limit a sport file may set (1 in; SPEC §9.3.1
/// `[gate] wrong_limit`, D-031 d). The tied-ratio test below covers every
/// limit from here to [`WRONG_LIMIT_MAX_M`].
pub const WRONG_LIMIT_MIN_M: f64 = 0.0254;

/// The largest wrong-graphic limit a sport file may set (12 in).
pub const WRONG_LIMIT_MAX_M: f64 = 0.3048;

/// The gate's margin on steady frames (SPEC §8.4, ACCEPTANCE T-CONFCAL): the
/// wrong-line limit is at least this many times `fade_e95_m`, and true error
/// above this many times `e95_m` must never occur on the full synthetic suite.
pub const CONFCAL_STEADY_TAIL_FACTOR: f64 = 2.0;

/// The gate's margin on fade-out frames (SPEC §8.4, ACCEPTANCE T-CONFCAL): the
/// wrong-line limit is at least this many times `cut_e95_m`, and true error
/// above this many times `e95_m` may occur on at most
/// [`CONFCAL_FADE_TAIL_MAX_FRACTION`] of graphic-frames.
pub const CONFCAL_FADE_TAIL_FACTOR: f64 = 1.5;

/// See [`CONFCAL_FADE_TAIL_FACTOR`].
pub const CONFCAL_FADE_TAIL_MAX_FRACTION: f64 = 1e-5;

/// The confidence of one field-anchored graphic on one frame (SPEC §8.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GraphicConfidence {
    pub frame: FrameId,
    /// 95th-percentile expected placement error of the graphic on the field,
    /// metres, from the pose covariance propagated to the graphic's points
    /// (SPEC §8.2).
    pub e95_m: f64,
    /// Identity probability of the markings the graphic is placed against.
    pub identity_p: f64,
    /// Score of the independent verifier on this frame, `0.0..=1.0`
    /// (SPEC §8.3). `None` if no marking is close enough to the graphic to
    /// verify against; the gate then relies on the other terms and a tighter
    /// error limit.
    pub verifier: Option<f64>,
}

/// Gate thresholds (SPEC §8.4). Defaults are provisional design values,
/// tuned only with evidence recorded in `docs/ACCEPTANCE.md`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateThresholds {
    /// Graphics may (re)appear only while `e95_m` is at or below this.
    pub show_e95_m: f64,
    /// Above this the graphic fades out.
    pub fade_e95_m: f64,
    /// Above this the graphic is cut on the same frame.
    pub cut_e95_m: f64,
    /// Below this identity probability the graphic is cut.
    pub min_identity_p: f64,
    /// Below this verifier score the graphic is cut.
    pub min_verifier: f64,
    /// Without a verifier result, `e95_m` must stay at or below this.
    pub unverified_e95_m: f64,
    /// Consecutive frames that must pass `show_e95_m` before a fade-in starts
    /// (hysteresis).
    pub reshow_frames: u32,
    /// Fade-in length in frames.
    pub fade_in_frames: u32,
    /// Fade-out length in frames.
    pub fade_out_frames: u32,
    /// Longest prediction horizon (frames since the last measured pose)
    /// before the graphic is cut regardless of `e95_m`.
    pub max_prediction_frames: u32,
}

impl GateThresholds {
    /// The thresholds for a sport whose wrong-graphic limit is `wrong_limit_m`
    /// (SPEC §8.4, D-031 d): show at `W/3`, fade at `W/2`, cut at `2W/3`,
    /// unverified at `W/3`. The identity, verifier and frame-count
    /// thresholds do not scale. The ratios keep the T-CONFCAL margins for
    /// every limit (`CONFCAL_STEADY_TAIL_FACTOR x fade <= W`,
    /// `CONFCAL_FADE_TAIL_FACTOR x cut <= W`); the unit test below checks
    /// them over the whole `[WRONG_LIMIT_MIN_M, WRONG_LIMIT_MAX_M]` range, so
    /// moving a ratio means changing SPEC §8.4 and T-CONFCAL in the same
    /// pull request.
    ///
    /// The limit's range is checked where it is read (the sport loader);
    /// this function only applies the ratios.
    pub const fn for_limit(wrong_limit_m: f64) -> GateThresholds {
        GateThresholds {
            show_e95_m: wrong_limit_m / 3.0,
            fade_e95_m: wrong_limit_m / 2.0,
            cut_e95_m: wrong_limit_m * 2.0 / 3.0,
            min_identity_p: 0.999,
            min_verifier: 0.8,
            unverified_e95_m: wrong_limit_m / 3.0,
            reshow_frames: 15,
            fade_in_frames: 10,
            fade_out_frames: 3,
            max_prediction_frames: 15,
        }
    }

    /// Provisional defaults (SPEC §8.4): the ratios applied to the 6 in
    /// wrong-line limit, so show at 2 in, fade at 3 in, cut at 4 in. This is
    /// what a sport file without `[gate] wrong_limit` gets.
    pub const DEFAULT: GateThresholds = Self::for_limit(WRONG_LINE_LIMIT_M);

    /// The thresholds of one graphic (SPEC §8.4; card MB-01):
    /// [`for_limit`](Self::for_limit) of the smaller of the graphic's own
    /// wrong-graphic limit and the sport's. A graphic without a limit of its
    /// own gets exactly `for_limit(sport_limit_m)`.
    pub fn for_graphic(sport_limit_m: f64, graphic_limit_m: Option<f64>) -> GateThresholds {
        Self::for_limit(graphic_limit_m.map_or(sport_limit_m, |w| w.min(sport_limit_m)))
    }
}

/// Why a graphic was cut on the same frame instead of faded (SPEC §8.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CutReason {
    /// `e95_m` above `cut_e95_m`.
    ErrorTooLarge,
    /// Identity probability below `min_identity_p`, or the identity epoch
    /// changed while visible.
    IdentityUncertain,
    /// The verifier disagreed with the pose on the aired frame.
    VerifierFailed,
    /// Prediction horizon above `max_prediction_frames`.
    PredictionTooLong,
    /// No pose estimate available (analysis down, SPEC §15).
    NoPose,
    /// The input frame is missing or invalid.
    InputLost,
    /// Operator or API emergency clean (SPEC §14).
    Emergency,
    /// Fixed pose (SPEC §7.6): the stillness check saw the floor move by more
    /// than [`STILL_CUT_PX`], or fewer than [`STILL_MIN_PATCHES`] usable
    /// patches for more than [`STILL_LOW_PATCH_FRAMES`] frames. Registered
    /// pose (SPEC §7.7): the registration saw the camera move on its mount
    /// ([`RegistrationRefusal::MountShift`]).
    CameraMoved,
    /// Registered pose (SPEC §7.7, §21.4; card MB-04r): the frame's
    /// registration was refused, so there is no pose on it; the reason is
    /// the gate input's [`GateInput::not_registered`] (status word
    /// `not_registered`).
    NotRegistered,
}

/// Per-graphic gate state (SPEC §8.4). `step` counts frames into a fade.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateState {
    /// Not visible; waiting for `reshow_frames` good frames.
    Off {
        good_frames: u32,
    },
    FadingIn {
        step: u32,
    },
    On,
    FadingOut {
        step: u32,
    },
    /// Not visible because of a hard failure; leaves through `Off`.
    Cut {
        reason: CutReason,
    },
}

/// Stillness: above this median floor displacement against the calibrated
/// view (pixels) a fixed-pose graphic fades out (SPEC §7.6, provisional,
/// tuned by M3-07 with the evidence in D-054).
pub const STILL_FADE_PX: f64 = 0.5;

/// Stillness: above this displacement a fixed-pose graphic is cut
/// ([`CutReason::CameraMoved`]).
pub const STILL_CUT_PX: f64 = 1.5;

/// Stillness: fewer usable patches than this on a frame means the check has
/// no reading on that frame.
pub const STILL_MIN_PATCHES: u32 = 8;

/// Stillness: more consecutive frames than this without a reading cut a
/// fixed-pose graphic ([`CutReason::CameraMoved`]).
pub const STILL_LOW_PATCH_FRAMES: u32 = 15;

/// Fixed pose: this many consecutive frames without a verifier result fade
/// the graphic out (SPEC §8.4).
pub const FIXED_UNVERIFIED_FADE_FRAMES: u32 = 15;

/// What the stillness check measured on one frame (SPEC §7.6). The render
/// measures it (`notele_render::stillness`); the gate only reads it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StillnessReading {
    /// Median floor displacement over the usable patches, pixels; `None`
    /// with fewer than [`STILL_MIN_PATCHES`] usable patches. A usable patch
    /// whose reference was not found in the search window counts as
    /// infinitely displaced, so a camera that moved too far to measure reads
    /// `Some(f64::INFINITY)` here, never "no reading".
    pub displacement_px: Option<f64>,
    /// Patches keyed paintable on this frame.
    pub usable_patches: u32,
}

/// Everything the gate reads for one graphic on one frame (SPEC §8.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateInput {
    /// Operator or API emergency clean.
    pub emergency: bool,
    /// The input frame is missing or invalid.
    pub input_lost: bool,
    /// Where the pose used for this frame came from; `None`: no pose.
    pub source: Option<PoseSource>,
    /// `e95_m`, identity and verifier for this graphic on this frame.
    /// `e95_m` may be `f64::INFINITY` (no honest estimate, for example a
    /// graphic outside a fixed pose's validated region, D-054).
    pub confidence: GraphicConfidence,
    /// Identity epoch of the pose ([`crate::tracking::Identity::epoch`]).
    pub identity_epoch: u64,
    /// Fixed pose only: this frame's stillness reading. `None` on a fixed
    /// pose is read as no usable patch.
    pub stillness: Option<StillnessReading>,
    /// Registered pose only (SPEC §7.7): why this frame's registration was
    /// refused; `None` when it was accepted or the pose is not registered.
    /// A refusal cuts on the frame (`NotRegistered`, or `CameraMoved` for a
    /// mount shift), whatever the other fields say: there is no coasting on
    /// prediction across a refused frame.
    pub not_registered: Option<RegistrationRefusal>,
}

/// Which row of the SPEC §8.4 table decided a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateDecision {
    /// A cut row.
    Cut(CutReason),
    /// A fade-out row.
    Fade(FadeReason),
    /// Every show condition held (counts toward the reshow hysteresis).
    Good,
    /// Neither a fade nor good enough to (re)show: `e95_m` between the show
    /// and fade thresholds, or a fixed pose without a verifier result on
    /// this frame.
    Hold,
}

/// Why a graphic fades out (SPEC §8.4 fade row).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FadeReason {
    /// `e95_m` above `fade_e95_m`.
    ErrorAboveFade,
    /// No verifier result and `e95_m` above `unverified_e95_m`.
    UnverifiedError,
    /// Fixed pose: stillness displacement above [`STILL_FADE_PX`].
    CameraDisplaced,
    /// Fixed pose: no verifier result for [`FIXED_UNVERIFIED_FADE_FRAMES`]
    /// consecutive frames.
    VerifierSilent,
}

/// The gate's output for one graphic on one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GateOutput {
    pub state: GateState,
    pub decision: GateDecision,
    /// The gate's factor of the graphic's alpha, `0.0..=1.0`; the render
    /// multiplies it with the operator's fade into `DrawItem::gain`.
    pub alpha: f64,
}

/// The per-graphic gate state machine of SPEC §8.4, with the fixed-pose
/// rows of §7.6. One per graphic, stepped once per output frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Gate {
    thresholds: GateThresholds,
    state: GateState,
    alpha: f64,
    /// Consecutive fixed-pose frames without a stillness reading.
    no_reading_frames: u32,
    /// Consecutive fixed-pose frames without a verifier result.
    unverified_frames: u32,
    /// Identity epoch while visible.
    visible_epoch: Option<u64>,
    /// The frame being decided has a verifier result, or is not a fixed
    /// pose (a fixed pose fades in only on a verified frame, SPEC §8.4).
    verified_now: bool,
}

impl Gate {
    /// A gate that starts `Off` with no good frames (a new graphic never
    /// appears without the hysteresis).
    pub fn new(thresholds: GateThresholds) -> Gate {
        Gate {
            thresholds,
            state: GateState::Off { good_frames: 0 },
            alpha: 0.0,
            no_reading_frames: 0,
            unverified_frames: 0,
            visible_epoch: None,
            verified_now: false,
        }
    }

    pub fn state(&self) -> GateState {
        self.state
    }

    pub fn thresholds(&self) -> GateThresholds {
        self.thresholds
    }

    /// The SPEC §8.4 row that applies to `input`, checked in the table's
    /// order. Updates the fixed-pose run counters.
    fn decide(&mut self, input: &GateInput) -> GateDecision {
        let t = &self.thresholds;
        let fixed = matches!(input.source, Some(PoseSource::Fixed { .. }));
        // A registered pose (SPEC §7.7) keeps the fixed pose's verifier rows
        // (a fade-in needs a verifier result on its frame; 15 frames without
        // one fade) and none of its stillness rows: its stillness check is
        // the registration itself.
        let registered = matches!(input.source, Some(PoseSource::Registered { .. }))
            || input.not_registered.is_some();
        let verified_pose = fixed || registered;
        // The fixed-pose run counters advance on every frame they apply to,
        // whatever row decides it, so a cut does not reset them.
        let reading = if fixed {
            input
                .stillness
                .and_then(|s| (s.usable_patches >= STILL_MIN_PATCHES).then_some(s.displacement_px))
                .flatten()
        } else {
            None
        };
        self.no_reading_frames = if fixed && reading.is_none() {
            self.no_reading_frames.saturating_add(1)
        } else {
            0
        };
        self.unverified_frames = if verified_pose && input.confidence.verifier.is_none() {
            self.unverified_frames.saturating_add(1)
        } else {
            0
        };
        if input.emergency {
            return GateDecision::Cut(CutReason::Emergency);
        }
        if input.input_lost {
            return GateDecision::Cut(CutReason::InputLost);
        }
        match input.not_registered {
            Some(RegistrationRefusal::MountShift) => {
                return GateDecision::Cut(CutReason::CameraMoved);
            }
            Some(_) => return GateDecision::Cut(CutReason::NotRegistered),
            None => {}
        }
        let Some(source) = input.source else {
            return GateDecision::Cut(CutReason::NoPose);
        };
        if let PoseSource::Predicted { horizon_frames } = source
            && horizon_frames > t.max_prediction_frames
        {
            return GateDecision::Cut(CutReason::PredictionTooLong);
        }
        // NaN is never "small enough": every comparison below is written so
        // that a NaN fails the safe way.
        let displaced = |limit: f64| reading.is_some_and(|d| !at_most(d, limit));
        if fixed && (displaced(STILL_CUT_PX) || self.no_reading_frames > STILL_LOW_PATCH_FRAMES) {
            return GateDecision::Cut(CutReason::CameraMoved);
        }
        let c = &input.confidence;
        let visible = !matches!(self.state, GateState::Off { .. } | GateState::Cut { .. });
        if !at_least(c.identity_p, t.min_identity_p)
            || (visible
                && self
                    .visible_epoch
                    .is_some_and(|e| e != input.identity_epoch))
        {
            return GateDecision::Cut(CutReason::IdentityUncertain);
        }
        if let Some(score) = c.verifier
            && !at_least(score, t.min_verifier)
        {
            return GateDecision::Cut(CutReason::VerifierFailed);
        }
        if !at_most(c.e95_m, t.cut_e95_m) {
            return GateDecision::Cut(CutReason::ErrorTooLarge);
        }
        if !at_most(c.e95_m, t.fade_e95_m) {
            return GateDecision::Fade(FadeReason::ErrorAboveFade);
        }
        if c.verifier.is_none() && !at_most(c.e95_m, t.unverified_e95_m) {
            return GateDecision::Fade(FadeReason::UnverifiedError);
        }
        if fixed && displaced(STILL_FADE_PX) {
            return GateDecision::Fade(FadeReason::CameraDisplaced);
        }
        if verified_pose && self.unverified_frames >= FIXED_UNVERIFIED_FADE_FRAMES {
            return GateDecision::Fade(FadeReason::VerifierSilent);
        }
        // Show: e95 at or below the show threshold. A fixed or registered
        // pose needs a verifier result on the frame the fade-in starts
        // (`show_ready`).
        self.verified_now = !verified_pose || c.verifier.is_some();
        if c.e95_m <= t.show_e95_m && (!fixed || reading.is_some()) {
            GateDecision::Good
        } else {
            GateDecision::Hold
        }
    }

    /// Steps the machine by one frame (SPEC §8.4): a cut takes the alpha to
    /// zero on this frame; a fade-out runs `fade_out_frames` frames and
    /// always finishes; the graphic returns only after `reshow_frames`
    /// consecutive good frames, then fades in over `fade_in_frames`.
    pub fn step(&mut self, input: &GateInput) -> GateOutput {
        let t = self.thresholds;
        let decision = self.decide(input);
        let previous = self.alpha;
        let (state, alpha) = match (decision, self.state) {
            (GateDecision::Cut(reason), _) => (GateState::Cut { reason }, 0.0),
            // A fade-out in progress always runs to the end.
            (_, GateState::FadingOut { step }) => fade_out(step + 1, previous, t),
            (GateDecision::Fade(_), GateState::On | GateState::FadingIn { .. }) => {
                fade_out(1, previous, t)
            }
            (GateDecision::Fade(_) | GateDecision::Hold, GateState::Off { .. })
            | (GateDecision::Fade(_) | GateDecision::Hold, GateState::Cut { .. }) => {
                (GateState::Off { good_frames: 0 }, 0.0)
            }
            (GateDecision::Good, GateState::Cut { .. }) => (GateState::Off { good_frames: 1 }, 0.0),
            (GateDecision::Good, GateState::Off { good_frames }) => {
                if good_frames >= t.reshow_frames && self.verified_now {
                    fade_in(1, t)
                } else {
                    (
                        GateState::Off {
                            good_frames: (good_frames + 1).min(t.reshow_frames),
                        },
                        0.0,
                    )
                }
            }
            (GateDecision::Good | GateDecision::Hold, GateState::FadingIn { step }) => {
                fade_in(step + 1, t)
            }
            (GateDecision::Good | GateDecision::Hold, GateState::On) => (GateState::On, 1.0),
        };
        if alpha > 0.0 && self.visible_epoch.is_none() {
            self.visible_epoch = Some(input.identity_epoch);
        }
        if alpha <= 0.0 {
            self.visible_epoch = None;
        }
        self.state = state;
        self.alpha = alpha;
        GateOutput {
            state,
            decision,
            alpha,
        }
    }
}

fn fade_in(step: u32, t: GateThresholds) -> (GateState, f64) {
    let n = t.fade_in_frames.max(1);
    if step >= n {
        (GateState::On, 1.0)
    } else {
        (GateState::FadingIn { step }, f64::from(step) / f64::from(n))
    }
}

/// Fade-out frame `step` (1-based). Alpha falls linearly to zero over
/// `fade_out_frames` and never rises above the previous frame's alpha (a
/// fade-out that starts during a fade-in starts from where it was).
fn fade_out(step: u32, previous: f64, t: GateThresholds) -> (GateState, f64) {
    let n = t.fade_out_frames.max(1);
    if step >= n {
        (GateState::Off { good_frames: 0 }, 0.0)
    } else {
        let ramp = 1.0 - f64::from(step) / f64::from(n);
        (GateState::FadingOut { step }, ramp.min(previous))
    }
}

/// `x <= limit`, false for NaN: a NaN is never small enough.
fn at_most(x: f64, limit: f64) -> bool {
    x <= limit
}

/// `x >= floor`, false for NaN: a NaN is never good enough.
fn at_least(x: f64, floor: f64) -> bool {
    x >= floor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_thresholds_keep_a_margin_under_the_wrong_line_limit() {
        let t = GateThresholds::DEFAULT;
        assert!(t.show_e95_m < t.fade_e95_m);
        assert!(t.fade_e95_m < t.cut_e95_m);
        assert!(t.cut_e95_m < WRONG_LINE_LIMIT_M);
        assert!(t.unverified_e95_m <= t.show_e95_m);
        // A fade-out must finish quickly: at most 3 frames (SPEC §8.4).
        assert!(t.fade_out_frames <= 3);
    }

    #[test]
    fn default_thresholds_keep_the_confcal_margin_to_the_wrong_line_limit() {
        // SPEC §8.4 "Margin to the 6 in limit": the limit is at least 2 x the
        // fade threshold (steady frames) and 1.5 x the cut threshold
        // (fade-out frames). If this fails, a threshold moved: change SPEC
        // §8.4 and ACCEPTANCE T-CONFCAL in the same pull request.
        let t = GateThresholds::DEFAULT;
        let eps = 1e-12;
        assert!(CONFCAL_STEADY_TAIL_FACTOR * t.fade_e95_m <= WRONG_LINE_LIMIT_M + eps);
        assert!(CONFCAL_FADE_TAIL_FACTOR * t.cut_e95_m <= WRONG_LINE_LIMIT_M + eps);
        assert!(CONFCAL_STEADY_TAIL_FACTOR * t.unverified_e95_m <= WRONG_LINE_LIMIT_M + eps);
    }

    #[test]
    fn reshow_fits_inside_the_one_second_reacquire_target() {
        // Brief §6: re-acquire within 1 s (59.94 frames). Hysteresis plus
        // fade-in may use at most half of it; the solve needs the rest.
        let t = GateThresholds::DEFAULT;
        assert!(t.reshow_frames + t.fade_in_frames <= 30);
    }

    #[test]
    fn a_graphic_is_gated_at_the_smaller_of_its_limit_and_the_sports() {
        let (inch, sport) = (0.0254, 3.0 * 0.0254);
        assert_eq!(
            GateThresholds::for_graphic(sport, None),
            GateThresholds::for_limit(sport)
        );
        assert_eq!(
            GateThresholds::for_graphic(sport, Some(1.5 * inch)),
            GateThresholds::for_limit(1.5 * inch)
        );
        // Never looser than the sport's, whatever the graphic says.
        assert_eq!(
            GateThresholds::for_graphic(sport, Some(6.0 * inch)),
            GateThresholds::for_limit(sport)
        );
    }

    #[test]
    fn for_limit_of_the_wrong_line_limit_is_the_default_exactly() {
        // Accept (docs/PLAN.md M2-09): `for_limit(WRONG_LINE_LIMIT_M) ==
        // GateThresholds::DEFAULT` exactly, and the ratios land on the SPEC
        // §8.4 table (2, 3 and 4 in) to within floating-point noise.
        let t = GateThresholds::for_limit(WRONG_LINE_LIMIT_M);
        assert_eq!(t, GateThresholds::DEFAULT);
        let eps = 1e-12;
        assert!((t.show_e95_m - 0.0508).abs() < eps, "{}", t.show_e95_m);
        assert!((t.fade_e95_m - 0.0762).abs() < eps, "{}", t.fade_e95_m);
        assert!((t.cut_e95_m - 0.1016).abs() < eps, "{}", t.cut_e95_m);
        assert!((t.unverified_e95_m - 0.0508).abs() < eps);
    }

    #[test]
    fn for_limit_applies_the_spec_ratios() {
        // The court limit (3 in, D-036): 1 in show, 1.5 in fade, 2 in cut.
        let t = GateThresholds::for_limit(0.0762);
        let eps = 1e-12;
        assert!((t.show_e95_m - 0.0254).abs() < eps);
        assert!((t.fade_e95_m - 0.0381).abs() < eps);
        assert!((t.cut_e95_m - 0.0508).abs() < eps);
        assert!((t.unverified_e95_m - 0.0254).abs() < eps);
        // Nothing but the four distance thresholds moves.
        let d = GateThresholds::DEFAULT;
        assert_eq!(t.min_identity_p, d.min_identity_p);
        assert_eq!(t.min_verifier, d.min_verifier);
        assert_eq!(t.reshow_frames, d.reshow_frames);
        assert_eq!(t.fade_in_frames, d.fade_in_frames);
        assert_eq!(t.fade_out_frames, d.fade_out_frames);
        assert_eq!(t.max_prediction_frames, d.max_prediction_frames);
    }

    #[test]
    fn every_allowed_limit_keeps_the_confcal_margins() {
        // SPEC §8.4 "tied in code": for the football limit and for every
        // limit a sport file may set (1 in to 12 in), the limit is at least
        // CONFCAL_STEADY_TAIL_FACTOR x fade (and x unverified) and at least
        // CONFCAL_FADE_TAIL_FACTOR x cut, and the thresholds stay ordered.
        // If this fails, a ratio moved: change SPEC §8.4 and ACCEPTANCE
        // T-CONFCAL in the same pull request.
        let inch = 0.0254;
        let mut limits: Vec<f64> = (0..=1100)
            .map(|k| inch + f64::from(k) * 0.01 * inch)
            .collect();
        limits.push(WRONG_LIMIT_MIN_M);
        limits.push(WRONG_LIMIT_MAX_M);
        limits.push(WRONG_LINE_LIMIT_M);
        limits.push(0.0762);
        assert!((limits[0] - WRONG_LIMIT_MIN_M).abs() < 1e-15);
        assert!((limits[1100] - WRONG_LIMIT_MAX_M).abs() < 1e-12);
        for w in limits {
            let eps = w * 1e-12;
            let t = GateThresholds::for_limit(w);
            assert!(t.show_e95_m < t.fade_e95_m, "limit {w}");
            assert!(t.fade_e95_m < t.cut_e95_m, "limit {w}");
            assert!(t.cut_e95_m < w, "limit {w}");
            assert!(t.unverified_e95_m <= t.show_e95_m, "limit {w}");
            assert!(
                CONFCAL_STEADY_TAIL_FACTOR * t.fade_e95_m <= w + eps,
                "limit {w}"
            );
            assert!(
                CONFCAL_FADE_TAIL_FACTOR * t.cut_e95_m <= w + eps,
                "limit {w}"
            );
            assert!(
                CONFCAL_STEADY_TAIL_FACTOR * t.unverified_e95_m <= w + eps,
                "limit {w}"
            );
        }
    }

    #[test]
    fn the_limit_range_brackets_the_football_limit() {
        const {
            assert!(WRONG_LIMIT_MIN_M < WRONG_LINE_LIMIT_M);
            assert!(WRONG_LINE_LIMIT_M < WRONG_LIMIT_MAX_M);
        }
        assert!((WRONG_LIMIT_MIN_M * 12.0 - WRONG_LIMIT_MAX_M).abs() < 1e-15);
    }

    // ---- The SPEC §8.4 state machine with the fixed-pose rows (M3-07). ----

    const COURT_LIMIT_M: f64 = 0.0762;

    fn fixed_input(
        e95_m: f64,
        verifier: Option<f64>,
        still_px: Option<f64>,
        patches: u32,
    ) -> GateInput {
        GateInput {
            emergency: false,
            input_lost: false,
            source: Some(PoseSource::Fixed {
                calibration_revision: 7,
            }),
            confidence: GraphicConfidence {
                frame: FrameId(0),
                e95_m,
                identity_p: 1.0,
                verifier,
            },
            identity_epoch: 1,
            stillness: Some(StillnessReading {
                displacement_px: still_px,
                usable_patches: patches,
            }),
            not_registered: None,
        }
    }

    fn good() -> GateInput {
        fixed_input(0.01, Some(1.0), Some(0.05), 40)
    }

    /// Steps until the graphic is fully on; returns the frame count.
    fn bring_on(g: &mut Gate) -> u32 {
        for n in 1..=100 {
            if g.step(&good()).state == GateState::On {
                return n;
            }
        }
        panic!("never came on");
    }

    #[test]
    fn a_new_graphic_waits_for_the_hysteresis_then_fades_in() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        let mut alphas = vec![];
        for _ in 0..(t.reshow_frames + t.fade_in_frames) {
            alphas.push(g.step(&good()).alpha);
        }
        // reshow_frames frames at zero, then the fade-in rises to 1.
        assert!(alphas[..t.reshow_frames as usize].iter().all(|a| *a == 0.0));
        assert!(alphas[t.reshow_frames as usize] > 0.0);
        assert_eq!(*alphas.last().unwrap(), 1.0);
        assert!(alphas.windows(2).all(|w| w[1] >= w[0]));
        assert_eq!(g.state(), GateState::On);
    }

    #[test]
    fn stillness_above_the_cut_threshold_cuts_on_that_frame() {
        let mut g = Gate::new(GateThresholds::for_limit(COURT_LIMIT_M));
        bring_on(&mut g);
        let out = g.step(&fixed_input(0.01, Some(1.0), Some(STILL_CUT_PX + 0.01), 40));
        assert_eq!(out.alpha, 0.0);
        assert_eq!(out.decision, GateDecision::Cut(CutReason::CameraMoved));
        // A reference that cannot be found reads as infinitely displaced.
        let mut g = Gate::new(GateThresholds::for_limit(COURT_LIMIT_M));
        bring_on(&mut g);
        let out = g.step(&fixed_input(0.01, Some(1.0), Some(f64::INFINITY), 40));
        assert_eq!(out.decision, GateDecision::Cut(CutReason::CameraMoved));
        // NaN is never "small enough".
        let mut g = Gate::new(GateThresholds::for_limit(COURT_LIMIT_M));
        bring_on(&mut g);
        assert_eq!(
            g.step(&fixed_input(0.01, Some(1.0), Some(f64::NAN), 40))
                .alpha,
            0.0
        );
    }

    #[test]
    fn stillness_above_the_fade_threshold_fades_out_over_the_fade_frames() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        bring_on(&mut g);
        let moved = fixed_input(0.01, Some(1.0), Some(STILL_FADE_PX + 0.1), 40);
        let first = g.step(&moved);
        assert_eq!(
            first.decision,
            GateDecision::Fade(FadeReason::CameraDisplaced)
        );
        assert!(first.alpha < 1.0 && first.alpha > 0.0);
        // The fade always finishes, even if the floor settles again.
        let mut last = first;
        for _ in 1..t.fade_out_frames {
            last = g.step(&good());
        }
        assert_eq!(last.alpha, 0.0);
        assert_eq!(last.state, GateState::Off { good_frames: 0 });
    }

    #[test]
    fn too_few_patches_for_more_than_fifteen_frames_cuts() {
        let mut g = Gate::new(GateThresholds::for_limit(COURT_LIMIT_M));
        bring_on(&mut g);
        let blind = fixed_input(0.01, Some(1.0), None, STILL_MIN_PATCHES - 1);
        for n in 1..=STILL_LOW_PATCH_FRAMES {
            let out = g.step(&blind);
            assert_eq!(
                out.alpha, 1.0,
                "frame {n} without a reading keeps the graphic"
            );
        }
        let out = g.step(&blind);
        assert_eq!(out.decision, GateDecision::Cut(CutReason::CameraMoved));
        assert_eq!(out.alpha, 0.0);
        // Missing readings are the same as too few patches.
        let mut g = Gate::new(GateThresholds::for_limit(COURT_LIMIT_M));
        bring_on(&mut g);
        let mut none = good();
        none.stillness = None;
        let cut = (0..=STILL_LOW_PATCH_FRAMES)
            .map(|_| g.step(&none))
            .last()
            .unwrap();
        assert_eq!(cut.decision, GateDecision::Cut(CutReason::CameraMoved));
    }

    #[test]
    fn a_fixed_pose_never_shows_without_a_stillness_reading_or_a_verifier() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        for _ in 0..100 {
            assert_eq!(g.step(&fixed_input(0.01, Some(1.0), None, 40)).alpha, 0.0);
        }
        let mut g = Gate::new(t);
        // Verifier silent: the hysteresis counts, but the fade-in waits for a
        // verified frame (and 15 silent frames are a fade row anyway).
        for _ in 0..(FIXED_UNVERIFIED_FADE_FRAMES - 1) {
            assert_eq!(g.step(&fixed_input(0.01, None, Some(0.0), 40)).alpha, 0.0);
        }
        let out = g.step(&fixed_input(0.01, None, Some(0.0), 40));
        assert_eq!(out.decision, GateDecision::Fade(FadeReason::VerifierSilent));
        assert_eq!(out.alpha, 0.0);
    }

    #[test]
    fn verifier_silence_fades_and_a_failing_verifier_cuts() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        bring_on(&mut g);
        let silent = fixed_input(0.01, None, Some(0.05), 40);
        for _ in 1..FIXED_UNVERIFIED_FADE_FRAMES {
            assert_eq!(g.step(&silent).alpha, 1.0);
        }
        assert_eq!(
            g.step(&silent).decision,
            GateDecision::Fade(FadeReason::VerifierSilent)
        );
        let mut g = Gate::new(t);
        bring_on(&mut g);
        let out = g.step(&fixed_input(
            0.01,
            Some(t.min_verifier - 0.01),
            Some(0.05),
            40,
        ));
        assert_eq!(out.decision, GateDecision::Cut(CutReason::VerifierFailed));
        assert_eq!(out.alpha, 0.0);
    }

    #[test]
    fn e95_rows_follow_the_limit_fractions() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        bring_on(&mut g);
        // Between show and fade: stays on (no reshow needed while on).
        assert_eq!(
            g.step(&fixed_input(
                0.5 * (t.show_e95_m + t.fade_e95_m),
                Some(1.0),
                Some(0.0),
                40
            ))
            .alpha,
            1.0
        );
        assert_eq!(
            g.step(&fixed_input(
                0.5 * (t.fade_e95_m + t.cut_e95_m),
                Some(1.0),
                Some(0.0),
                40
            ))
            .decision,
            GateDecision::Fade(FadeReason::ErrorAboveFade)
        );
        let mut g = Gate::new(t);
        bring_on(&mut g);
        let out = g.step(&fixed_input(f64::INFINITY, Some(1.0), Some(0.0), 40));
        assert_eq!(out.decision, GateDecision::Cut(CutReason::ErrorTooLarge));
        // Above the show threshold a graphic never comes on.
        let mut g = Gate::new(t);
        for _ in 0..100 {
            assert_eq!(
                g.step(&fixed_input(t.show_e95_m * 1.01, Some(1.0), Some(0.0), 40))
                    .alpha,
                0.0
            );
        }
    }

    #[test]
    fn hard_rows_cut_in_table_order_and_return_only_through_the_hysteresis() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        bring_on(&mut g);
        let mut e = good();
        e.emergency = true;
        e.input_lost = true;
        assert_eq!(g.step(&e).decision, GateDecision::Cut(CutReason::Emergency));
        let mut lost = good();
        lost.input_lost = true;
        assert_eq!(
            g.step(&lost).decision,
            GateDecision::Cut(CutReason::InputLost)
        );
        let mut nopose = good();
        nopose.source = None;
        assert_eq!(
            g.step(&nopose).decision,
            GateDecision::Cut(CutReason::NoPose)
        );
        let mut ident = good();
        ident.confidence.identity_p = 0.99;
        assert_eq!(
            g.step(&ident).decision,
            GateDecision::Cut(CutReason::IdentityUncertain)
        );
        // Back through the full hysteresis and fade-in.
        let n = bring_on(&mut g);
        assert_eq!(n, t.reshow_frames + t.fade_in_frames);
        // Identity epoch change while visible cuts.
        let mut epoch = good();
        epoch.identity_epoch = 2;
        assert_eq!(
            g.step(&epoch).decision,
            GateDecision::Cut(CutReason::IdentityUncertain)
        );
    }

    #[test]
    fn tracked_poses_do_not_use_the_fixed_rows() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        let mut m = good();
        m.source = Some(PoseSource::Predicted { horizon_frames: 3 });
        m.stillness = None;
        m.confidence.verifier = None;
        m.confidence.e95_m = t.unverified_e95_m * 0.5;
        let n = (1..=100)
            .find(|_| g.step(&m).state == GateState::On)
            .unwrap();
        assert_eq!(n, t.reshow_frames + t.fade_in_frames);
        m.source = Some(PoseSource::Predicted {
            horizon_frames: t.max_prediction_frames + 1,
        });
        assert_eq!(
            g.step(&m).decision,
            GateDecision::Cut(CutReason::PredictionTooLong)
        );
    }

    fn registered() -> GateInput {
        let mut m = good();
        m.source = Some(PoseSource::Registered {
            calibration_revision: 7,
            reference: 2,
        });
        m.stillness = None;
        m
    }

    #[test]
    fn a_refused_registration_cuts_on_its_frame_with_its_reason() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        let n = (1..=100)
            .find(|_| g.step(&registered()).state == GateState::On)
            .unwrap();
        assert_eq!(n, t.reshow_frames + t.fade_in_frames);
        // No coasting: the refused frame is cut at once, whatever the rest
        // of the input says.
        let mut refused = registered();
        refused.not_registered = Some(RegistrationRefusal::Residual);
        let out = g.step(&refused);
        assert_eq!(out.decision, GateDecision::Cut(CutReason::NotRegistered));
        assert_eq!(out.alpha, 0.0);
        // Back only through the hysteresis and the fade-in.
        let n = (1..=100)
            .find(|_| g.step(&registered()).state == GateState::On)
            .unwrap();
        assert_eq!(n, t.reshow_frames + t.fade_in_frames);
        // A refusal without a pose (no source) is still NotRegistered, not
        // NoPose; a mount shift is CameraMoved.
        refused.source = None;
        assert_eq!(
            g.step(&refused).decision,
            GateDecision::Cut(CutReason::NotRegistered)
        );
        refused.not_registered = Some(RegistrationRefusal::MountShift);
        assert_eq!(
            g.step(&refused).decision,
            GateDecision::Cut(CutReason::CameraMoved)
        );
        refused.not_registered = Some(RegistrationRefusal::LensUncertified { reference: 1 });
        assert_eq!(
            g.step(&refused).decision,
            GateDecision::Cut(CutReason::NotRegistered)
        );
    }

    #[test]
    fn stillness_thresholds_apply_to_a_fixed_pose_and_not_to_a_registered_one() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        // A registered frame carrying a large stillness reading (or none) is
        // not cut or faded for it: its stillness is the registration.
        let mut g = Gate::new(t);
        let mut r = registered();
        r.stillness = Some(StillnessReading {
            displacement_px: Some(STILL_CUT_PX * 4.0),
            usable_patches: 40,
        });
        let n = (1..=100)
            .find(|_| g.step(&r).state == GateState::On)
            .unwrap();
        assert_eq!(n, t.reshow_frames + t.fade_in_frames);
        r.stillness = None;
        for _ in 0..(STILL_LOW_PATCH_FRAMES + 5) {
            assert_eq!(g.step(&r).state, GateState::On);
        }
        // The same readings on a fixed pose fade and cut as before.
        let mut g = Gate::new(t);
        bring_on(&mut g);
        let faded = fixed_input(0.01, Some(1.0), Some(STILL_FADE_PX * 1.2), 40);
        assert_eq!(
            g.step(&faded).decision,
            GateDecision::Fade(FadeReason::CameraDisplaced)
        );
        let cut = fixed_input(0.01, Some(1.0), Some(STILL_CUT_PX * 1.2), 40);
        assert_eq!(
            g.step(&cut).decision,
            GateDecision::Cut(CutReason::CameraMoved)
        );
    }

    #[test]
    fn a_registered_pose_keeps_the_verifier_rows() {
        let t = GateThresholds::for_limit(COURT_LIMIT_M);
        let mut g = Gate::new(t);
        let mut r = registered();
        r.confidence.verifier = None;
        r.confidence.e95_m = t.show_e95_m * 0.5;
        // Never fades in without a verifier result on the frame.
        for _ in 0..100 {
            assert!(g.step(&r).alpha == 0.0);
        }
        let n = (1..=100)
            .find(|_| g.step(&registered()).state == GateState::On)
            .unwrap();
        assert_eq!(n, t.reshow_frames + t.fade_in_frames);
        // Fifteen frames without one fade it out.
        let decisions: Vec<GateDecision> = (0..FIXED_UNVERIFIED_FADE_FRAMES)
            .map(|_| g.step(&r).decision)
            .collect();
        assert_eq!(
            decisions.last(),
            Some(&GateDecision::Fade(FadeReason::VerifierSilent))
        );
        // A verifier contradiction cuts.
        let mut v = registered();
        v.confidence.verifier = Some(0.5);
        assert_eq!(
            g.step(&v).decision,
            GateDecision::Cut(CutReason::VerifierFailed)
        );
    }
}
