//! The GPU clock watch (card t_18ac951a, D-058): the control process reads
//! the GPU's memory clock every couple of seconds, off every real-time path,
//! and turns a slow clock into an operator alarm (`gpu_slow`) and, when the
//! host config asks for it, a refused TAKE.
//!
//! Why: on the first-use workstation (an NVIDIA Turing card, driver 620) the
//! render's per-frame GPU work is too small for the driver to raise the
//! memory clock. At 810 MHz (P5) the render misses its deadline on about
//! half of all frames and the graphic is off air for most of the show; at
//! 6500 MHz (P0) it misses on 0 to 1.7 % (docs/STATUS.md, "GPU memory clock:
//! the latch"). Nothing in the engine can raise the clock again once it has
//! dropped, so a show that starts slow stays slow. The operator must see it
//! before TAKE, not as a logo that keeps vanishing.
//!
//! The threshold is host data (`[gpu] min_mem_clock_mhz` in the control
//! config), not a constant here: what counts as "slow" depends on the card.
//!
//! A fast reading right after the render starts proves nothing: the driver
//! runs the clock at P0 for the first seconds of any new GPU work (measured
//! 2.6 to 3.3 s on the first-use workstation, then 810 MHz) and a running
//! engine can catch a P0 excursion of the same length. So TAKE needs the
//! clock *held*: [`SLOW_AFTER`] readings at or above the threshold taken at
//! least `[gpu] settle_ms` into an unbroken run of such readings, counted
//! from the render's (re)connection (review r1 of card t_18ac951a). Until
//! then TAKE is refused with `gpu_settling`, or `gpu_unread` when the last
//! reading failed.
//!
//! The sampler is a thread that runs `nvidia-smi` (the only reader that is
//! on every NVIDIA host without extra libraries) with a hard timeout, so a
//! wedged driver costs a missing reading and an alarm, never a stuck control
//! process. It never touches the render, the frame rings or the video core.

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// How the watch reads the GPU.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GpuSampler {
    /// `nvidia-smi --query-gpu=...` on GPU index `gpu`.
    NvidiaSmi { gpu: u32 },
    /// Readings come from somewhere else (tests feed them in).
    External,
}

/// The `[gpu]` table of the control config.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuWatch {
    pub sampler: GpuSampler,
    /// Below this memory clock the GPU is slow: alarm `gpu_slow`, and TAKE
    /// is refused when `refuse_take`.
    pub min_mem_clock_mhz: u32,
    pub refuse_take: bool,
    /// Time between readings.
    pub period: Duration,
    /// How long the clock must hold at or above the threshold, with the
    /// render connected, before TAKE is allowed (`[gpu] settle_ms`).
    pub settle: Duration,
}

/// Readings in a row below the threshold before the GPU counts as slow: one
/// reading can catch the clock mid-step. Also the number of settled readings
/// TAKE needs (module docs).
pub const SLOW_AFTER: u32 = 2;
/// Failed readings in a row before the watch raises `gpu_unread`.
pub const UNREAD_AFTER: u32 = 3;
/// Longest one `nvidia-smi` call may take before it is killed.
pub const READ_TIMEOUT: Duration = Duration::from_secs(5);

/// One reading.
#[derive(Clone, Debug, PartialEq)]
pub struct GpuSample {
    pub mem_clock_mhz: u32,
    pub max_mem_clock_mhz: Option<u32>,
    pub gr_clock_mhz: Option<u32>,
    /// `P0` (fastest) to `P12`.
    pub pstate: String,
    pub power_w: Option<f64>,
    pub util_pct: Option<u32>,
}

/// The fields asked of `nvidia-smi`, in order.
pub const QUERY: &str = "clocks.mem,clocks.max.mem,clocks.gr,pstate,power.draw,utilization.gpu";

