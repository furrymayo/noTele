//! The render's "degraded" state (SPEC §5.4, §15 row R2): after three late
//! frames within one second the render keeps graphics off for one second,
//! then re-shows them through the normal gate pre-roll and fade-in.
//!
//! Times are the frames' capture stamps (`MonoNs`, the video core's clock),
//! so the window follows the input, not the render's own pace. A miss is a
//! frame that has no layer at its deadline because the render was late:
//! its layer missed the deadline (`SKIPPED_LATE` or `COMMITTED_LATE`), or
//! the render never took it because it was still busy with an earlier frame
//! or stalled ([`Gaps`], review r2 F6). A frame the render took but could
//! not read, and a GPU failure, are not counted.
//!
//! Misses before the render's first frame committed by its deadline do not
//! count (D-068 k): a new render misses its first two or three frames (its
//! first use of the GPU pipeline; measured on the first-use workstation),
//! and holding graphics off a second for that delayed every restart's
//! graphics from 0.8–1.1 s to 1.8–2.3 s. Those frames still go out clean and
//! are still counted everywhere else (late, not taken, the records, the
//! health report); only the entry decision ignores them.

/// Late frames within [`WINDOW_NS`] that enter degraded.
pub const MISSES: usize = 3;
/// The window the misses must fall in (SPEC §5.4: one second).
pub const WINDOW_NS: u64 = 1_000_000_000;
/// How long graphics stay off once degraded (SPEC §5.4: one second).
pub const HOLD_NS: u64 = 1_000_000_000;

/// The degraded state machine (pure; [`super::run`] drives it).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Degraded {
    /// Capture stamps of the most recent late frames (at most `MISSES`).
    misses: Vec<u64>,
    /// Degraded until this capture stamp (exclusive), if entered.
    until: Option<u64>,
    /// Times degraded was entered.
    pub entries: u64,
    /// The render has committed a frame by its deadline in this run; until
    /// then misses are not counted (D-068 k).
    armed: bool,
}

impl Degraded {
    /// Whether the frame captured at `t` falls in a degraded hold (graphics
    /// off, nothing published).
    pub fn holds(&self, t: u64) -> bool {
        self.until.is_some_and(|u| t < u)
    }

    /// The render committed a frame by its deadline: from now on misses
    /// count (D-068 k). Later calls change nothing.
    pub fn committed(&mut self) {
        self.armed = true;
    }

    /// Records a late frame captured at `t`. Returns `true` when this miss
    /// enters degraded (the caller turns graphics off from the next frame
    /// on). Misses inside a hold, and before the first commit
    /// ([`Degraded::committed`]), are not counted; entering clears the count,
    /// so the next entry needs three fresh misses.
    pub fn miss(&mut self, t: u64) -> bool {
        if !self.armed || self.holds(t) {
            return false;
        }
        self.misses
            .retain(|&m| t.saturating_sub(m) < WINDOW_NS && m <= t);
        self.misses.push(t);
        if self.misses.len() >= MISSES {
            self.misses.clear();
            self.until = Some(t.saturating_add(HOLD_NS));
            self.entries += 1;
            return true;
        }
        false
    }
}

/// Cap on the not-taken runs kept while no frame stamp is known (only read
/// misses between stalls keep runs pending); past it the newest runs merge,
/// which counts the frames between them as misses too (the safe side:
/// graphics off sooner).
const PENDING_RUNS: usize = 16;

/// Frames the render never took (SPEC §5.4: the core sent them clean at
/// their deadline, so each is a miss), stamped at their capture time.
///
/// The frame ring keeps only the last few frames, so a long stall cannot
/// read the skipped frames' stamps back. They are interpolated between the
/// last stamped frame the render took and the next one, which for a
/// constant-rate input (the core stamps every frame on its own clock) is
/// each frame's capture time. Without an earlier stamp (the first frames of
/// a run) they all count at the next frame's stamp: the same window, so the
/// safe side.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Gaps {
    /// Inclusive frame runs not taken and not yet counted.
    pending: Vec<(u64, u64)>,
    /// The last frame taken with a known capture stamp.
    stamped: Option<(u64, u64)>,
}

