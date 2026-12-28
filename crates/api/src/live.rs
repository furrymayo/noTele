//! Control's live take state (D-067 i, SPEC §15 row C1): which graphics are
//! taken and the output mode, saved to the `[state] file` after every
//! request that changes them and restored at start, so a control process
//! that crashed or hung and was restarted by the supervisor leaves the
//! graphics as they are.
//!
//! The file is one JSON object:
//!
//! ```json
//! {"format":"notele-control-state","version":1,"show":"Floor logo",
//!  "show_digest":"<64 hex>","taken":[1301],"output":"normal"}
//! ```
//!
//! It is written whole to a temporary file in the same directory, synced,
//! and renamed over the old one (then the directory is synced where the
//! system allows), so a reader sees the old file or the new one, never part
//! of one. It is restored only when the show control has loaded (autoload)
//! has the same name and digest ([`crate::show::LoadedShow::digest`]);
//! anything else is refused with the reason, raises `state_not_restored`,
//! and the file is then overwritten with the state control starts in, so a
//! stale take can never come back at a later start. Game state, undo and
//! the rest of persistence are M5-01's.

use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::show::hex;
use crate::state::{Control, OutputMode};

pub const FORMAT: &str = "notele-control-state";
pub const VERSION: u64 = 1;
/// Largest state file read, bytes (a show has at most a few hundred
/// graphics).
pub const MAX_FILE_BYTES: u64 = 64 * 1024;

/// The saved state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveState {
    pub show: String,
    pub show_digest: [u8; 32],
    /// Taken graphic ids, ascending.
    pub taken: Vec<u32>,
    pub output: OutputMode,
}

impl LiveState {
    /// The state of `control` now; `None` with no show loaded (nothing can
    /// be taken).
    pub fn of(control: &Control) -> Option<LiveState> {
        let show = control.show()?;
        Some(LiveState {
            show: show.name.clone(),
            show_digest: show.digest,
            taken: control.taken().iter().map(|g| g.0).collect(),
            output: control.output(),
        })
    }

    pub fn to_json(&self) -> String {
        json!({
            "format": FORMAT,
            "version": VERSION,
            "show": self.show,
            "show_digest": hex(&self.show_digest),
            "taken": self.taken,
            "output": self.output.as_str(),
        })
        .to_string()
    }

    /// Parses a state file's text; any deviation from the format refuses
    /// the whole file.
    pub fn from_json(text: &str) -> Result<LiveState, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        let o = v.as_object().ok_or("not a JSON object")?;
        for k in o.keys() {
            if !matches!(
                k.as_str(),
                "format" | "version" | "show" | "show_digest" | "taken" | "output"
            ) {
                return Err(format!("unknown key `{k}`"));
            }
        }
        if o.get("format").and_then(Value::as_str) != Some(FORMAT) {
            return Err(format!("format is not \"{FORMAT}\""));
        }
        if o.get("version").and_then(Value::as_u64) != Some(VERSION) {
            return Err(format!("version is not {VERSION}"));
        }
        let show = o
            .get("show")
            .and_then(Value::as_str)
            .ok_or("show: expected a string")?
            .to_owned();
        let digest_hex = o
            .get("show_digest")
            .and_then(Value::as_str)
            .ok_or("show_digest: expected a string")?;
        let show_digest = unhex32(digest_hex).ok_or("show_digest: expected 64 hex digits")?;
        let mut taken = Vec::new();
        for t in o
            .get("taken")
            .and_then(Value::as_array)
            .ok_or("taken: expected an array")?
        {
            let id = t
                .as_u64()
                .and_then(|n| u32::try_from(n).ok())
                .ok_or("taken: expected graphic ids (0 to 4294967295)")?;
            taken.push(id);
        }
        taken.sort_unstable();
        taken.dedup();
        let output = match o.get("output").and_then(Value::as_str) {
            Some("normal") => OutputMode::Normal,
            Some("clean") => OutputMode::Clean,
            _ => return Err("output: expected \"normal\" or \"clean\"".to_owned()),
        };
        if output == OutputMode::Clean && !taken.is_empty() {
            return Err(
                "output is clean but graphics are taken (clean takes every graphic out)".to_owned(),
            );
        }
        Ok(LiveState {
            show,
            show_digest,
            taken,
            output,
        })
    }
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
    }
    Some(out)
}

