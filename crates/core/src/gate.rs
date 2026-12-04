//! Confidence gating (SPEC §8, brief §2.1 "never air a wrong line").
//!
//! A graphic anchored to the field is shown only while the expected error of
//! the camera solve *at that graphic* is small, the identity of repeated
//! markings is certain, and an independent check on the frame being aired
//! agrees. These are the thresholds and states; the gate logic itself is
//! card M3-05.

use crate::time::FrameId;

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
        // The court limit (3 in, D-035): 1 in show, 1.5 in fade, 2 in cut.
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
}
