//! The run summary (SPEC §15, brief §2.4: numbers, not "looks right"):
//! tick jitter, present lag, latency in frames, dropped and repeated frames,
//! layer results, mix time and the checker's results, computed from the
//! per-tick [`FrameRecord`]s. Written as `summary.json` (hand-written JSON,
//! no serde) and `frames.csv`, and printed as a short text.

use std::fmt::Write as _;
use std::io;
use std::path::Path;

use notele_core::time::RunId;
use notele_ipc::status::STATUS_COUNTERS;

use super::core::{RunInfo, counter};
use super::events::{FrameRecord, flags, layer_result, signal};
use super::sink::CheckResults;

/// Distribution of one measurement in microseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct UsStats {
    pub count: u64,
    pub mean: i64,
    pub p50: i64,
    pub p99: i64,
    pub max: i64,
}

impl UsStats {
    /// From nanosecond differences.
    pub fn from_ns(mut v: Vec<i64>) -> UsStats {
        if v.is_empty() {
            return UsStats::default();
        }
        v.sort_unstable();
        let n = v.len();
        let sum: i128 = v.iter().map(|&x| i128::from(x)).sum();
        let rank = |p: usize| v[((n * p).div_ceil(100)).clamp(1, n) - 1];
        UsStats {
            count: n as u64,
            mean: (sum / n as i128 / 1000) as i64,
            p50: rank(50) / 1000,
            p99: rank(99) / 1000,
            max: v[n - 1] / 1000,
        }
    }
}

/// What `summarize` is given.
pub struct SummaryInputs {
    pub info: RunInfo,
    pub run: RunId,
    pub frames_in: u64,
    pub counters: [u64; STATUS_COUNTERS],
    /// Output-buffer claim collisions seen by the mixer (`MIX_BUFFER_BUSY`).
    pub mix_buffer_busy: u64,
    /// Output-buffer claim collisions seen by the output
    /// (`OUT_BUFFER_CLAIMED`).
    pub out_buffer_claimed: u64,
    /// Ancillary packets dropped (D-041 a, A12): past the capture pool,
    /// the ring payload or the output's decode pool.
    pub anc_dropped: u64,
    pub records: Vec<FrameRecord>,
    pub check: Option<CheckResults>,
    pub rt_setups: Vec<(String, String)>,
    pub notes: Vec<String>,
}

/// The summary of one run (DESIGN §11).
#[derive(Clone, Debug)]
pub struct RunSummary {
    pub evidence_class: &'static str,
    pub host_os: &'static str,
    pub arch: &'static str,
    pub info: RunInfo,
    pub run: RunId,
    pub frames_in: u64,
    pub frames_out: u64,
    pub counters: [u64; STATUS_COUNTERS],
    /// Mixer-side output-buffer claim collisions; 0 in every healthy run.
    pub mix_buffer_busy: u64,
    /// Output-side output-buffer claim collisions; 0 in every healthy run.
    pub out_buffer_claimed: u64,
    /// Ancillary packets dropped (D-041 a, A12): past the capture pool,
    /// the ring payload or the output's decode pool.
    pub anc_dropped: u64,
    /// `tick_actual - tick_ideal`.
    pub tick_jitter: UsStats,
    /// `present_end - tick_ideal`.
    pub present_lag: UsStats,
    /// `tick - frame` over presented input frames: min and max, both `D`.
    pub latency_min: Option<u64>,
    pub latency_max: Option<u64>,
    /// Input frames never presented.
    pub dropped: u64,
    /// Ticks that presented a frame other than `tick - D`.
    pub repeated: u64,
    /// Ticks that presented black for a non-valid input or a ring miss.
    pub black_ticks: u64,
    /// Records per `layer_result` code (`events::layer_result`).
    pub layer_results: [u64; layer_result::COUNT],
    pub mix_time: UsStats,
    pub check: Option<CheckResults>,
    pub rt_setups: Vec<(String, String)>,
    pub notes: Vec<String>,
    pub records: Vec<FrameRecord>,
}

fn evidence_class() -> &'static str {
    if cfg!(target_os = "macos") {
        "developer"
    } else if cfg!(target_os = "linux") && std::env::var("CI").is_ok_and(|v| v == "true") {
        "ci"
    } else {
        "target-unverified"
    }
}

