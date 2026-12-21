//! Per-frame timing records of the render process (SPEC §17.1): every frame
//! the render takes stamps the render's stages of SPEC §5.3 with `MonoNs`,
//! and a run's report gives mean, p95, p99 and max per stage and the count
//! of frames over each stage's budget.

use std::fmt::Write as _;

use notele_core::time::{STAGE_DEADLINES_US, Stage};

/// The render's stages of SPEC §5.3, in order.
pub const RENDER_STAGES: [Stage; 4] = [
    Stage::RenderUpload,
    Stage::PoseWait,
    Stage::RenderLayer,
    Stage::LayerPublish,
];

/// What happened to one frame's layer.
pub mod outcome {
    /// The layer was committed before the layer deadline.
    pub const COMMITTED: u8 = 0;
    /// The layer was committed, but the commit returned after the layer
    /// deadline: the video core rejects it and the frame goes out clean.
    pub const COMMITTED_LATE: u8 = 1;
    /// The layer was ready after the layer deadline and was not published.
    pub const SKIPPED_LATE: u8 = 2;
    /// The frame could not be read from the frame ring (overwritten, torn).
    pub const READ_MISS: u8 = 3;
    /// The GPU work failed; nothing was published (the frame goes out clean).
    pub const FAILED: u8 = 4;
    /// The render was degraded (SPEC §5.4, R2): graphics off, nothing
    /// rendered or published (the frame goes out clean).
    pub const DEGRADED: u8 = 5;
    pub const COUNT: usize = 6;

    pub fn name(code: u8) -> &'static str {
        match code {
            COMMITTED => "committed",
            COMMITTED_LATE => "committed_late",
            SKIPPED_LATE => "skipped_late",
            READ_MISS => "read_miss",
            FAILED => "failed",
            DEGRADED => "degraded",
            _ => "unknown",
        }
    }
}

/// One frame's record. Stamps are `MonoNs` values; `0` means the stage did
/// not run for this frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameRecord {
    pub frame: u64,
    /// When the video core finished receiving the frame (deadlines count
    /// from here, SPEC §5.3).
    pub captured_at: u64,
    /// The frame was read and uploaded, and its matte keyed.
    pub upload_done: u64,
    /// The pose was available (fixed pose: at once).
    pub pose_done: u64,
    /// Gate, scene and layer drawn and read back.
    pub layer_done: u64,
    /// The layer committed to the layer ring.
    pub publish_done: u64,
    /// The scripted delay added before publishing (T-LAYER), ns.
    pub injected_delay_ns: u64,
    pub outcome: u8,
    /// Active tiles of the layer.
    pub tiles: u32,
    /// Graphics drawn with a non-zero gain.
    pub drawn: u32,
    /// Graphics the gate would show but whose image fill was not loaded yet
    /// (left undrawn, SPEC §9.4).
    pub image_waits: u32,
    /// Sub-stage split of the render's work (ns): ring read and luma,
    /// picture upload, matte (keyer and read-back, or the supplied matte),
    /// gate (stillness, verifier, every graphic's step), draw (graphics,
    /// layer build and read-back). `0` for a stage that did not run.
    pub read_ns: u64,
    pub upload_ns: u64,
    pub matte_ns: u64,
    pub gate_ns: u64,
    pub draw_ns: u64,
    /// When the render took the frame from the ring (every outcome): the
    /// gap to the previous frame's end is the render's stall.
    pub taken_at: u64,
}

/// A record's value of one sub-stage.
pub type SubstageOf = fn(&FrameRecord) -> u64;

/// The render's sub-stages, in order, with each record's value.
pub const SUBSTAGES: [(&str, SubstageOf); 5] = [
    ("read", |r| r.read_ns),
    ("upload", |r| r.upload_ns),
    ("matte", |r| r.matte_ns),
    ("gate", |r| r.gate_ns),
    ("draw", |r| r.draw_ns),
];

/// One sub-stage over a run (frames where it ran).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SubstageStats {
    pub name: &'static str,
    pub frames: usize,
    pub min_us: f64,
    pub p50_us: f64,
    pub p99_us: f64,
    pub max_us: f64,
}

