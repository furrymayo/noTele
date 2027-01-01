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
    /// A locked camera's pose from venue calibration (SPEC §7.6): no solve
    /// and no prediction; the stillness check and the verifier gate it.
    /// `calibration_revision` identifies the venue calibration it came from
    /// ([`crate::gate::fixed::calibration_revision`]), so a graphic shown on
    /// one calibration is never carried onto another.
    Fixed { calibration_revision: u64 },
    /// An operated camera's pose registered on this frame against one of the
    /// venue's static reference framings (SPEC §7.7, §21.4; card MB-04r):
    /// measured on this frame's pixels, never predicted across a refused
    /// frame. `reference` is the index of the reference in the venue's
    /// `[[reference]]` list; `calibration_revision` identifies the venue
    /// calibration ([`crate::gate::fixed::calibration_revision`]), so a
    /// graphic shown on one calibration is never carried onto another.
    Registered {
        calibration_revision: u64,
        reference: u16,
    },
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

impl PoseEstimate {
    /// The estimate of a locked camera on frame `frame` (SPEC §7.6): the
    /// calibration's pose, covariance and solve quality, zero rate, and the
    /// identity confirmed at calibration (geometry from the surveyed mount
    /// plus the operator's calibration). The identity epoch is the
    /// calibration revision, so re-calibrating while a graphic is visible
    /// cuts it (SPEC §8.4).
    pub fn fixed(
        channel: ChannelId,
        run: RunId,
        frame: FrameId,
        calibration_revision: u64,
        pose: CameraPose,
        covariance: PoseCovariance,
        quality: SolveQuality,
    ) -> PoseEstimate {
        PoseEstimate {
            channel,
            run,
            frame,
            source: PoseSource::Fixed {
                calibration_revision,
            },
            pose,
            rate: PtzRate::default(),
            covariance,
            quality: Some(quality),
            identity: Identity {
                p_correct: 1.0,
                cues: IdentityCues {
                    geometry: true,
                    operator_seed: true,
                    ..IdentityCues::default()
                },
                epoch: calibration_revision,
            },
        }
    }
}

impl PoseEstimate {
    /// The estimate of an operated camera registered on its frame against
    /// reference `reference` (SPEC §7.7), made from the
    /// [`PoseEstimate::fixed`] of the composed camera: the composed pose,
    /// zero rate (nothing is predicted from it), the registration's
    /// covariance mapped to `(pan, tilt, ln focal)` (for reports; the gate
    /// uses the full 4 x 4 through `pose::registered::registration_e95_m`),
    /// its solve quality and the calibration's identity (the references of
    /// one calibration share its markings' labelling).
    pub fn into_registered(self, reference: u16) -> PoseEstimate {
        let calibration_revision = self.identity.epoch;
        PoseEstimate {
            source: PoseSource::Registered {
                calibration_revision,
                reference,
            },
            ..self
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{Ptz, RadialDistortion};

    #[test]
    fn a_fixed_estimate_has_no_rate_and_carries_its_calibration() {
        let pose = CameraPose {
            ptz: Ptz {
                pan_rad: 0.1,
                tilt_rad: -0.3,
                focal_px: 2500.0,
            },
            distortion: RadialDistortion { k1: 0.0, k2: 0.0 },
        };
        let q = SolveQuality {
            markings_matched: 6,
            inliers: 80,
            residual_px_rms: 0.9,
            iterations: 12,
        };
        let cov = PoseCovariance {
            m: [[1e-8, 0.0, 0.0], [0.0, 1e-8, 0.0], [0.0, 0.0, 1e-8]],
        };
        let e = PoseEstimate::fixed(ChannelId(0), RunId(1), FrameId(9), 42, pose, cov, q);
        assert_eq!(
            e.source,
            PoseSource::Fixed {
                calibration_revision: 42
            }
        );
        assert_eq!(e.rate, PtzRate::default());
        assert_eq!(e.quality, Some(q));
        assert_eq!(e.identity.epoch, 42);
        assert_eq!(e.identity.p_correct, 1.0);
        assert!(e.identity.cues.geometry && e.identity.cues.operator_seed);
        assert_ne!(
            e.source,
            PoseSource::Fixed {
                calibration_revision: 43
            }
        );
        let r = e.into_registered(3);
        assert_eq!(
            r.source,
            PoseSource::Registered {
                calibration_revision: 42,
                reference: 3
            }
        );
        assert_eq!(r.rate, PtzRate::default());
        assert_eq!(r.identity.epoch, 42);
    }
}