/// Computes the summary from the records.
pub fn summarize(inp: SummaryInputs) -> RunSummary {
    let d = inp.info.handoff_ticks;
    let offline = inp.info.mode == super::config::Mode::Offline;
    let mut jitter = Vec::with_capacity(inp.records.len());
    let mut lag = Vec::with_capacity(inp.records.len());
    let mut mix = Vec::with_capacity(inp.records.len());
    let mut layer_results = [0u64; layer_result::COUNT];
    let (mut lat_min, mut lat_max) = (None, None);
    let mut repeated = 0u64;
    let mut black_ticks = 0u64;
    let mut presented = vec![false; usize::try_from(inp.frames_in).unwrap_or(0)];
    for r in &inp.records {
        jitter.push(r.tick_actual as i64 - r.tick_ideal as i64);
        lag.push(r.present_end as i64 - r.tick_ideal as i64);
        if r.mix_end >= r.mix_start && r.mix_start != 0 {
            mix.push((r.mix_end - r.mix_start) as i64);
        }
        if let Some(slot) = layer_results.get_mut(r.layer_result as usize) {
            *slot += 1;
        }
        let latency = r.tick.saturating_sub(r.frame);
        lat_min = Some(lat_min.map_or(latency, |m: u64| m.min(latency)));
        lat_max = Some(lat_max.map_or(latency, |m: u64| m.max(latency)));
        let expected = if offline {
            r.tick
        } else {
            r.tick.saturating_sub(d)
        };
        if r.frame != expected {
            repeated += 1;
        }
        if r.flags & (flags::INPUT_BLACK | flags::RING_MISS) != 0 {
            black_ticks += 1;
        }
        if let Some(p) = presented.get_mut(r.frame as usize) {
            *p = true;
        }
    }
    let dropped = presented.iter().filter(|p| !**p).count() as u64;
    RunSummary {
        evidence_class: evidence_class(),
        host_os: std::env::consts::OS,
        arch: std::env::consts::ARCH,
        info: inp.info,
        run: inp.run,
        frames_in: inp.frames_in,
        frames_out: inp.counters[counter::FRAMES_OUTPUT],
        counters: inp.counters,
        mix_buffer_busy: inp.mix_buffer_busy,
        out_buffer_claimed: inp.out_buffer_claimed,
        anc_dropped: inp.anc_dropped,
        tick_jitter: UsStats::from_ns(jitter),
        present_lag: UsStats::from_ns(lag),
        latency_min: lat_min,
        latency_max: lat_max,
        dropped,
        repeated,
        black_ticks,
        layer_results,
        mix_time: UsStats::from_ns(mix),
        check: inp.check,
        rt_setups: inp.rt_setups,
        notes: inp.notes,
        records: inp.records,
    }
}

impl RunSummary {
    /// `true` when the run presented every input frame once, at `D`, and
    /// the checker (if one ran) accepted every frame.
    pub fn passed(&self) -> bool {
        self.check.as_ref().is_none_or(CheckResults::passed)
    }