/// Parses one `--format=csv,noheader,nounits` line of [`QUERY`]. Fields the
/// driver cannot give read `[N/A]` (or `[Not Supported]`) and come back
/// `None`; the memory clock and the performance state are required.
pub fn parse_nvidia_smi(line: &str) -> Result<GpuSample, String> {
    let f: Vec<&str> = line.trim().split(',').map(str::trim).collect();
    if f.len() != 6 {
        return Err(format!(
            "nvidia-smi: expected 6 fields, got {}: `{}`",
            f.len(),
            line.trim()
        ));
    }
    let int = |s: &str| s.parse::<f64>().ok().map(|v| v.round() as u32);
    let mem_clock_mhz = int(f[0]).ok_or_else(|| format!("nvidia-smi: memory clock `{}`", f[0]))?;
    let pstate = f[3];
    if !(pstate.starts_with('P') && pstate[1..].parse::<u8>().is_ok()) {
        return Err(format!("nvidia-smi: performance state `{pstate}`"));
    }
    Ok(GpuSample {
        mem_clock_mhz,
        max_mem_clock_mhz: int(f[1]),
        gr_clock_mhz: int(f[2]),
        pstate: pstate.to_owned(),
        power_w: f[4].parse::<f64>().ok(),
        util_pct: int(f[5]),
    })
}

/// Runs `nvidia-smi` once, killing it after [`READ_TIMEOUT`].
pub fn read_nvidia_smi(gpu: u32) -> Result<GpuSample, String> {
    let mut child = Command::new("nvidia-smi")
        .arg(format!("--id={gpu}"))
        .arg(format!("--query-gpu={QUERY}"))
        .arg("--format=csv,noheader,nounits")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("nvidia-smi: cannot start: {e}"))?;
    let t0 = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s,
            Ok(None) if t0.elapsed() >= READ_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "nvidia-smi: no answer in {} s",
                    READ_TIMEOUT.as_secs()
                ));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(format!("nvidia-smi: {e}")),
        }
    };
    let mut out = String::new();
    if let Some(mut so) = child.stdout.take() {
        let _ = so.read_to_string(&mut out);
    }
    if !status.success() {
        return Err(format!("nvidia-smi: exit {status}"));
    }
    parse_nvidia_smi(out.lines().next().unwrap_or(""))
}

/// The sampling thread. Readings arrive on [`Sampler::drain`]; dropping
/// the sampler stops the thread (within one period).
pub struct Sampler {
    rx: mpsc::Receiver<Result<GpuSample, String>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Sampler {
    /// Starts sampling for `watch`; `None` for [`GpuSampler::External`].
    pub fn start(watch: &GpuWatch) -> Option<Sampler> {
        let GpuSampler::NvidiaSmi { gpu } = watch.sampler else {
            return None;
        };
        let period = watch.period;
        let (tx, rx) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let thread = std::thread::Builder::new()
            .name("gpu-watch".into())
            .spawn(move || {
                while !stop2.load(Ordering::SeqCst) {
                    let t0 = Instant::now();
                    if tx.send(read_nvidia_smi(gpu)).is_err() {
                        return;
                    }
                    while t0.elapsed() < period && !stop2.load(Ordering::SeqCst) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
            })
            .ok()?;
        Some(Sampler {
            rx,
            stop,
            thread: Some(thread),
        })
    }

    /// Every reading since the last call, oldest first. Never blocks.
    pub fn drain(&self) -> Vec<Result<GpuSample, String>> {
        self.rx.try_iter().collect()
    }
}

impl Drop for Sampler {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// What control knows about the GPU.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct GpuView {
    pub watch: Option<GpuWatch>,
    pub last: Option<GpuSample>,
    /// When `last` arrived (caller clock, ms).
    pub at_ms: u64,
    /// Readings in a row below the threshold.
    pub below: u32,
    /// Failed readings in a row, and the last failure.
    pub failures: u32,
    pub last_error: Option<String>,
    /// When the render (re)connected; `None` while it is not connected.
    /// Only readings after this count towards TAKE.
    pub render_since_ms: Option<u64>,
    /// The first reading of the current unbroken run of readings at or
    /// above the threshold since `render_since_ms` (a reading below, a
    /// failed reading or a render (re)connection ends the run).
    pub held_from_ms: Option<u64>,
    /// Readings of that run taken at least `settle` after its first one.
    pub held_settled: u32,
}

/// Why the watch does not allow TAKE yet although the GPU is not slow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NotReady {
    /// The render is not connected: the clock is not judged under its load.
    RenderDown,
    /// The last reading failed.
    Unread,
    /// The clock has not held at or above the threshold for `settle` yet
    /// (`held_ms` so far; 0 when the last reading was below it).
    Settling { held_ms: u64 },
}

impl GpuView {
    /// Records one reading.
    pub fn note(&mut self, now_ms: u64, r: Result<GpuSample, String>) {
        match r {
            Ok(s) => {
                let min = self.watch.as_ref().map_or(0, |w| w.min_mem_clock_mhz);
                if s.mem_clock_mhz < min {
                    self.below = self.below.saturating_add(1);
                    self.end_run();
                } else {
                    self.below = 0;
                    if self.render_since_ms.is_some() {
                        let from = *self.held_from_ms.get_or_insert(now_ms);
                        if now_ms.saturating_sub(from) >= self.settle_ms() {
                            self.held_settled = self.held_settled.saturating_add(1);
                        }
                    }
                }
                self.last = Some(s);
                self.at_ms = now_ms;
                self.failures = 0;
                self.last_error = None;
            }
            Err(e) => {
                self.failures = self.failures.saturating_add(1);
                self.last_error = Some(e);
                self.end_run();
            }
        }
    }

