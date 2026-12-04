//! The host output clock (SPEC §5.1): tick `k` is at `t0 + k * num / den`
//! nanoseconds, computed in `u128` integer math from the exact frame period
//! (`FrameRate::period_ns_ratio`), never accumulated, so there is no drift.
//! [`sleep_until`] sleeps coarsely (one `nanosleep`; chunked on macOS only,
//! see `SLEEP_CHUNK_NS`) and then spins the last [`SPIN_NS`] nanoseconds,
//! so a tick is never woken late by the sleeper's granularity.

use notele_core::time::{FrameRate, MonoNs, STAGE_DEADLINES_US, Stage};
use notele_ipc::now;

/// Nanoseconds [`sleep_until`] spins instead of sleeping.
pub const SPIN_NS: u64 = 500_000;

/// The budget of `stage` in nanoseconds after capture completes
/// (SPEC §5.3, `STAGE_DEADLINES_US`); 0 for a stage without a row.
pub fn stage_deadline_ns(stage: Stage) -> u64 {
    STAGE_DEADLINES_US
        .iter()
        .find(|d| d.stage == stage)
        .map_or(0, |d| u64::from(d.deadline_us) * 1_000)
}

/// The layer deadline: the last moment a layer is accepted for a frame.
pub fn layer_deadline(captured_at: MonoNs) -> MonoNs {
    MonoNs(
        captured_at
            .0
            .saturating_add(stage_deadline_ns(Stage::LayerDeadline)),
    )
}

/// The output clock of one run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HostClock {
    t0: MonoNs,
    num: u64,
    den: u64,
}

impl HostClock {
    /// A clock whose tick 0 is at `t0` with the period of `rate`.
    pub fn new(t0: MonoNs, rate: FrameRate) -> HostClock {
        let (num, den) = rate.period_ns_ratio();
        HostClock {
            t0,
            num,
            den: den.max(1),
        }
    }

    pub fn t0(&self) -> MonoNs {
        self.t0
    }

    /// The exact period as a ratio of nanoseconds, `(num, den)`.
    pub fn period_ratio(&self) -> (u64, u64) {
        (self.num, self.den)
    }

    /// The period rounded down to whole nanoseconds (for timeouts).
    pub fn period_ns(&self) -> u64 {
        self.num / self.den
    }

    /// Time of tick `k`: `t0 + floor(k * num / den)`.
    pub fn tick_time(&self, k: u64) -> MonoNs {
        let off = (u128::from(k) * u128::from(self.num)) / u128::from(self.den);
        let off = u64::try_from(off).unwrap_or(u64::MAX);
        MonoNs(self.t0.0.saturating_add(off))
    }

    /// The last tick at or before `t` (0 before `t0`).
    pub fn tick_at(&self, t: MonoNs) -> u64 {
        let Some(since) = t.0.checked_sub(self.t0.0) else {
            return 0;
        };
        // tick_time(k) = floor(k*num/den) <= since  <=>  k*num < (since+1)*den
        // <=> k <= ceil((since+1)*den/num) - 1.
        let num = u128::from(self.num.max(1));
        let k = ((u128::from(since) + 1) * u128::from(self.den)).div_ceil(num) - 1;
        u64::try_from(k).unwrap_or(u64::MAX)
    }
}

/// Longest single `std::thread::sleep` inside [`sleep_until`] on macOS. A
/// sleep is taken in chunks of at most this there because a non-privileged
/// thread's `nanosleep` overshoots in proportion to its length on a loaded
/// macOS host (measured: a 16 ms sleep woke 15 ms late at the median and
/// 70 ms late at worst; 250 µs chunks woke within 0.5 ms at p90). Other
/// targets sleep once: Linux `nanosleep` wakes within well under 100 µs, and
/// 60 or more wake-ups per frame per real-time thread would be needless
/// load there.
#[cfg(target_os = "macos")]
pub const SLEEP_CHUNK_NS: u64 = 250_000;

/// The length of the next sleep for `remaining` nanoseconds: one chunk on
/// macOS, the whole remainder elsewhere (see [`SLEEP_CHUNK_NS`] on macOS).
#[cfg(target_os = "macos")]
fn sleep_slice(remaining: u64) -> u64 {
    remaining.min(SLEEP_CHUNK_NS)
}
#[cfg(not(target_os = "macos"))]
fn sleep_slice(remaining: u64) -> u64 {
    remaining
}

/// Sleeps until `t`: `std::thread::sleep` for what remains beyond `spin_ns`
/// (one sleep; in chunks on macOS only, see [`sleep_slice`]), then spins
/// (`std::hint::spin_loop`) until `now() >= t`. Returns at once if `t` has
/// passed. Nothing here allocates or locks (SPEC §3.4).
pub fn sleep_until(t: MonoNs, spin_ns: u64) {
    loop {
        let n = now();
        if n.0.saturating_add(spin_ns) >= t.0 {
            break;
        }
        let remaining = t.0 - n.0 - spin_ns;
        std::thread::sleep(std::time::Duration::from_nanos(sleep_slice(remaining)));
    }
    while now().0 < t.0 {
        std::hint::spin_loop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tick_time_is_exact_with_no_drift() {
        let c = HostClock::new(MonoNs(1_000_000_000), FrameRate::P59_94);
        assert_eq!(c.period_ratio(), (1_001_000_000_000, 60_000));
        assert_eq!(c.period_ns(), 16_683_333);
        assert_eq!(c.tick_time(0), MonoNs(1_000_000_000));
        // floor(1001e9 / 60000) = 16_683_333
        assert_eq!(c.tick_time(1), MonoNs(1_000_000_000 + 16_683_333));
        // 60000 ticks are exactly 1001 seconds.
        assert_eq!(
            c.tick_time(60_000),
            MonoNs(1_000_000_000 + 1_001_000_000_000)
        );
        // 1e9 ticks: 1e9 * 1001e9 / 60000 = 16_683_333_333_333_333.33.. ns
        assert_eq!(
            c.tick_time(1_000_000_000),
            MonoNs(1_000_000_000 + 16_683_333_333_333_333)
        );
        // Accumulating the floored period would drift by a third of a
        // nanosecond per tick; the exact clock does not.
        let acc = 60_000u64 * 16_683_333;
        assert_eq!(c.tick_time(60_000).0 - c.t0().0 - acc, 20_000);
        // tick_at inverts tick_time.
        for k in [0u64, 1, 2, 59, 60_000, 123_456_789] {
            assert_eq!(c.tick_at(c.tick_time(k)), k);
            assert_eq!(c.tick_at(MonoNs(c.tick_time(k + 1).0 - 1)), k);
        }
        assert_eq!(c.tick_at(MonoNs(0)), 0);
    }

    #[test]
    fn layer_deadline_is_20_ms_after_capture() {
        assert_eq!(stage_deadline_ns(Stage::LayerDeadline), 20_000_000);
        assert_eq!(layer_deadline(MonoNs(5)), MonoNs(20_000_005));
        assert_eq!(layer_deadline(MonoNs(u64::MAX)), MonoNs(u64::MAX));
    }

    #[test]
    fn sleep_until_returns_at_or_after_t() {
        for (delay_ns, spin) in [(3_000_000u64, SPIN_NS), (200_000, SPIN_NS), (1_000_000, 0)] {
            let t = MonoNs(now().0 + delay_ns);
            sleep_until(t, spin);
            assert!(now().0 >= t.0);
        }
        // A time in the past returns at once.
        let before = now();
        sleep_until(MonoNs(before.0.saturating_sub(1_000_000)), SPIN_NS);
        assert!(now().0 - before.0 < 50_000_000);
    }
}
