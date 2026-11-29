//! Frame identity, rates, the fixed output latency and the per-stage time
//! budget (SPEC §5). The budget is data so tests can check it adds up; the
//! engine reads these values, it does not restate them.

/// An exact rational frame rate in frames per second, `num / den`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FrameRate {
    pub num: u32,
    pub den: u32,
}

impl FrameRate {
    /// 59.94 Hz exactly: 60000/1001 (brief §3).
    pub const P59_94: FrameRate = FrameRate {
        num: 60_000,
        den: 1_001,
    };

    /// Frame period as an exact rational number of nanoseconds,
    /// `(numerator, denominator)`. For 59.94 Hz: 1_001_000_000_000 / 60_000
    /// = 16_683_333.33 ns.
    pub const fn period_ns_ratio(self) -> (u64, u64) {
        (self.den as u64 * 1_000_000_000, self.num as u64)
    }
}

/// Index of an input frame on one channel, counted from 0 at the start of a
/// video-core run (SPEC §5.1). Every message about a frame carries it. It is
/// never reused within a [`RunId`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FrameId(pub u64);

/// Identifies one run of a channel's video core (SPEC §5.1). A restart of the
/// video core starts a new run, so `(RunId, FrameId)` is unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RunId(pub u64);

/// A `CLOCK_MONOTONIC` reading in nanoseconds (SPEC §5.1). Wall-clock time is
/// never used for frame timing.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct MonoNs(pub u64);

/// SMPTE ST 12-1 time address carried from the input (SPEC §6.4). Passed
/// through and logged; never used as frame identity, because it may be
/// absent, repeated or discontinuous.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Timecode {
    pub hours: u8,
    pub minutes: u8,
    pub seconds: u8,
    pub frames: u8,
    pub drop_frame: bool,
}

/// Default fixed input-to-output latency in frames (SPEC §5.2).
pub const DEFAULT_LATENCY_FRAMES: u32 = 4;

/// Hard upper bound on input-to-output latency in frames (brief §6).
pub const MAX_LATENCY_FRAMES: u32 = 5;

/// Lower bound: one frame to receive, one to process, one of output device
/// lead (SPEC §5.2).
pub const MIN_LATENCY_FRAMES: u32 = 3;

/// The fixed input-to-output latency of a channel, chosen at start-up and
/// never changed while the channel runs (SPEC §5.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct OutputLatency {
    frames: u32,
}

impl OutputLatency {
    /// `None` outside `MIN_LATENCY_FRAMES..=MAX_LATENCY_FRAMES`.
    pub const fn new(frames: u32) -> Option<Self> {
        if frames >= MIN_LATENCY_FRAMES && frames <= MAX_LATENCY_FRAMES {
            Some(Self { frames })
        } else {
            None
        }
    }

    pub const fn frames(self) -> u32 {
        self.frames
    }
}

/// A stage of the per-frame pipeline that has a deadline (SPEC §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Stage {
    /// Video core: frame received from the device and published to the frame
    /// ring.
    CapturePublish,
    /// Analysis: frame uploaded and downscaled for detection.
    AnalysisUpload,
    /// Analysis: marking detection.
    Detect,
    /// Analysis: camera solve and line identity.
    Solve,
    /// Analysis: temporal filter updated and pose estimate published.
    PosePublish,
    /// Render: frame uploaded at full resolution (runs alongside analysis).
    RenderUpload,
    /// Render: last moment to wait for this frame's measured pose; after it
    /// the render uses the predicted pose (brief §2.2).
    PoseWait,
    /// Render: matte, scene, verifier and layer drawn.
    RenderLayer,
    /// Render: layer tiles read back and published to the layer ring.
    LayerPublish,
    /// Video core: last moment a layer is accepted for this frame; after it
    /// the frame goes out clean.
    LayerDeadline,
    /// Video core: layer mixed into the delayed frame.
    Mix,
    /// Video core: frame handed to the output device.
    OutputHandoff,
}

/// One row of the time budget: the latest time a stage may finish,
/// in microseconds after the frame was completely received (SPEC §5.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StageDeadline {
    pub stage: Stage,
    pub deadline_us: u32,
}

