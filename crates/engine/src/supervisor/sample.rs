//! `notele-supervisor sample` (the crash test's recorder, D-067 j): reads
//! the status blocks of one channel's video core and render, of control and
//! of the supervisor every `period`, and writes one CSV row each time a
//! block's heartbeat changes (a new beat, a new pid, the block appearing or
//! going). Columns:
//!
//! `mono_ns,role,pid,run,state,count,last_frame,at,c0,...,c15`
//!
//! `mono_ns` is when the sample was taken (`CLOCK_MONOTONIC`), `at` the
//! beat's own time, `last_frame` empty for none. A row with only `mono_ns`
//! and `role` filled means the block is not there (or never beaten). The
//! file is flushed after every period, so a sampler stopped by a signal
//! leaves every row it took.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::Path;
use std::time::Duration;

use notele_core::ChannelId;
use notele_ipc::status::{Heartbeat, STATUS_COUNTERS};
use notele_ipc::{ProcessRole, ShmNames, StatusReader, now};

/// A block whose beat has not moved for this long is reopened (it may
/// have been replaced by a new run's).
const REOPEN_NS: u64 = 50_000_000;

/// The CSV header.
pub fn header() -> String {
    let mut h = String::from("mono_ns,role,pid,run,state,count,last_frame,at");
    for k in 0..STATUS_COUNTERS {
        let _ = write!(h, ",c{k}");
    }
    h
}

/// One row.
pub fn row(mono_ns: u64, role: &str, hb: Option<&Heartbeat>) -> String {
    let mut r = format!("{mono_ns},{role}");
    match hb {
        Some(h) => {
            let _ = write!(
                r,
                ",{},{},{},{},{},{}",
                h.pid,
                h.run.0,
                h.state,
                h.count,
                h.last_frame.map_or(String::new(), |f| f.0.to_string()),
                h.at.0
            );
            for c in h.counters {
                let _ = write!(r, ",{c}");
            }
        }
        None => {
            for _ in 0..6 + STATUS_COUNTERS {
                r.push(',');
            }
        }
    }
    r
}

struct Watched {
    role: &'static str,
    name: String,
    reader: Option<StatusReader>,
    tried: Option<u64>,
    /// (pid, count) of the last row; `None` = absent; outer `None` = no row yet.
    last: Option<Option<(u32, u64)>>,
    moved_at: u64,
}

/// Samples until `seconds` pass (or for ever) into `out`.
pub fn sample(
    prefix: &str,
    channel: ChannelId,
    period: Duration,
    out: &Path,
    seconds: Option<u64>,
) -> Result<(), String> {
    let names = ShmNames::new(prefix).map_err(|e| e.to_string())?;
    let file = std::fs::File::create(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let mut w = std::io::BufWriter::new(file);
    writeln!(w, "{}", header()).map_err(|e| e.to_string())?;
    let mut blocks: Vec<Watched> = [
        ("vid", names.status(ProcessRole::VideoCore, Some(channel))),
        ("ren", names.status(ProcessRole::Render, Some(channel))),
        ("ctl", names.status(ProcessRole::Control, None)),
        ("sup", names.status(ProcessRole::Supervisor, None)),
    ]
    .into_iter()
    .map(|(role, name)| Watched {
        role,
        name,
        reader: None,
        tried: None,
        last: None,
        moved_at: 0,
    })
    .collect();
    let t0 = now().0;
    let end = seconds.map(|s| t0.saturating_add(s.saturating_mul(1_000_000_000)));
    loop {
        let t = now().0;
        for b in &mut blocks {
            let stuck = t.saturating_sub(b.moved_at) >= REOPEN_NS;
            if (b.reader.is_none() || stuck)
                && b.tried.is_none_or(|x| t.saturating_sub(x) >= REOPEN_NS)
            {
                b.tried = Some(t);
                if let Ok(r) = StatusReader::open(&b.name) {
                    b.reader = Some(r);
                }
            }
            let hb = b.reader.as_ref().and_then(|r| r.heartbeat().ok());
            let key = hb.map(|h| (h.pid, h.count));
            if b.last != Some(key) {
                b.last = Some(key);
                b.moved_at = t;
                writeln!(w, "{}", row(t, b.role, hb.as_ref())).map_err(|e| e.to_string())?;
            }
        }
        w.flush().map_err(|e| e.to_string())?;
        if end.is_some_and(|e| t >= e) {
            return Ok(());
        }
        let spent = now().0.saturating_sub(t);
        let p = period.as_nanos() as u64;
        if spent < p {
            std::thread::sleep(Duration::from_nanos(p - spent));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::time::{FrameId, MonoNs, RunId};

    #[test]
    fn sample_rows_have_the_header_columns() {
        let cols = header().split(',').count();
        assert_eq!(cols, 8 + STATUS_COUNTERS);
        let mut counters = [0u64; STATUS_COUNTERS];
        counters[9] = 77;
        let hb = Heartbeat {
            pid: 5,
            run: RunId(9),
            state: 2,
            count: 3,
            last_frame: Some(FrameId(41)),
            at: MonoNs(1000),
            started: MonoNs(1),
            counters,
        };
        let r = row(1234, "ren", Some(&hb));
        assert_eq!(r.split(',').count(), cols);
        assert!(r.starts_with("1234,ren,5,9,2,3,41,1000,0,"), "{r}");
        assert!(r.contains(",77,"), "{r}");
        let absent = row(1, "vid", None);
        assert_eq!(absent.split(',').count(), cols);
        assert!(absent.starts_with("1,vid,,"));
        let none_frame = row(
            2,
            "ctl",
            Some(&Heartbeat {
                last_frame: None,
                ..hb
            }),
        );
        assert!(
            none_frame.starts_with("2,ctl,5,9,2,3,,1000,"),
            "{none_frame}"
        );
    }
}