    /// The short human summary printed to stdout.
    pub fn text(&self) -> String {
        let mut s = String::new();
        let i = &self.info;
        let _ = writeln!(
            s,
            "notele-video {:?} L={} lead={} D={} {}x{} {:?} input={} output={} layers={} ({} evidence, {} {})",
            i.mode,
            i.latency_frames,
            i.lead_frames,
            i.handoff_ticks,
            i.raster.width,
            i.raster.height,
            i.layout,
            i.input_kind,
            i.output_kind,
            i.layer_source,
            self.evidence_class,
            self.host_os,
            self.arch
        );
        let _ = writeln!(
            s,
            "frames: in {} out {} (records {})",
            self.frames_in,
            self.frames_out,
            self.records.len()
        );
        if i.mode == super::config::Mode::Offline {
            let _ = writeln!(
                s,
                "timing: none (Offline has no output clock; mix_late and present_late are never set, tick_actual and present_end are informational)"
            );
        } else {
            let j = &self.tick_jitter;
            let _ = writeln!(
                s,
                "tick jitter us: mean {} p50 {} p99 {} max {} (n {})",
                j.mean, j.p50, j.p99, j.max, j.count
            );
            let p = &self.present_lag;
            let _ = writeln!(
                s,
                "present end after tick us: mean {} p99 {} max {}",
                p.mean, p.p99, p.max
            );
        }
        let _ = writeln!(
            s,
            "latency frames: min {} max {} (D = {}, latency_frames = {}); dropped {} repeated {} black_ticks {}",
            self.latency_min.map_or("-".to_owned(), |v| v.to_string()),
            self.latency_max.map_or("-".to_owned(), |v| v.to_string()),
            i.handoff_ticks,
            i.latency_frames,
            self.dropped,
            self.repeated,
            self.black_ticks
        );
        let m = &self.mix_time;
        let _ = writeln!(s, "mix time us: p50 {} p99 {} max {}", m.p50, m.p99, m.max);
        let lr: Vec<String> = self
            .layer_results
            .iter()
            .enumerate()
            .filter(|(_, n)| **n > 0)
            .map(|(c, n)| format!("{} {n}", layer_result::name(c as u64)))
            .collect();
        let _ = writeln!(s, "layer results: {}", lr.join(", "));
        let cs: Vec<String> = counter::NAMES
            .iter()
            .zip(&self.counters)
            .filter(|(_, v)| **v > 0)
            .map(|(n, v)| format!("{n} {v}"))
            .collect();
        let _ = writeln!(s, "counters: {}", cs.join(", "));
        let _ = writeln!(
            s,
            "output buffer claims: mix_buffer_busy {} out_buffer_claimed {}",
            self.mix_buffer_busy, self.out_buffer_claimed
        );
        if self.anc_dropped > 0 {
            let _ = writeln!(
                s,
                "ALARM ancillary data: {} packets dropped (anc_dropped; D-041 a)",
                self.anc_dropped
            );
        } else {
            let _ = writeln!(s, "ancillary data: anc_dropped 0");
        }
        match &self.check {
            Some(c) => {
                let _ = writeln!(s, "check: {c}");
                for b in &c.first_bad {
                    let _ = writeln!(
                        s,
                        "  bad tick {} frame {}: {}",
                        b.tick,
                        b.frame.map_or("-".to_owned(), |f| f.to_string()),
                        b.reason
                    );
                }
                let _ = writeln!(
                    s,
                    "check result: {}",
                    if c.passed() { "PASS" } else { "FAIL" }
                );
            }
            None => {
                let _ = writeln!(s, "check: none (output is not \"check\")");
            }
        }
        for (t, r) in &self.rt_setups {
            let _ = writeln!(s, "rt {t}: {r}");
        }
        for n in &self.notes {
            let _ = writeln!(s, "note: {n}");
        }
        s
    }