/// Reads the state file. `Ok(None)`: there is none yet.
pub fn read(path: &Path) -> Result<Option<LiveState>, String> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    if meta.len() > MAX_FILE_BYTES {
        return Err(format!(
            "{}: {} bytes, above the {MAX_FILE_BYTES} a state file can be",
            path.display(),
            meta.len()
        ));
    }
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    LiveState::from_json(&text)
        .map(Some)
        .map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes `bytes` to `path` atomically: a temporary file in the same
/// directory, written and synced, renamed over `path`, then the directory
/// synced (best effort: not every system can sync a directory).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let name = path
        .file_name()
        .ok_or_else(|| format!("{}: not a file path", path.display()))?;
    let dir = match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    };
    let tmp = dir.join(format!(
        ".{}.tmp-{}",
        name.to_string_lossy(),
        std::process::id()
    ));
    let written = (|| -> std::io::Result<()> {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{}: {e}", path.display()));
    }
    if let Ok(d) = File::open(&dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Tracks which state the hub last handed out for saving (under the hub
/// lock), so every change is saved once, in order.
#[derive(Clone, Debug, Default)]
pub struct LiveTrack {
    generation: u64,
    last: Option<LiveState>,
}

impl LiveTrack {
    /// The state to save if it changed since the last call: its
    /// generation (rising) and content.
    pub fn change(&mut self, control: &Control) -> Option<(u64, LiveState)> {
        let now = LiveState::of(control)?;
        if self.last.as_ref() == Some(&now) {
            return None;
        }
        self.generation += 1;
        self.last = Some(now.clone());
        Some((self.generation, now))
    }

    /// Marks the current state as saved without a change (after a restore:
    /// the file already holds it).
    pub fn settle(&mut self, control: &Control) {
        self.last = LiveState::of(control);
    }

    /// Forgets the last state, so the next [`LiveTrack::change`] hands the
    /// current one out again (a retry after a failed write).
    pub fn forget(&mut self) {
        self.last = None;
    }
}

/// Writes the states it is handed, newest generation only (two request
/// threads may finish their writes out of order). Lives behind its own
/// lock, never the hub's.
#[derive(Debug)]
pub struct StateSaver {
    pub path: PathBuf,
    written: u64,
}

impl StateSaver {
    pub fn new(path: PathBuf) -> StateSaver {
        StateSaver { path, written: 0 }
    }

    /// Writes `state` unless a newer generation was written already.
    /// `Ok(false)`: skipped as older.
    pub fn save(&mut self, generation: u64, state: &LiveState) -> Result<bool, String> {
        if generation <= self.written {
            return Ok(false);
        }
        write_atomic(&self.path, state.to_json().as_bytes())?;
        self.written = generation;
        Ok(true)
    }
}

/// What the start-up restore did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restore {
    /// No state file yet (a first start).
    NoFile,
    /// Restored; the text says what.
    Restored(String),
    /// Not restored, and why (`state_not_restored` raised).
    Refused(String),
}

/// Reads `path` and restores it onto `control` (after the autoload show).
pub fn restore(control: &mut Control, path: &Path, now_ms: u64) -> Restore {
    match read(path) {
        Ok(None) => Restore::NoFile,
        Ok(Some(s)) => match control.restore_live(now_ms, &s) {
            Ok(what) => Restore::Restored(what),
            Err(why) => {
                control.note_not_restored(now_ms, why.clone());
                Restore::Refused(why)
            }
        },
        Err(why) => {
            let why = format!("state file unreadable: {why}");
            control.note_not_restored(now_ms, why.clone());
            Restore::Refused(why)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::show;
    use notele_core::scene::GraphicId;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notele-live-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn taken(c: &Control) -> Vec<u32> {
        c.taken().iter().map(|g| g.0).collect()
    }

    #[test]
    fn live_state_round_trips_through_the_file() {
        let d = dir("rt");
        let p = d.join("state.json");
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        let s = LiveState::of(&c).unwrap();
        assert_eq!(s.taken, [1002]);
        let mut saver = StateSaver::new(p.clone());
        assert_eq!(saver.save(1, &s), Ok(true));
        // An older generation finishing later never overwrites a newer one.
        let older = LiveState {
            taken: Vec::new(),
            ..s.clone()
        };
        assert_eq!(saver.save(1, &older), Ok(false));
        assert_eq!(read(&p).unwrap(), Some(s.clone()));
        // A restarted control with the same show gets the take back.
        let mut c2 = Control::new(0);
        c2.load_show(1, show(), None).unwrap();
        let r = restore(&mut c2, &p, 3);
        assert!(
            matches!(r, Restore::Restored(ref w) if w.contains("1002")),
            "{r:?}"
        );
        assert_eq!(taken(&c2), [1002]);
        assert!(c2.alarms(3).iter().all(|a| a.code != "state_not_restored"));
        // Clean round trips too, and then nothing is taken.
        c.clean(4);
        let s = LiveState::of(&c).unwrap();
        assert_eq!(saver.save(2, &s), Ok(true));
        let mut c3 = Control::new(0);
        c3.load_show(1, show(), None).unwrap();
        assert!(matches!(restore(&mut c3, &p, 5), Restore::Restored(_)));
        assert_eq!(c3.output(), OutputMode::Clean);
        assert!(c3.taken().is_empty());
        // No file: nothing to restore and no alarm.
        let mut c4 = Control::new(0);
        c4.load_show(1, show(), None).unwrap();
        assert_eq!(restore(&mut c4, &d.join("none.json"), 1), Restore::NoFile);
        assert!(c4.alarms(1).iter().all(|a| a.code != "state_not_restored"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_state_of_another_show_or_digest_is_refused() {
        let d = dir("mm");
        let p = d.join("state.json");
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, None, None).unwrap();
        let s = LiveState::of(&c).unwrap();
        for (what, other) in [
            (
                "another show",
                LiveState {
                    show: "Other".into(),
                    ..s.clone()
                },
            ),
            (
                "another digest",
                LiveState {
                    show_digest: [8; 32],
                    ..s.clone()
                },
            ),
            (
                "an unknown graphic",
                LiveState {
                    taken: vec![1001, 9999],
                    ..s.clone()
                },
            ),
        ] {
            write_atomic(&p, other.to_json().as_bytes()).unwrap();
            let mut c2 = Control::new(0);
            c2.load_show(1, show(), None).unwrap();
            let r = restore(&mut c2, &p, 3);
            assert!(matches!(r, Restore::Refused(_)), "{what}: {r:?}");
            assert!(c2.taken().is_empty(), "{what}");
            let al = c2.alarms(3);
            let a = al.iter().find(|a| a.code == "state_not_restored");
            assert!(a.is_some(), "{what}: {al:?}");
            // The operator's next press clears it.
            c2.take(4, Some(GraphicId(1001)), None).unwrap();
            assert!(c2.alarms(4).iter().all(|a| a.code != "state_not_restored"));
        }
        // No show loaded at all (autoload refused): refused, nothing taken.
        let mut c3 = Control::new(0);
        write_atomic(&p, s.to_json().as_bytes()).unwrap();
        assert!(
            matches!(restore(&mut c3, &p, 1), Restore::Refused(ref w) if w.contains("no show"))
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_corrupt_state_file_is_refused() {
        let d = dir("bad");
        let p = d.join("state.json");
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, None, None).unwrap();
        let good = LiveState::of(&c).unwrap().to_json();
        let cut = &good[..good.len() / 2];
        let other_format = good.replace(FORMAT, "notele-other");
        let extra_key = good.replacen('{', "{\"x\":1,", 1);
        let clean_and_taken = good.replace("\"normal\"", "\"clean\"");
        let short_digest = good.replacen("\"show_digest\":\"07", "\"show_digest\":\"7", 1);
        for (what, text) in [
            ("truncated", cut),
            ("empty", ""),
            ("another format", other_format.as_str()),
            ("an unknown key", extra_key.as_str()),
            ("clean with graphics taken", clean_and_taken.as_str()),
            ("a short digest", short_digest.as_str()),
            ("not an object", "[1, 2]"),
        ] {
            std::fs::write(&p, text).unwrap();
            let mut c2 = Control::new(0);
            c2.load_show(1, show(), None).unwrap();
            let r = restore(&mut c2, &p, 3);
            assert!(
                matches!(r, Restore::Refused(ref w) if w.contains("unreadable")),
                "{what}: {r:?}"
            );
            assert!(c2.taken().is_empty(), "{what}");
            assert!(
                c2.alarms(3).iter().any(|a| a.code == "state_not_restored"),
                "{what}"
            );
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A reader never sees part of a file: every read while writes of
    /// different sizes go on parses whole, and a temporary file left by a
    /// write that never finished (a crash before the rename) changes
    /// nothing.
    #[test]
    fn state_writes_are_atomic() {
        let d = dir("atomic");
        let p = d.join("state.json");
        let mk = |n: u32| LiveState {
            show: "x".repeat((n % 200) as usize + 1),
            show_digest: [n as u8; 32],
            taken: (0..n % 50).collect(),
            output: OutputMode::Normal,
        };
        write_atomic(&p, mk(0).to_json().as_bytes()).unwrap();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader = {
            let (p, stop) = (p.clone(), stop.clone());
            std::thread::spawn(move || {
                let mut reads = 0u32;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    match read(&p) {
                        Ok(Some(_)) => reads += 1,
                        other => panic!("read {reads}: {other:?}"),
                    }
                }
                reads
            })
        };
        let mut saver = StateSaver::new(p.clone());
        for n in 1..300u32 {
            assert_eq!(saver.save(u64::from(n), &mk(n)), Ok(true));
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let reads = reader.join().unwrap();
        assert!(reads > 0);
        assert_eq!(read(&p).unwrap(), Some(mk(299)));
        // A write that died before its rename leaves only its temporary.
        std::fs::write(d.join(".state.json.tmp-1"), "{\"format\":").unwrap();
        assert_eq!(read(&p).unwrap(), Some(mk(299)));
        // Nothing but the file and that leftover in the directory.
        let names: Vec<String> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names.len(), 2, "{names:?}");
        // A directory that cannot be written: an error naming the path.
        let e = write_atomic(&d.join("no/such/dir/state.json"), b"{}").unwrap_err();
        assert!(e.contains("state.json"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_restored_take_is_not_held_by_gpu_settling() {
        use crate::gpu::{GpuSampler, GpuWatch};
        use std::time::Duration;
        let watch = GpuWatch {
            sampler: GpuSampler::NvidiaSmi { gpu: 0 },
            min_mem_clock_mhz: 6000,
            refuse_take: true,
            period: Duration::from_secs(2),
            settle: Duration::from_secs(10),
        };
        let mut c = Control::new(0);
        c.set_gpu_watch(Some(watch.clone()));
        c.load_show(1, show(), None).unwrap();
        // Fresh start: no reading, no render yet: a new TAKE is held.
        assert_eq!(
            c.take(2, Some(GraphicId(1001)), None).map_err(|e| e.code()),
            Err("gpu_settling")
        );
        let saved = LiveState {
            show: "Test".into(),
            show_digest: [7; 32],
            taken: vec![1001],
            output: OutputMode::Normal,
        };
        // The restored take is on air at once: it already was.
        let what = c.restore_live(3, &saved).unwrap();
        assert!(what.contains("1001"), "{what}");
        assert_eq!(taken(&c), [1001]);
        assert!(
            c.snapshot()
                .graphics
                .iter()
                .any(|g| g.id == GraphicId(1001) && g.taken)
        );
        // Anything else still is held: the other graphic's TAKE.
        assert_eq!(
            c.take(4, Some(GraphicId(1002)), None).map_err(|e| e.code()),
            Err("gpu_settling")
        );
        // And the track sees the restored state as saved already.
        let mut t = LiveTrack::default();
        t.settle(&c);
        assert_eq!(t.change(&c), None);
        c.out(5, None, None).unwrap();
        let (g, s) = t.change(&c).unwrap();
        assert_eq!((g, s.taken.len()), (1, 0));
        assert_eq!(t.change(&c), None);
        t.forget();
        assert_eq!(t.change(&c).map(|(g, _)| g), Some(2));
    }
}