/// Per-sub-stage statistics of `records`, so an overrun of the render's
/// budget can be attributed (upload, matte, gate or draw).
pub fn substages(records: &[FrameRecord]) -> Vec<SubstageStats> {
    SUBSTAGES
        .iter()
        .map(|&(name, get)| {
            let mut v: Vec<f64> = records
                .iter()
                .map(get)
                .filter(|&ns| ns > 0)
                .map(|ns| ns as f64 / 1e3)
                .collect();
            v.sort_by(f64::total_cmp);
            SubstageStats {
                name,
                frames: v.len(),
                min_us: v.first().copied().unwrap_or(f64::NAN),
                p50_us: percentile(&v, 50.0),
                p99_us: percentile(&v, 99.0),
                max_us: v.last().copied().unwrap_or(f64::NAN),
            }
        })
        .collect()
}

/// A text table of `stats`.
pub fn substage_table(stats: &[SubstageStats]) -> String {
    let mut s = String::from("substage  frames    min_us    p50_us    p99_us    max_us\n");
    for st in stats {
        let _ = writeln!(
            s,
            "{:<8} {:>7} {:>9.0} {:>9.0} {:>9.0} {:>9.0}",
            st.name, st.frames, st.min_us, st.p50_us, st.p99_us, st.max_us
        );
    }
    s
}

impl FrameRecord {
    /// The stamp of `stage`, `0` if it did not run.
    pub fn stamp(&self, stage: Stage) -> u64 {
        match stage {
            Stage::RenderUpload => self.upload_done,
            Stage::PoseWait => self.pose_done,
            Stage::RenderLayer => self.layer_done,
            Stage::LayerPublish => self.publish_done,
            _ => 0,
        }
    }

    /// Microseconds from capture to `stage`, `None` if it did not run.
    pub fn after_capture_us(&self, stage: Stage) -> Option<f64> {
        let s = self.stamp(stage);
        (s != 0 && s >= self.captured_at).then(|| (s - self.captured_at) as f64 / 1e3)
    }

    pub const CSV_HEADER: &'static str = "frame,captured_at,render_upload,pose_wait,render_layer,layer_publish,injected_delay_ns,outcome,tiles,drawn,image_waits,read_ns,upload_ns,matte_ns,gate_ns,draw_ns,taken_at";

    pub fn csv(&self) -> String {
        format!(
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.frame,
            self.captured_at,
            self.upload_done,
            self.pose_done,
            self.layer_done,
            self.publish_done,
            self.injected_delay_ns,
            outcome::name(self.outcome),
            self.tiles,
            self.drawn,
            self.image_waits,
            self.read_ns,
            self.upload_ns,
            self.matte_ns,
            self.gate_ns,
            self.draw_ns,
            self.taken_at
        )
    }
}

/// The budget of `stage` in microseconds after capture (SPEC §5.3).
pub fn budget_us(stage: Stage) -> Option<u32> {
    STAGE_DEADLINES_US
        .iter()
        .find(|d| d.stage == stage)
        .map(|d| d.deadline_us)
}

/// One stage over a run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StageStats {
    pub stage: Stage,
    pub frames: usize,
    pub mean_us: f64,
    pub p95_us: f64,
    pub p99_us: f64,
    pub max_us: f64,
    pub budget_us: u32,
    pub over_budget: usize,
}

/// The nearest-rank percentile of sorted `v` (`p` in `0..=100`).
fn percentile(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    let rank = ((p / 100.0) * sorted.len() as f64).ceil() as usize;
    sorted[rank.clamp(1, sorted.len()) - 1]
}

/// Per-stage statistics of `records` (stages that never ran have
/// `frames == 0` and NaN values).
pub fn summarize(records: &[FrameRecord]) -> Vec<StageStats> {
    RENDER_STAGES
        .iter()
        .map(|&stage| {
            let mut v: Vec<f64> = records
                .iter()
                .filter_map(|r| r.after_capture_us(stage))
                .collect();
            v.sort_by(f64::total_cmp);
            let budget = budget_us(stage).unwrap_or(0);
            StageStats {
                stage,
                frames: v.len(),
                mean_us: if v.is_empty() {
                    f64::NAN
                } else {
                    v.iter().sum::<f64>() / v.len() as f64
                },
                p95_us: percentile(&v, 95.0),
                p99_us: percentile(&v, 99.0),
                max_us: v.last().copied().unwrap_or(f64::NAN),
                budget_us: budget,
                over_budget: v.iter().filter(|&&u| u > f64::from(budget)).count(),
            }
        })
        .collect()
}

