//! The render's "degraded" state (SPEC §5.4, §15 row R2): after three late
//! frames within one second the render keeps graphics off for one second,
//! then re-shows them through the normal gate pre-roll and fade-in.
//!
//! Times are the frames' capture stamps (`MonoNs`, the video core's clock),
//! so the window follows the input, not the render's own pace. A late frame
//! is one whose layer missed the layer deadline (`SKIPPED_LATE` or
//! `COMMITTED_LATE`); read misses and GPU failures are not "render late" and
//! do not count.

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
}

impl Degraded {
    /// Whether the frame captured at `t` falls in a degraded hold (graphics
    /// off, nothing published).
    pub fn holds(&self, t: u64) -> bool {
        self.until.is_some_and(|u| t < u)
    }

    /// Records a late frame captured at `t`. Returns `true` when this miss
    /// enters degraded (the caller turns graphics off from the next frame
    /// on). Misses inside a hold are not counted; entering clears the
    /// count, so the next entry needs three fresh misses.
    pub fn miss(&mut self, t: u64) -> bool {
        if self.holds(t) {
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

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn three_misses_within_one_second_enter_for_one_second() {
        let mut d = Degraded::default();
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

    #[test]
    fn misses_spread_over_more_than_one_second_never_enter() {
        let mut d = Degraded::default();
        // One miss every 500 ms: any three span a full second.
        for k in 0..20u64 {
            assert!(!d.miss(k * 500 * MS), "miss {k}");
        }
        // Exactly one second between the first and third: outside.
        let mut e = Degraded::default();
        assert!(!e.miss(0));
        assert!(!e.miss(500 * MS));
        assert!(!e.miss(WINDOW_NS));
        assert_eq!((d.entries, e.entries), (0, 0));
        assert!(!e.holds(WINDOW_NS + 1));
    }
}