    /// The render connected (the settle window starts again) or went away.
    pub fn note_render(&mut self, now_ms: u64, connected: bool) {
        self.render_since_ms = connected.then_some(now_ms);
        self.end_run();
    }

    fn end_run(&mut self) {
        self.held_from_ms = None;
        self.held_settled = 0;
    }

    fn settle_ms(&self) -> u64 {
        self.watch
            .as_ref()
            .map_or(0, |w| w.settle.as_millis() as u64)
    }

    /// How long the current run at or above the threshold has lasted, up
    /// to the newest reading.
    pub fn held_ms(&self) -> Option<u64> {
        self.held_from_ms.map(|f| self.at_ms.saturating_sub(f))
    }

    /// The clock has held: [`SLOW_AFTER`] readings at or above the
    /// threshold at least `settle` into an unbroken run that started after
    /// the render connected. Always true without a watch.
    pub fn take_ready(&self) -> bool {
        self.watch.is_none() || self.held_settled >= SLOW_AFTER
    }

    /// Why TAKE is held back although the GPU is not (yet) slow, when the
    /// host refuses TAKE on a slow GPU; `None` = the clock allows TAKE.
    pub fn not_ready(&self) -> Option<NotReady> {
        let w = self.watch.as_ref()?;
        if !w.refuse_take || self.take_ready() {
            return None;
        }
        Some(if self.render_since_ms.is_none() {
            NotReady::RenderDown
        } else if self.last_error.is_some() {
            NotReady::Unread
        } else {
            NotReady::Settling {
                held_ms: self.held_ms().unwrap_or(0),
            }
        })
    }

    /// The GPU is measured slow: [`SLOW_AFTER`] readings in a row below
    /// the threshold. An unread GPU is not slow (it is `gpu_unread`).
    pub fn slow(&self) -> bool {
        self.watch.is_some() && self.below >= SLOW_AFTER
    }

    pub fn unread(&self) -> bool {
        self.watch.is_some() && self.failures >= UNREAD_AFTER
    }