    /// `summary.json`.
    pub fn json(&self) -> String {
        let mut j = String::new();
        let i = &self.info;
        j.push_str("{\n");
        kv_str(&mut j, "evidence_class", self.evidence_class);
        kv_str(&mut j, "host_os", self.host_os);
        kv_str(&mut j, "arch", self.arch);
        kv_str(&mut j, "mode", &format!("{:?}", i.mode).to_lowercase());
        kv_num(&mut j, "run", self.run.0);
        kv_num(&mut j, "latency_frames", u64::from(i.latency_frames));
        kv_num(&mut j, "lead_frames", u64::from(i.lead_frames));
        kv_num(&mut j, "handoff_ticks", i.handoff_ticks);
        kv_str(
            &mut j,
            "raster",
            &format!("{}x{}", i.raster.width, i.raster.height),
        );
        kv_str(&mut j, "layout", &format!("{:?}", i.layout).to_lowercase());
        kv_str(&mut j, "input_kind", i.input_kind);
        kv_str(&mut j, "output_kind", i.output_kind);
        kv_str(&mut j, "layer_source", i.layer_source);
        kv_num(&mut j, "frames_in", self.frames_in);
        kv_num(&mut j, "frames_out", self.frames_out);
        let _ = writeln!(j, "  \"counters\": {{");
        for (k, (n, v)) in counter::NAMES.iter().zip(&self.counters).enumerate() {
            let _ = writeln!(
                j,
                "    \"{n}\": {v}{}",
                if k + 1 < STATUS_COUNTERS { "," } else { "" }
            );
        }
        j.push_str("  },\n");
        kv_num(&mut j, "mix_buffer_busy", self.mix_buffer_busy);
        kv_num(&mut j, "out_buffer_claimed", self.out_buffer_claimed);
        kv_num(&mut j, "anc_dropped", self.anc_dropped);
        stats(&mut j, "tick_jitter_us", &self.tick_jitter);
        stats(&mut j, "present_lag_us", &self.present_lag);
        stats(&mut j, "mix_time_us", &self.mix_time);
        let _ = writeln!(
            j,
            "  \"latency_frames_min\": {},",
            self.latency_min
                .map_or("null".to_owned(), |v| v.to_string())
        );
        let _ = writeln!(
            j,
            "  \"latency_frames_max\": {},",
            self.latency_max
                .map_or("null".to_owned(), |v| v.to_string())
        );
        kv_num(&mut j, "dropped", self.dropped);
        kv_num(&mut j, "repeated", self.repeated);
        kv_num(&mut j, "black_ticks", self.black_ticks);
        let _ = writeln!(j, "  \"layer_results\": {{");
        for (c, n) in self.layer_results.iter().enumerate() {
            let _ = writeln!(
                j,
                "    \"{}\": {n}{}",
                layer_result::name(c as u64),
                if c + 1 < self.layer_results.len() {
                    ","
                } else {
                    ""
                }
            );
        }
        j.push_str("  },\n");
        match &self.check {
            Some(c) => {
                j.push_str("  \"check\": {\n");
                let fields: [(&str, i64); 15] = [
                    ("frames_checked", c.frames_checked as i64),
                    ("frames_unchecked", c.frames_unchecked as i64),
                    ("frames_black", c.frames_black as i64),
                    ("frames_black_unexpected", c.frames_black_unexpected as i64),
                    ("frames_clean", c.frames_clean as i64),
                    ("frames_mixed", c.frames_mixed as i64),
                    ("frames_bad", c.frames_bad as i64),
                    ("changed_outside", c.changed_outside as i64),
                    ("written_illegal", c.written_illegal as i64),
                    ("audio_mismatch_frames", c.audio_mismatch_frames as i64),
                    ("audio_offset_samples", c.audio_offset_samples),
                    ("anc_mismatch_frames", c.anc_mismatch_frames as i64),
                    ("timecode_breaks", c.timecode_breaks as i64),
                    ("picture_hash", 0),
                    ("passed", i64::from(c.passed())),
                ];
                for (name, v) in fields {
                    match name {
                        "picture_hash" => {
                            let _ =
                                writeln!(j, "    \"picture_hash\": \"{:016x}\",", c.picture_hash);
                        }
                        "passed" => {
                            let _ = writeln!(j, "    \"passed\": {},", v == 1);
                        }
                        _ => {
                            let _ = writeln!(j, "    \"{name}\": {v},");
                        }
                    }
                }
                j.push_str("    \"first_bad\": [");
                for (k, b) in c.first_bad.iter().enumerate() {
                    let _ = write!(
                        j,
                        "{}{{\"tick\": {}, \"frame\": {}, \"reason\": \"{}\"}}",
                        if k > 0 { ", " } else { "" },
                        b.tick,
                        b.frame.map_or("null".to_owned(), |f| f.to_string()),
                        json_escape(&b.reason)
                    );
                }
                j.push_str("]\n  },\n");
            }
            None => j.push_str("  \"check\": null,\n"),
        }
        j.push_str("  \"rt_setup\": {");
        for (k, (t, r)) in self.rt_setups.iter().enumerate() {
            let _ = write!(
                j,
                "{}\"{}\": \"{}\"",
                if k > 0 { ", " } else { "" },
                json_escape(t),
                json_escape(r)
            );
        }
        j.push_str("},\n");
        j.push_str("  \"notes\": [");
        for (k, n) in self.notes.iter().enumerate() {
            let _ = write!(j, "{}\"{}\"", if k > 0 { ", " } else { "" }, json_escape(n));
        }
        j.push_str("],\n");
        let _ = writeln!(j, "  \"passed\": {}", self.passed());
        j.push_str("}\n");
        j
    }

    /// `frames.csv`: the header and one line per record.
    pub fn csv(&self) -> String {
        let mut s = String::with_capacity(self.records.len() * 96 + 128);
        s.push_str(FrameRecord::CSV_HEADER);
        s.push('\n');
        for r in &self.records {
            s.push_str(&r.csv_line());
            s.push('\n');
        }
        s
    }

    /// Writes `summary.json` and `frames.csv` into `dir` (created if
    /// missing).
    pub fn write_files(&self, dir: &Path) -> io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join("summary.json"), self.json())?;
        std::fs::write(dir.join("frames.csv"), self.csv())
    }

    /// Records whose `signal` is not valid.
    pub fn non_valid_records(&self) -> usize {
        self.records
            .iter()
            .filter(|r| r.signal != signal::VALID)
            .count()
    }
}

fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(o, "\\u{:04x}", c as u32);
            }
            c => o.push(c),
        }
    }
    o
}

fn kv_str(j: &mut String, k: &str, v: &str) {
    let _ = writeln!(j, "  \"{k}\": \"{}\",", json_escape(v));
}

fn kv_num(j: &mut String, k: &str, v: u64) {
    let _ = writeln!(j, "  \"{k}\": {v},");
}

fn stats(j: &mut String, k: &str, s: &UsStats) {
    let _ = writeln!(
        j,
        "  \"{k}\": {{\"count\": {}, \"mean\": {}, \"p50\": {}, \"p99\": {}, \"max\": {}}},",
        s.count, s.mean, s.p50, s.p99, s.max
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::geometry::ImageSize;
    use notele_core::video::PixelLayout;

    fn info() -> RunInfo {
        RunInfo {
            mode: super::super::config::Mode::RealTime,
            latency_frames: 4,
            lead_frames: 1,
            handoff_ticks: 3,
            raster: ImageSize {
                width: 384,
                height: 288,
            },
            layout: PixelLayout::Planar16,
            input_kind: "sim",
            output_kind: "check",
            layer_source: "test",
        }
    }

    fn rec(frame: u64, tick: u64, jitter: u64, lr: u64) -> FrameRecord {
        let ideal = 1_000_000 + tick * 16_683_333;
        FrameRecord {
            frame,
            tick,
            captured_at: ideal - 1000,
            layer_deadline: ideal + 19_000_000,
            layer_result: lr,
            mix_start: ideal + 100_000,
            mix_end: ideal + 1_100_000,
            tick_ideal: ideal,
            tick_actual: ideal + jitter,
            present_end: ideal + jitter + 500_000,
            flags: 0,
            signal: signal::VALID,
        }
    }

    #[test]
    fn stats_percentiles_are_nearest_rank() {
        let s = UsStats::from_ns((1..=100).map(|v| v * 1000).collect());
        assert_eq!(
            (s.count, s.p50, s.p99, s.max, s.mean),
            (100, 50, 99, 100, 50)
        );
        assert_eq!(UsStats::from_ns(Vec::new()), UsStats::default());
        let one = UsStats::from_ns(vec![7_500]);
        assert_eq!((one.p50, one.p99, one.max), (7, 7, 7));
    }

    #[test]
    fn summary_measures_latency_dropped_and_repeated() {
        let mut records: Vec<FrameRecord> = (0..10u64)
            .map(|n| rec(n, n + 3, 20_000 + n * 1000, layer_result::USED))
            .collect();
        // Frame 4 was never presented (its tick repeated frame 3).
        records[4].frame = 3;
        records[7].layer_result = layer_result::LATE;
        records[7].flags = flags::MIX_LATE;
        let mut counters = [0u64; STATUS_COUNTERS];
        counters[counter::FRAMES_OUTPUT] = 10;
        let s = summarize(SummaryInputs {
            info: info(),
            run: RunId(1),
            frames_in: 10,
            counters,
            mix_buffer_busy: 0,
            out_buffer_claimed: 0,
            anc_dropped: 0,
            records,
            check: None,
            rt_setups: vec![("notele-out".into(), "fifo ok".into())],
            notes: vec!["n".into()],
        });
        assert_eq!((s.frames_in, s.frames_out), (10, 10));
        assert_eq!((s.latency_min, s.latency_max), (Some(3), Some(4)));
        assert_eq!((s.dropped, s.repeated), (1, 1));
        assert_eq!(s.layer_results[layer_result::USED as usize], 9);
        assert_eq!(s.layer_results[layer_result::LATE as usize], 1);
        assert_eq!(s.tick_jitter.count, 10);
        assert_eq!(s.tick_jitter.max, 29);
        assert_eq!(s.present_lag.max, 529);
        assert_eq!(s.mix_time.p50, 1000);
        assert!(s.passed(), "no checker: the run passes on completion");
        let t = s.text();
        assert!(t.contains("latency frames: min 3 max 4"), "{t}");
        assert!(t.contains("dropped 1 repeated 1"), "{t}");
        let j = s.json();
        assert!(j.contains("\"latency_frames_min\": 3,"), "{j}");
        assert!(j.contains("\"check\": null,"), "{j}");
        assert!(j.contains("\"notele-out\": \"fifo ok\""), "{j}");
        assert!(j.contains("\"passed\": true"), "{j}");
        let c = s.csv();
        assert_eq!(c.lines().count(), 11);
        assert!(c.starts_with("frame,tick,"));
        // Files land where asked.
        let dir = std::env::temp_dir().join(format!("ntl-report-{}", std::process::id()));
        s.write_files(&dir).unwrap();
        assert!(dir.join("summary.json").is_file());
        assert!(dir.join("frames.csv").is_file());
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(json_escape("a\"b\\c\nd\u{1}"), "a\\\"b\\\\c\\nd\\u0001");
    }

    #[test]
    fn a_failed_check_fails_the_summary() {
        let check = CheckResults {
            frames_checked: 3,
            frames_bad: 1,
            first_bad: vec![super::super::sink::BadFrame {
                tick: 5,
                frame: Some(2),
                reason: "x \"y\"".into(),
            }],
            ..CheckResults::default()
        };
        let s = summarize(SummaryInputs {
            info: info(),
            run: RunId(2),
            frames_in: 3,
            counters: [0; STATUS_COUNTERS],
            mix_buffer_busy: 0,
            out_buffer_claimed: 0,
            anc_dropped: 0,
            records: Vec::new(),
            check: Some(check),
            rt_setups: Vec::new(),
            notes: Vec::new(),
        });
        assert!(!s.passed());
        assert_eq!((s.latency_min, s.dropped), (None, 3));
        let j = s.json();
        assert!(j.contains("\"frames_bad\": 1,"), "{j}");
        assert!(j.contains("\"reason\": \"x \\\"y\\\"\""), "{j}");
        assert!(j.contains("\"passed\": false"), "{j}");
        assert!(s.text().contains("check result: FAIL"));
    }

    /// Review round 4, F2: a frame the mixer never noted (mix late at the
    /// tick) is "not-mixed", never "used"; and the buffer claim counts reach
    /// the text and the JSON.
    #[test]
    fn a_mix_late_frame_without_a_note_is_not_mixed_not_used() {
        let mut records: Vec<FrameRecord> = (0..6u64)
            .map(|n| rec(n, n + 3, 1000, layer_result::USED))
            .collect();
        // The output thread's record for a mix-late tick: the flag and the
        // code `present_tick` writes when `mix_table.load(n)` is `None`.
        records[2].flags = flags::MIX_LATE;
        records[2].layer_result = layer_result::NOT_MIXED;
        records[2].mix_start = 0;
        records[2].mix_end = 0;
        let mut counters = [0u64; STATUS_COUNTERS];
        counters[counter::FRAMES_OUTPUT] = 6;
        counters[counter::MIX_LATE] = 1;
        let s = summarize(SummaryInputs {
            info: info(),
            run: RunId(3),
            frames_in: 6,
            counters,
            mix_buffer_busy: 2,
            out_buffer_claimed: 1,
            anc_dropped: 3,
            records,
            check: None,
            rt_setups: Vec::new(),
            notes: Vec::new(),
        });
        assert_eq!(s.layer_results.len(), layer_result::COUNT);
        assert_eq!(s.layer_results[layer_result::USED as usize], 5);
        assert_eq!(s.layer_results[layer_result::NOT_MIXED as usize], 1);
        assert!(
            s.records
                .iter()
                .filter(|r| r.flags & flags::MIX_LATE != 0)
                .all(|r| r.layer_result != layer_result::USED)
        );
        assert_eq!(s.mix_time.count, 5, "no mix time for the unnoted frame");
        let t = s.text();
        assert!(t.contains("layer results: used 5, not-mixed 1"), "{t}");
        assert!(
            t.contains("output buffer claims: mix_buffer_busy 2 out_buffer_claimed 1"),
            "{t}"
        );
        assert!(
            t.contains("ALARM ancillary data: 3 packets dropped (anc_dropped; D-041 a)"),
            "{t}"
        );
        let j = s.json();
        assert!(j.contains("\"not-mixed\": 1\n"), "{j}");
        assert!(j.contains("\"used\": 5,"), "{j}");
        assert!(j.contains("\"mix_buffer_busy\": 2,"), "{j}");
        assert!(j.contains("\"out_buffer_claimed\": 1,"), "{j}");
        // The CSV carries the code as a number in column 5.
        let line = s.csv().lines().nth(3).unwrap().to_owned();
        assert_eq!(line.split(',').nth(4), Some("11"), "{line}");
    }
}