/// Frames per outcome.
pub fn outcomes(records: &[FrameRecord]) -> [usize; outcome::COUNT] {
    let mut n = [0usize; outcome::COUNT];
    for r in records {
        if let Some(c) = n.get_mut(r.outcome as usize) {
            *c += 1;
        }
    }
    n
}

/// A text table of `stats`.
pub fn table(stats: &[StageStats]) -> String {
    let mut s = String::from(
        "stage           frames   mean_us    p95_us    p99_us    max_us  budget_us  over\n",
    );
    for st in stats {
        let _ = writeln!(
            s,
            "{:<15} {:>6} {:>9.0} {:>9.0} {:>9.0} {:>9.0} {:>10} {:>5}",
            format!("{:?}", st.stage),
            st.frames,
            st.mean_us,
            st.p95_us,
            st.p99_us,
            st.max_us,
            st.budget_us,
            st.over_budget
        );
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(frame: u64, upload: u64, layer: u64, publish: u64) -> FrameRecord {
        let c = 1_000_000_000 + frame * 16_683_350;
        FrameRecord {
            frame,
            captured_at: c,
            upload_done: c + upload * 1_000,
            pose_done: c + upload * 1_000,
            layer_done: c + layer * 1_000,
            publish_done: if publish == 0 { 0 } else { c + publish * 1_000 },
            outcome: if publish == 0 {
                outcome::SKIPPED_LATE
            } else {
                outcome::COMMITTED
            },
            ..FrameRecord::default()
        }
    }

    #[test]
    fn stage_statistics_and_over_budget_counts() {
        let mut r: Vec<FrameRecord> = (0..99).map(|n| rec(n, 2_000, 9_000, 10_000)).collect();
        // One slow frame: upload over its 2.5 ms budget, layer over 17.5 ms,
        // not published.
        r.push(rec(99, 3_000, 25_000, 0));
        let s = summarize(&r);
        assert_eq!(s.len(), 4);
        let up = s[0];
        assert_eq!(up.stage, Stage::RenderUpload);
        assert_eq!(up.frames, 100);
        assert_eq!(up.budget_us, 2_500);
        assert_eq!(up.over_budget, 1);
        assert_eq!(up.max_us, 3_000.0);
        assert_eq!(up.p99_us, 2_000.0);
        assert!((up.mean_us - 2_010.0).abs() < 1e-9);
        let layer = s[2];
        assert_eq!(layer.over_budget, 1);
        assert_eq!(layer.max_us, 25_000.0);
        let publish = s[3];
        assert_eq!(publish.frames, 99, "the skipped frame has no publish stamp");
        assert_eq!(publish.over_budget, 0);
        let o = outcomes(&r);
        assert_eq!(o[outcome::COMMITTED as usize], 99);
        assert_eq!(o[outcome::SKIPPED_LATE as usize], 1);
        assert!(table(&s).contains("RenderLayer"));
        assert_eq!(
            r[0].csv().split(',').count(),
            FrameRecord::CSV_HEADER.split(',').count()
        );
    }

    #[test]
    fn substage_split_skips_stages_that_did_not_run() {
        let r: Vec<FrameRecord> = (1..=100u64)
            .map(|k| FrameRecord {
                read_ns: k * 1_000,
                upload_ns: 2_000,
                gate_ns: if k % 2 == 0 { 5_000 } else { 0 },
                ..FrameRecord::default()
            })
            .collect();
        let s = substages(&r);
        assert_eq!(s.len(), 5);
        assert_eq!((s[0].name, s[0].frames), ("read", 100));
        assert_eq!((s[0].min_us, s[0].p50_us, s[0].max_us), (1.0, 50.0, 100.0));
        assert_eq!(s[1].p99_us, 2.0);
        assert_eq!(s[2].frames, 0, "matte never ran");
        assert!(s[2].p50_us.is_nan());
        assert_eq!(s[3].frames, 50);
        assert!(substage_table(&s).contains("gate"));
    }

    #[test]
    fn percentile_is_nearest_rank() {
        let v: Vec<f64> = (1..=100).map(f64::from).collect();
        assert_eq!(percentile(&v, 95.0), 95.0);
        assert_eq!(percentile(&v, 99.0), 99.0);
        assert_eq!(percentile(&v, 100.0), 100.0);
        assert!(percentile(&[], 50.0).is_nan());
    }
}