impl Gaps {
    /// Frames `first..=last` were never taken.
    pub fn not_taken(&mut self, first: u64, last: u64) {
        if first > last {
            return;
        }
        if self.pending.len() >= PENDING_RUNS
            && let Some(run) = self.pending.last_mut()
        {
            run.1 = last;
            return;
        }
        self.pending.push((first, last));
    }

    /// Frame `frame` was taken and read, captured at `at`: reports every
    /// pending not-taken frame to `miss` as `(frame, capture stamp)`, in
    /// frame order, then remembers this stamp.
    pub fn stamped(&mut self, frame: u64, at: u64, mut miss: impl FnMut(u64, u64)) {
        let from = self.stamped.filter(|&(p, tp)| p < frame && tp <= at);
        for &(first, last) in &self.pending {
            for k in first..=last.min(frame.saturating_sub(1)) {
                let t = match from {
                    Some((p, tp)) if k > p => {
                        let span = u128::from(at - tp) * u128::from(k - p) / u128::from(frame - p);
                        tp + span as u64
                    }
                    _ => at,
                };
                miss(k, t);
            }
        }
        self.pending.clear();
        self.stamped = Some((frame, at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;
    const PERIOD: u64 = 16_683_350;

    fn misses(g: &mut Gaps, frame: u64, at: u64) -> Vec<(u64, u64)> {
        let mut v = Vec::new();
        g.stamped(frame, at, |k, t| v.push((k, t)));
        v
    }

    #[test]
    fn not_taken_frames_are_stamped_at_their_capture_time() {
        let mut g = Gaps::default();
        let t0 = 7_000 * MS;
        assert!(misses(&mut g, 10, t0).is_empty());
        g.not_taken(11, 13);
        let v = misses(&mut g, 14, t0 + 4 * PERIOD);
        assert_eq!(
            v,
            vec![
                (11, t0 + PERIOD),
                (12, t0 + 2 * PERIOD),
                (13, t0 + 3 * PERIOD)
            ]
        );
        // Counted once.
        assert!(misses(&mut g, 15, t0 + 5 * PERIOD).is_empty());
    }

    #[test]
    fn runs_kept_across_a_read_miss_are_stamped_from_the_last_known_frame() {
        let mut g = Gaps::default();
        assert!(misses(&mut g, 0, 0).is_empty());
        g.not_taken(1, 2);
        // Frame 3 taken but not read: no stamp; frame 4 not taken.
        g.not_taken(4, 4);
        let v = misses(&mut g, 5, 5 * PERIOD);
        assert_eq!(v, vec![(1, PERIOD), (2, 2 * PERIOD), (4, 4 * PERIOD)]);
    }

    #[test]
    fn without_an_earlier_stamp_they_count_at_the_next_frame() {
        let mut g = Gaps::default();
        g.not_taken(0, 2);
        assert_eq!(
            misses(&mut g, 3, 50 * MS),
            vec![(0, 50 * MS), (1, 50 * MS), (2, 50 * MS)]
        );
    }

    #[test]
    fn a_long_stall_degrades_and_holds_the_frame_taken_after_it() {
        // Three seconds without a frame taken at 59.94 Hz.
        let mut g = Gaps::default();
        let mut d = Degraded::default();
        d.committed();
        let t0 = 3_000 * MS;
        assert!(misses(&mut g, 124, t0).is_empty());
        g.not_taken(125, 303);
        let next = t0 + 180 * PERIOD;
        for (_, t) in misses(&mut g, 304, next) {
            d.miss(t);
        }
        assert!(d.entries >= 1);
        assert!(d.holds(next), "graphics come straight back after a stall");
    }

    #[test]
    fn pending_runs_merge_past_the_cap() {
        let mut g = Gaps::default();
        for k in 0..(PENDING_RUNS as u64 + 4) {
            g.not_taken(3 * k + 1, 3 * k + 1);
        }
        assert_eq!(g.pending.len(), PENDING_RUNS);
        assert_eq!(g.pending.last(), Some(&(46, 58)));
    }

    #[test]
    fn three_misses_within_one_second_enter_for_one_second() {
        let mut d = Degraded::default();
        d.committed();
        let t0 = 5_000 * MS;
        assert!(!d.miss(t0));
        assert!(!d.miss(t0 + 400 * MS));
        assert!(!d.holds(t0 + 500 * MS));
        // The third miss 999 ms after the first: within the window.
        assert!(d.miss(t0 + 999 * MS));
        assert_eq!(d.entries, 1);
        let entry = t0 + 999 * MS;
        assert!(d.holds(entry + 1));
        assert!(d.holds(entry + HOLD_NS - 1));
        assert!(!d.holds(entry + HOLD_NS));
        // Misses inside the hold do not count toward the next entry.
        assert!(!d.miss(entry + 100 * MS));
        assert!(!d.miss(entry + 200 * MS));
        assert!(!d.miss(entry + 300 * MS));
        assert_eq!(d.entries, 1);
        // After the hold: three fresh misses are needed again.
        let after = entry + HOLD_NS;
        assert!(!d.miss(after));
        assert!(!d.miss(after + MS));
        assert!(d.miss(after + 2 * MS));
        assert_eq!(d.entries, 2);
    }

    /// D-068 k: a new render's own start-up misses (before its first frame
    /// committed by its deadline) never enter degraded; from the first commit
    /// on, R2 is unchanged, and misses from before it do not carry over.
    #[test]
    fn misses_before_the_first_commit_never_enter() {
        let mut d = Degraded::default();
        let t0 = 2_000 * MS;
        // A new render's first frames, all late: three within a second.
        for k in 0..3u64 {
            assert!(!d.miss(t0 + k * PERIOD), "start-up miss {k}");
        }
        assert_eq!(d.entries, 0, "start-up misses entered degraded");
        assert!(
            !d.holds(t0 + 3 * PERIOD),
            "start-up misses hold graphics off"
        );
        // Two more before the first commit: still not counted.
        assert!(!d.miss(t0 + 4 * PERIOD));
        assert!(!d.miss(t0 + 5 * PERIOD));
        d.committed();
        // One miss after the commit: the earlier ones do not carry over.
        assert!(!d.miss(t0 + 7 * PERIOD));
        assert!(!d.miss(t0 + 8 * PERIOD));
        assert_eq!(d.entries, 0);
        // The third miss after the commit, within a second: R2 as before.
        assert!(d.miss(t0 + 9 * PERIOD));
        assert_eq!(d.entries, 1);
        assert!(d.holds(t0 + 9 * PERIOD + HOLD_NS - 1));
        assert!(!d.holds(t0 + 9 * PERIOD + HOLD_NS));
        // Later commits change nothing.
        d.committed();
        let after = t0 + 9 * PERIOD + HOLD_NS;
        assert!(!d.miss(after));
        assert!(!d.miss(after + MS));
        assert!(d.miss(after + 2 * MS));
        assert_eq!(d.entries, 2);
    }

    #[test]
    fn misses_spread_over_more_than_one_second_never_enter() {
        let mut d = Degraded::default();
        d.committed();
        // One miss every 500 ms: any three span a full second.
        for k in 0..20u64 {
            assert!(!d.miss(k * 500 * MS), "miss {k}");
        }
        // Exactly one second between the first and third: outside.
        let mut e = Degraded::default();
        e.committed();
        assert!(!e.miss(0));
        assert!(!e.miss(500 * MS));
        assert!(!e.miss(WINDOW_NS));
        assert_eq!((d.entries, e.entries), (0, 0));
        assert!(!e.holds(WINDOW_NS + 1));
    }
}
