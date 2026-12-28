//! The supervisor's event log (D-067 e): one JSON object per line, to
//! stderr (the unit's journal) and appended to the optional events file.
//! Every line has `t_ns` (`CLOCK_MONOTONIC`, the clock of every heartbeat
//! and of `notele-supervisor clock`) and `event`; the rest depends on the
//! event (`role`, `channel`, `pid`, `reason`, `exit`, times in ms).
//!
//! A write that fails is counted and dropped, never retried and never
//! fatal: the log must not stop the supervisor.

use std::fmt::Write as _;
use std::fs::File;
use std::io::Write as _;
use std::path::Path;

/// One event line under construction.
#[derive(Clone, Debug)]
pub struct EventLine {
    buf: String,
}

impl EventLine {
    pub fn new(t_ns: u64, event: &str) -> EventLine {
        let mut buf = String::with_capacity(160);
        let _ = write!(buf, "{{\"t_ns\":{t_ns},\"event\":\"{}\"", escape(event));
        EventLine { buf }
    }

    pub fn str(mut self, key: &str, v: &str) -> EventLine {
        let _ = write!(self.buf, ",\"{key}\":\"{}\"", escape(v));
        self
    }

    pub fn num(mut self, key: &str, v: u64) -> EventLine {
        let _ = write!(self.buf, ",\"{key}\":{v}");
        self
    }

    /// `ns` as milliseconds with three decimals.
    pub fn ms(mut self, key: &str, ns: u64) -> EventLine {
        let _ = write!(
            self.buf,
            ",\"{key}\":{}.{:03}",
            ns / 1_000_000,
            (ns / 1_000) % 1_000
        );
        self
    }

    pub fn finish(mut self) -> String {
        self.buf.push('}');
        self.buf
    }
}

/// JSON string escaping (quotes, backslashes and control characters).
pub fn escape(s: &str) -> String {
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

/// Where the lines go.
#[derive(Debug, Default)]
pub struct EventLog {
    file: Option<File>,
    /// Lines that could not be written to the file.
    pub file_failures: u64,
    /// Lines kept in memory (tests); `None` = not kept.
    pub kept: Option<Vec<String>>,
    pub to_stderr: bool,
}

impl EventLog {
    /// Opens `path` for appending (created if missing). An error opening it
    /// is returned so the caller can say so; the log then goes to stderr
    /// only.
    pub fn open(path: Option<&Path>) -> (EventLog, Option<String>) {
        let mut log = EventLog {
            to_stderr: true,
            ..EventLog::default()
        };
        let Some(p) = path else {
            return (log, None);
        };
        match std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
        {
            Ok(f) => {
                log.file = Some(f);
                (log, None)
            }
            Err(e) => (log, Some(format!("events file {}: {e}", p.display()))),
        }
    }

    /// A log that keeps its lines in memory only (tests).
    pub fn memory() -> EventLog {
        EventLog {
            kept: Some(Vec::new()),
            ..EventLog::default()
        }
    }

    pub fn emit(&mut self, line: EventLine) {
        let s = line.finish();
        if self.to_stderr {
            let _ = writeln!(std::io::stderr(), "{s}");
        }
        if let Some(f) = self.file.as_mut()
            && writeln!(f, "{s}").is_err()
        {
            self.file_failures += 1;
        }
        if let Some(k) = self.kept.as_mut() {
            k.push(s);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_lines_are_json() {
        let l = EventLine::new(12, "exit")
            .str("role", "render")
            .num("channel", 1)
            .str("reason", "say \"hi\"\n")
            .ms("run_ms", 1_234_567)
            .finish();
        assert_eq!(
            l,
            "{\"t_ns\":12,\"event\":\"exit\",\"role\":\"render\",\"channel\":1,\"reason\":\"say \\\"hi\\\"\\n\",\"run_ms\":1.234}"
        );
        assert_eq!(escape("a\u{1}b\\"), "a\\u0001b\\\\");
        let mut log = EventLog::memory();
        log.emit(EventLine::new(1, "start"));
        assert_eq!(
            log.kept.as_deref(),
            Some(&["{\"t_ns\":1,\"event\":\"start\"}".to_owned()][..])
        );
    }

    #[test]
    fn events_file_is_appended() {
        let dir = std::env::temp_dir().join(format!("ntl-ev-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("ev.jsonl");
        let _ = std::fs::remove_file(&p);
        for k in 0..2 {
            let (mut log, err) = EventLog::open(Some(&p));
            assert_eq!(err, None);
            log.to_stderr = false;
            log.emit(EventLine::new(k, "start"));
        }
        let text = std::fs::read_to_string(&p).unwrap();
        assert_eq!(text.lines().count(), 2, "{text}");
        let (_, err) = EventLog::open(Some(&dir.join("no/such/dir/ev.jsonl")));
        assert!(err.is_some_and(|e| e.contains("events file")));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