    /// TAKE is refused: the GPU is slow and the host asks for refusal.
    pub fn refuses_take(&self) -> bool {
        self.slow() && self.watch.as_ref().is_some_and(|w| w.refuse_take)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn watch(min: u32) -> GpuWatch {
        GpuWatch {
            sampler: GpuSampler::External,
            min_mem_clock_mhz: min,
            refuse_take: true,
            period: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        }
    }

    fn at(mhz: u32) -> Result<GpuSample, String> {
        Ok(GpuSample {
            mem_clock_mhz: mhz,
            max_mem_clock_mhz: Some(6501),
            gr_clock_mhz: Some(1500),
            pstate: if mhz > 6000 { "P0" } else { "P5" }.into(),
            power_w: Some(20.0),
            util_pct: Some(3),
        })
    }

    #[test]
    fn parses_nvidia_smi_lines() {
        let s = parse_nvidia_smi("810, 6501, 1500, P5, 20.03, 0\n").unwrap();
        assert_eq!(s.mem_clock_mhz, 810);
        assert_eq!(s.max_mem_clock_mhz, Some(6501));
        assert_eq!(s.gr_clock_mhz, Some(1500));
        assert_eq!(s.pstate, "P5");
        assert_eq!(s.power_w, Some(20.03));
        assert_eq!(s.util_pct, Some(0));
        let s = parse_nvidia_smi("6500, [N/A], 1500, P0, [Not Supported], [N/A]").unwrap();
        assert_eq!(s.mem_clock_mhz, 6500);
        assert_eq!(s.max_mem_clock_mhz, None);
        assert_eq!(s.power_w, None);
        assert_eq!(s.util_pct, None);
        assert!(parse_nvidia_smi("").is_err());
        assert!(parse_nvidia_smi("[N/A], 6501, 1500, P5, 20, 0").is_err());
        assert!(parse_nvidia_smi("810, 6501, 1500, fast, 20, 0").is_err());
        assert!(parse_nvidia_smi("810, 6501, 1500, P5, 20").is_err());
    }

    #[test]
    fn slow_needs_two_readings_below_and_clears_on_one_above() {
        let mut v = GpuView {
            watch: Some(watch(6000)),
            ..GpuView::default()
        };
        v.note(1, at(810));
        assert!(!v.slow());
        v.note(2, at(810));
        assert!(v.slow());
        assert!(v.refuses_take());
        v.note(3, at(6500));
        assert!(!v.slow());
        // Failures neither make nor clear "slow"; three make "unread".
        v.note(4, at(810));
        v.note(5, at(810));
        for t in 6..9 {
            assert!(!v.unread());
            v.note(t, Err("nvidia-smi: no answer in 5 s".into()));
        }
        assert!(v.unread());
        assert!(v.slow());
        // Without refuse_take the GPU is slow but TAKE is allowed.
        v.watch.as_mut().unwrap().refuse_take = false;
        assert!(!v.refuses_take());
        // No watch configured: never slow, never unread.
        let mut none = GpuView::default();
        none.note(1, at(405));
        none.note(2, at(405));
        assert!(!none.slow());
        assert!(none.take_ready());
        assert_eq!(none.not_ready(), None);
    }

    /// Review r1 of card t_18ac951a: the driver's start-up P0 must not open
    /// TAKE. On the first-use workstation (E2E, P5 leg) control read
    /// 6500 MHz in the first 4 s after the render connected, TAKE went
    /// through, and the clock then fell to 810 MHz for the rest of the run.
    #[test]
    fn startup_p0_does_not_open_take() {
        let mut v = GpuView {
            watch: Some(watch(6000)),
            ..GpuView::default()
        };
        // Before the render connects, fast readings count for nothing.
        v.note(0, at(6500));
        v.note(2_000, at(6500));
        assert_eq!(v.not_ready(), Some(NotReady::RenderDown));
        // The render connects at 3 s; start-up P0 read at +2 s and +4 s.
        v.note_render(3_000, true);
        v.note(5_000, at(6500));
        v.note(7_000, at(6500));
        assert!(!v.slow());
        assert!(!v.take_ready(), "two P0 readings 4 s after connect");
        assert_eq!(v.not_ready(), Some(NotReady::Settling { held_ms: 2_000 }));
        // The clock drops (as it did): the run ends, then gpu_slow.
        v.note(9_000, at(810));
        assert_eq!(v.not_ready(), Some(NotReady::Settling { held_ms: 0 }));
        v.note(11_000, at(810));
        assert!(v.slow());
        // A P0 excursion as long as the one measured mid-run (2.6-3.3 s)
        // clears `slow` but does not open TAKE.
        v.note(13_000, at(6500));
        v.note(15_000, at(6500));
        assert!(!v.slow());
        assert!(!v.take_ready());
        v.note(17_000, at(810));
        // The keep-alive holds it from 19 s: TAKE opens at the second
        // reading >= 10 s into the run (29 s, 31 s).
        for t in (19_000..=29_000).step_by(2_000) {
            v.note(t, at(6500));
            assert!(!v.take_ready(), "at {t}");
        }
        v.note(31_000, at(6500));
        assert!(v.take_ready());
        assert_eq!(v.not_ready(), None);
        assert_eq!(v.held_ms(), Some(12_000));
        // A failed reading ends the run: unread until a good reading, then
        // settling again.
        v.note(33_000, Err("nvidia-smi: no answer in 5 s".into()));
        assert_eq!(v.not_ready(), Some(NotReady::Unread));
        v.note(35_000, at(6500));
        assert_eq!(v.not_ready(), Some(NotReady::Settling { held_ms: 0 }));
        // A render reconnection starts the window again.
        for t in (37_000..=47_000).step_by(2_000) {
            v.note(t, at(6500));
        }
        assert!(v.take_ready());
        v.note_render(48_000, false);
        assert_eq!(v.not_ready(), Some(NotReady::RenderDown));
        v.note_render(49_000, true);
        v.note(51_000, at(6500));
        assert!(!v.take_ready());
        // refuse_take = false: TAKE is never held back.
        v.watch.as_mut().unwrap().refuse_take = false;
        assert_eq!(v.not_ready(), None);
    }
}