/// The per-stage deadlines for 59.94 Hz at the default latency, in
/// microseconds after capture completes (SPEC §5.3). These are design
/// budgets, not measurements: every value is unmeasured on the target until
/// card M4-06 reports it.
pub const STAGE_DEADLINES_US: [StageDeadline; 12] = [
    StageDeadline {
        stage: Stage::CapturePublish,
        deadline_us: 1_000,
    },
    StageDeadline {
        stage: Stage::AnalysisUpload,
        deadline_us: 2_500,
    },
    StageDeadline {
        stage: Stage::Detect,
        deadline_us: 9_500,
    },
    StageDeadline {
        stage: Stage::Solve,
        deadline_us: 12_500,
    },
    StageDeadline {
        stage: Stage::PosePublish,
        deadline_us: 13_000,
    },
    StageDeadline {
        stage: Stage::RenderUpload,
        deadline_us: 2_500,
    },
    StageDeadline {
        stage: Stage::PoseWait,
        deadline_us: 13_500,
    },
    StageDeadline {
        stage: Stage::RenderLayer,
        deadline_us: 17_500,
    },
    StageDeadline {
        stage: Stage::LayerPublish,
        deadline_us: 19_000,
    },
    StageDeadline {
        stage: Stage::LayerDeadline,
        deadline_us: 20_000,
    },
    StageDeadline {
        stage: Stage::Mix,
        deadline_us: 22_000,
    },
    StageDeadline {
        stage: Stage::OutputHandoff,
        deadline_us: 24_000,
    },
];

/// Output device lead assumed by the budget: the device must hold a frame
/// this many frames before it starts to leave the connector (SPEC §5.2).
/// Measured per SDI device in card M4-09; if it is 2, the channel runs at the
/// 5-frame latency instead.
pub const ASSUMED_DEVICE_LEAD_FRAMES: u32 = 1;

#[cfg(test)]
mod tests {
    use super::*;

    fn deadline(s: Stage) -> u32 {
        STAGE_DEADLINES_US
            .iter()
            .find(|d| d.stage == s)
            .map(|d| d.deadline_us)
            .unwrap_or(u32::MAX)
    }

    #[test]
    fn frame_period_at_59_94_is_16_683_ms() {
        let (n, d) = FrameRate::P59_94.period_ns_ratio();
        assert_eq!((n, d), (1_001_000_000_000, 60_000));
        assert_eq!(n / d, 16_683_333);
    }

    #[test]
    fn latency_bounds_match_the_brief() {
        assert_eq!(MAX_LATENCY_FRAMES, 5);
        assert!(OutputLatency::new(DEFAULT_LATENCY_FRAMES).is_some());
        assert!(OutputLatency::new(MAX_LATENCY_FRAMES).is_some());
        assert!(OutputLatency::new(MAX_LATENCY_FRAMES + 1).is_none());
        assert!(OutputLatency::new(MIN_LATENCY_FRAMES - 1).is_none());
    }

    #[test]
    fn every_stage_has_exactly_one_deadline() {
        let all = [
            Stage::CapturePublish,
            Stage::AnalysisUpload,
            Stage::Detect,
            Stage::Solve,
            Stage::PosePublish,
            Stage::RenderUpload,
            Stage::PoseWait,
            Stage::RenderLayer,
            Stage::LayerPublish,
            Stage::LayerDeadline,
            Stage::Mix,
            Stage::OutputHandoff,
        ];
        for s in all {
            let n = STAGE_DEADLINES_US.iter().filter(|d| d.stage == s).count();
            assert_eq!(n, 1, "{s:?}");
        }
    }

    #[test]
    fn budget_chains_are_ordered_and_fit_the_window() {
        // Analysis chain, render chain and video-core chain each run in order.
        let analysis = [
            Stage::CapturePublish,
            Stage::AnalysisUpload,
            Stage::Detect,
            Stage::Solve,
            Stage::PosePublish,
        ];
        let render = [
            Stage::CapturePublish,
            Stage::RenderUpload,
            Stage::PoseWait,
            Stage::RenderLayer,
            Stage::LayerPublish,
            Stage::LayerDeadline,
            Stage::Mix,
            Stage::OutputHandoff,
        ];
        for chain in [&analysis[..], &render[..]] {
            for w in chain.windows(2) {
                assert!(deadline(w[0]) < deadline(w[1]), "{:?} -> {:?}", w[0], w[1]);
            }
        }
        // The measured pose must be published before the render stops
        // waiting for it.
        assert!(deadline(Stage::PosePublish) < deadline(Stage::PoseWait));

        // Host window at the default latency: latency minus one frame to
        // receive minus the device lead (SPEC §5.2).
        let (n, d) = FrameRate::P59_94.period_ns_ratio();
        let frames = u64::from(DEFAULT_LATENCY_FRAMES - 1 - ASSUMED_DEVICE_LEAD_FRAMES);
        let window_us = frames * n / d / 1_000;
        assert_eq!(window_us, 33_366);
        assert!(u64::from(deadline(Stage::OutputHandoff)) < window_us);
        // At least 8 ms of margin is kept unallocated (SPEC §5.3).
        assert!(window_us - u64::from(deadline(Stage::OutputHandoff)) >= 8_000);
    }
}
