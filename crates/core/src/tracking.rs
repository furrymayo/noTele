//! What the analysis process publishes about each frame (SPEC §7): a pose
//! estimate with its uncertainty, its source and the evidence behind it.
//! The prediction function that turns an estimate into the pose for a later
//! frame is pure maths in this crate (card M3-04), so the render process can
//! run it without linking the vision stack.

use crate::ChannelId;
use crate::camera::CameraPose;
use crate::time::{FrameId, RunId};

/// Rate of change of the per-frame pose, per frame (SPEC §7.5).
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct PtzRate {
    pub pan_rad_per_frame: f64,
    pub tilt_rad_per_frame: f64,
    /// Rate of `ln(focal_px)` per frame (zoom is filtered in log space).
    pub ln_focal_per_frame: f64,
}

/// Covariance of the filtered pose state over
/// `(pan_rad, tilt_rad, ln focal_px)`, row-major, symmetric positive
/// semi-definite (SPEC §7.5). It feeds the line-error estimate of SPEC §8.2.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoseCovariance {
    pub m: [[f64; 3]; 3],
}

/// How the pose for a frame was obtained (SPEC §7.5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PoseSource {
    /// A solve on this frame's own pixels, filtered.
    Measured,
    /// Extrapolated from the latest measured frame (brief §2.2). The horizon
    /// is the distance in frames from that measurement.
    Predicted { horizon_frames: u32 },
}

/// Evidence from one solve (SPEC §7.3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SolveQuality {
    /// Field-model markings matched to image evidence.
    pub markings_matched: u32,
    /// Image samples kept by the robust fit.
    pub inliers: u32,
    /// Root-mean-square reprojection residual of the inliers, pixels.
    pub residual_px_rms: f64,
    /// Solver iterations used.
    pub iterations: u32,
}

/// Independent cues that agree on which repeated marking is which
/// (SPEC §7.4). Identity is never accepted on one cue alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct IdentityCues {
    /// Continuity with the previous locked frame from the known tripod.
    pub continuity: bool,
    /// From the known camera position, the best labelling fits the field
    /// model better than the next-best labelling by the required margin.
    pub geometry: bool,
    /// The operator seeded the identity since the last loss.
    pub operator_seed: bool,
    /// A glyph classifier agrees with the pose hypothesis.
    pub glyphs: bool,
    /// Unique markings (ends, logos, boundaries) in view agree.
    pub unique_markings: bool,
}

/// Belief that the repeated markings are labelled correctly (SPEC §7.4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Identity {
    /// Probability that the labelling is right, `0.0..=1.0`.
    pub p_correct: f64,
    pub cues: IdentityCues,
    /// Incremented every time the accepted labelling changes. A change while
    /// graphics are visible forces a hard cut (SPEC §8.4).
    pub epoch: u64,
}

/// The analysis process's published result for one frame (SPEC §7.5,
/// SPEC §13.3). One per analysed frame; the render process keeps the latest.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PoseEstimate {
    pub channel: ChannelId,
    pub run: RunId,
    /// The frame this estimate describes.
    pub frame: FrameId,
    pub source: PoseSource,
    pub pose: CameraPose,
    pub rate: PtzRate,
    pub covariance: PoseCovariance,
    /// `None` when `source` is `Predicted` (no solve on this frame).
    pub quality: Option<SolveQuality>,
    pub identity: Identity,
}
