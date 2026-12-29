//! Control's live take state (D-068 i, SPEC §15 row C1): which graphics are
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
//! With no show loaded it is a tombstone, `"show":null,"show_digest":null`,
//! nothing taken and the output mode: restoring it restores the output mode
//! only (review r3 F9).
//!
//! It is written whole to a temporary file in the same directory, synced,
//! renamed over the old one, and the directory synced (on Linux a failed
//! directory sync fails the save, F10), so a reader sees the old file or the
//! new one, never part of one. It is restored only when the show control
//! has loaded (autoload) has the same name and digest
//! ([`crate::show::LoadedShow::digest`]); anything else is refused with the
//! reason, raises `state_not_restored`, and a tombstone is written over it,
//! so a stale take can never come back at a later start.
//!
//! **Fail closed (review r3 F1).** A save that fails must never leave an
//! older, more-on-air state restorable: the saver then removes the state
//! file and sets a **restore latch**, a small file on another filesystem
//! that survives a control crash but not a reboot (`[state] latch`, default
//! under `$XDG_RUNTIME_DIR`, else `/dev/shm`). While the latch exists no
//! start restores anything; it is removed only after a later save has fully
//! succeeded (directory sync included). Game state, undo and the rest of
//! persistence are M5-01's.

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

/// The show a state was saved for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedShow {
    pub name: String,
    pub digest: [u8; 32],
}

/// The saved state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveState {
    /// `None`: a tombstone (no show loaded): nothing taken, the output mode.
    pub show: Option<SavedShow>,
    /// Taken graphic ids, ascending.
    pub taken: Vec<u32>,
    pub output: OutputMode,
}

impl LiveState {
    /// The state of `control` now; a tombstone with no show loaded.
    pub fn of(control: &Control) -> LiveState {
        match control.show() {
            Some(show) => LiveState {
                show: Some(SavedShow {
                    name: show.name.clone(),
                    digest: show.digest,
                }),
                taken: control.taken().iter().map(|g| g.0).collect(),
                output: control.output(),
            },
            None => LiveState::tombstone(control.output()),
        }
    }

    /// No show, nothing taken, `output` (F9).
    pub fn tombstone(output: OutputMode) -> LiveState {
        LiveState {
            show: None,
            taken: Vec::new(),
            output,
        }
    }

    pub fn to_json(&self) -> String {
        json!({
            "format": FORMAT,
            "version": VERSION,
            "show": self.show.as_ref().map(|s| s.name.clone()),
            "show_digest": self.show.as_ref().map(|s| hex(&s.digest)),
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
        let show = match (o.get("show"), o.get("show_digest")) {
            (Some(Value::Null), Some(Value::Null)) => None,
            (Some(Value::String(name)), Some(Value::String(d))) => Some(SavedShow {
                name: name.clone(),
                digest: unhex32(d).ok_or("show_digest: expected 64 hex digits")?,
            }),
            _ => {
                return Err(
                    "show and show_digest: expected two strings, or two nulls (no show)".to_owned(),
                );
            }
        };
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
        if show.is_none() && !taken.is_empty() {
            return Err("no show but graphics are taken".to_owned());
        }
        Ok(LiveState {
            show,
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

fn parent_dir(path: &Path) -> PathBuf {
    match path.parent() {
        Some(d) if !d.as_os_str().is_empty() => d.to_path_buf(),
        _ => PathBuf::from("."),
    }
}

/// Syncs a directory, so a rename or unlink in it is durable.
pub fn sync_dir(dir: &Path) -> std::io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Whether a directory sync's failure fails the save (F10): on Linux, the
/// target, it does; on other systems (the macOS development hosts) a
/// directory cannot always be synced and its result is ignored.
pub const DIR_SYNC_REQUIRED: bool = cfg!(target_os = "linux");

/// [`write_atomic`] with the directory sync given (the test seam of F10).
pub fn write_atomic_with(
    path: &Path,
    bytes: &[u8],
    sync: impl Fn(&Path) -> std::io::Result<()>,
) -> Result<(), String> {
    let name = path
        .file_name()
        .ok_or_else(|| format!("{}: not a file path", path.display()))?;
    let dir = parent_dir(path);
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
    match sync(&dir) {
        Err(e) if DIR_SYNC_REQUIRED => Err(format!(
            "{}: written, but its directory could not be synced: {e}",
            path.display()
        )),
        // Not Linux: ignored on purpose (the comment on DIR_SYNC_REQUIRED).
        _ => Ok(()),
    }
}

/// Writes `bytes` to `path` atomically: a temporary file in the same
/// directory, written and synced, renamed over `path`, then the directory
/// synced (required on Linux, F10).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    write_atomic_with(path, bytes, sync_dir)
}

/// Removes `path` (absent is fine) and syncs its directory (required on
/// Linux).
pub fn remove_durably(path: &Path) -> Result<(), String> {
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    match sync_dir(&parent_dir(path)) {
        Err(e) if DIR_SYNC_REQUIRED => Err(format!(
            "{}: removed, but its directory could not be synced: {e}",
            path.display()
        )),
        _ => Ok(()),
    }
}

/// The file operations of a save: the seam where tests inject failures.
pub trait StateFs: Send + std::fmt::Debug {
    /// Replaces `path` atomically and durably ([`write_atomic`]).
    fn replace(&mut self, path: &Path, bytes: &[u8]) -> Result<(), String>;
    /// Removes `path` durably ([`remove_durably`]).
    fn remove(&mut self, path: &Path) -> Result<(), String>;
}

/// The real file system.
#[derive(Debug, Default)]
pub struct RealFs;

impl StateFs for RealFs {
    fn replace(&mut self, path: &Path, bytes: &[u8]) -> Result<(), String> {
        write_atomic(path, bytes)
    }
    fn remove(&mut self, path: &Path) -> Result<(), String> {
        remove_durably(path)
    }
}

/// The default restore latch of a state file: `notele-<file stem>.unsafe`
/// in `$XDG_RUNTIME_DIR`, else `/dev/shm` (tmpfs on Linux: survives a
/// control crash, not a reboot), else, on development hosts without
/// either, the temporary directory.
pub fn default_latch(state_file: &Path) -> PathBuf {
    let stem = state_file
        .file_stem()
        .map_or("state".into(), |s| s.to_string_lossy().into_owned());
    let name = format!("notele-{stem}.unsafe");
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join(name);
    }
    let shm = Path::new("/dev/shm");
    if shm.is_dir() {
        return shm.join(name);
    }
    std::env::temp_dir().join(name)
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
        let now = LiveState::of(control);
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
        self.last = Some(LiveState::of(control));
    }

    /// Forgets the last state, so the next [`LiveTrack::change`] hands the
    /// current one out again (a retry after a failed write).
    pub fn forget(&mut self) {
        self.last = None;
    }
}

/// Writes the states it is handed, newest generation only (two request
/// threads may finish their writes out of order). Lives behind its own
/// lock, never the hub's. Fails closed (F1): a failed save removes the old
/// file and sets the restore latch; a later full save removes the latch.
#[derive(Debug)]
pub struct StateSaver {
    pub path: PathBuf,
    pub latch: PathBuf,
    written: u64,
    fs: Box<dyn StateFs>,
}

impl StateSaver {
    pub fn new(path: PathBuf, latch: PathBuf) -> StateSaver {
        StateSaver::with_fs(path, latch, Box::new(RealFs))
    }

    pub fn with_fs(path: PathBuf, latch: PathBuf, fs: Box<dyn StateFs>) -> StateSaver {
        StateSaver {
            path,
            latch,
            written: 0,
            fs,
        }
    }

    /// Writes `state` unless a newer generation was written already.
    /// `Ok(false)`: skipped as older. An `Err` says what failed and what
    /// was done about it (the file removed, the latch set), for the
    /// `state_not_saved` alarm.
    pub fn save(&mut self, generation: u64, state: &LiveState) -> Result<bool, String> {
        if generation <= self.written {
            return Ok(false);
        }
        if let Err(e) = self.fs.replace(&self.path, state.to_json().as_bytes()) {
            return Err(self.fail_closed(e));
        }
        self.written = generation;
        if self.latch.exists() {
            self.fs.remove(&self.latch).map_err(|e| {
                format!(
                    "the state was saved, but the restore latch could not be removed ({e}): a restart restores nothing"
                )
            })?;
        }
        Ok(true)
    }

    /// Writes `state` now, whatever was written before (the tombstone of a
    /// refused restore at start).
    pub fn save_now(&mut self, state: &LiveState) -> Result<(), String> {
        let g = self.written.saturating_add(1);
        self.save(g, state).map(|_| ())
    }

    fn fail_closed(&mut self, error: String) -> String {
        let mut msg = error;
        match self.fs.remove(&self.path) {
            Ok(()) => msg.push_str("; the previous state file was removed"),
            Err(e) => msg.push_str(&format!(
                "; the previous state file could not be removed either ({e})"
            )),
        }
        let note = format!("a live-state save failed: {msg}\n");
        match self.fs.replace(&self.latch, note.as_bytes()) {
            Ok(()) => msg.push_str(&format!(
                "; restore latch {} set: a restart restores nothing until a save succeeds",
                self.latch.display()
            )),
            Err(e) => msg.push_str(&format!(
                "; the restore latch {} could not be set ({e})",
                self.latch.display()
            )),
        }
        msg
    }
}

/// What the start-up restore did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restore {
    /// No state file yet (a first start).
    NoFile,
    /// Restored; the text says what.
    Restored(String),
    /// Not restored, and why (`state_not_restored` raised). The caller
    /// writes a tombstone over the file ([`StateSaver::save_now`]).
    Refused(String),
}

/// Reads `path` and restores it onto `control` (after the autoload show),
/// unless the restore latch `latch` is set (F1).
pub fn restore(control: &mut Control, path: &Path, latch: &Path, now_ms: u64) -> Restore {
    let refuse = |control: &mut Control, why: String| {
        control.note_not_restored(now_ms, why.clone());
        Restore::Refused(why)
    };
    if latch.exists() {
        return refuse(
            control,
            format!(
                "the restore latch {} is set: a save failed before this start, so the file may be older than what was on air",
                latch.display()
            ),
        );
    }
    match read(path) {
        Ok(None) => Restore::NoFile,
        Ok(Some(s)) => match control.restore_live(now_ms, &s) {
            Ok(what) => Restore::Restored(what),
            Err(why) => refuse(control, why),
        },
        Err(why) => refuse(control, format!("state file unreadable: {why}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::tests::show;
    use notele_core::scene::GraphicId;
    use std::sync::{Arc, Mutex};

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("notele-live-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn taken(c: &Control) -> Vec<u32> {
        c.taken().iter().map(|g| g.0).collect()
    }

    fn of_show(c: &Control) -> SavedShow {
        LiveState::of(c).show.unwrap()
    }

    fn saver(d: &Path) -> StateSaver {
        StateSaver::new(d.join("state.json"), d.join("latch/state.unsafe"))
    }

    fn latch_dir(d: &Path) -> PathBuf {
        let l = d.join("latch");
        std::fs::create_dir_all(&l).unwrap();
        l.join("state.unsafe")
    }

    /// The real file system, with the operations on chosen paths failing.
    #[derive(Debug, Clone, Default)]
    struct FaultFs {
        fail_replace: Arc<Mutex<Vec<PathBuf>>>,
        fail_remove: Arc<Mutex<Vec<PathBuf>>>,
    }

    impl StateFs for FaultFs {
        fn replace(&mut self, path: &Path, bytes: &[u8]) -> Result<(), String> {
            if self.fail_replace.lock().unwrap().iter().any(|p| p == path) {
                return Err(format!("{}: injected write failure", path.display()));
            }
            write_atomic(path, bytes)
        }
        fn remove(&mut self, path: &Path) -> Result<(), String> {
            if self.fail_remove.lock().unwrap().iter().any(|p| p == path) {
                return Err(format!("{}: injected unlink failure", path.display()));
            }
            remove_durably(path)
        }
    }

    /// F1 (review r3): a TAKE saved, the OUT's save fails, control dies: the
    /// next control on the same show does not put the graphic back on air;
    /// the latch is set, and cleared by the next good save.
    #[test]
    fn a_failed_out_save_never_lets_the_take_come_back() {
        let d = dir("f1");
        let p = d.join("state.json");
        let latch = latch_dir(&d);
        let fs = FaultFs::default();
        let mut sv = StateSaver::with_fs(p.clone(), latch.clone(), Box::new(fs.clone()));
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        let mut track = LiveTrack::default();
        let (g, s) = track.change(&c).unwrap();
        assert_eq!(sv.save(g, &s), Ok(true));
        c.out(3, None, None).unwrap();
        let (g, s) = track.change(&c).unwrap();
        fs.fail_replace.lock().unwrap().push(p.clone());
        let e = sv.save(g, &s).unwrap_err();
        assert!(e.contains("injected write failure"), "{e}");
        assert!(e.contains("previous state file was removed"), "{e}");
        assert!(e.contains("restore latch") && e.contains("set"), "{e}");
        assert!(!p.exists(), "the old, more-on-air file is still there");
        assert!(latch.exists());
        // Control dies; the next one on the same show.
        let mut c2 = Control::new(0);
        c2.load_show(1, show(), None).unwrap();
        let r = restore(&mut c2, &p, &latch, 4);
        assert!(
            matches!(r, Restore::Refused(ref w) if w.contains("restore latch")),
            "{r:?}"
        );
        assert!(
            c2.taken().is_empty(),
            "F1: the OUT that failed to save came back as TAKE {:?}",
            taken(&c2)
        );
        assert!(c2.alarms(4).iter().any(|a| a.code == "state_not_restored"));
        // The latch is cleared by the next save that fully succeeds.
        fs.fail_replace.lock().unwrap().clear();
        assert_eq!(sv.save(10, &LiveState::of(&c2)), Ok(true));
        assert!(!latch.exists());
        let mut c3 = Control::new(0);
        c3.load_show(1, show(), None).unwrap();
        assert!(matches!(
            restore(&mut c3, &p, &latch, 5),
            Restore::Restored(_)
        ));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// F1 when even the unlink fails: the latch alone refuses the restore;
    /// when both fail the error says so (the alarm's text).
    #[test]
    fn a_failed_unlink_or_latch_is_named() {
        let d = dir("f1b");
        let p = d.join("state.json");
        let latch = latch_dir(&d);
        let fs = FaultFs::default();
        let mut sv = StateSaver::with_fs(p.clone(), latch.clone(), Box::new(fs.clone()));
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, None, None).unwrap();
        assert_eq!(sv.save(1, &LiveState::of(&c)), Ok(true));
        c.out(3, None, None).unwrap();
        fs.fail_replace.lock().unwrap().push(p.clone());
        fs.fail_remove.lock().unwrap().push(p.clone());
        let e = sv.save(2, &LiveState::of(&c)).unwrap_err();
        assert!(e.contains("could not be removed either"), "{e}");
        assert!(p.exists() && latch.exists());
        let mut c2 = Control::new(0);
        c2.load_show(1, show(), None).unwrap();
        assert!(matches!(
            restore(&mut c2, &p, &latch, 4),
            Restore::Refused(_)
        ));
        assert!(c2.taken().is_empty());
        // Both fail: the old file stays and nothing marks it; the text says so.
        std::fs::remove_file(&latch).unwrap();
        fs.fail_replace.lock().unwrap().push(latch.clone());
        let e = sv.save(3, &LiveState::of(&c)).unwrap_err();
        assert!(
            e.contains("could not be removed either") && e.contains("could not be set"),
            "{e}"
        );
        // A latch that cannot be removed after a good save: an error too.
        fs.fail_replace.lock().unwrap().clear();
        fs.fail_remove.lock().unwrap().clear();
        std::fs::write(&latch, "x").unwrap();
        fs.fail_remove.lock().unwrap().push(latch.clone());
        let e = sv.save(4, &LiveState::of(&c)).unwrap_err();
        assert!(e.contains("restore latch could not be removed"), "{e}");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// F1 through the real file system: the directory turns read-only, the
    /// OUT's save and the unlink fail, the latch (elsewhere) still refuses.
    #[cfg(unix)]
    #[test]
    fn a_read_only_state_directory_fails_closed() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("f1ro");
        let sd = d.join("state");
        std::fs::create_dir_all(&sd).unwrap();
        let p = sd.join("state.json");
        let latch = latch_dir(&d);
        let mut sv = StateSaver::new(p.clone(), latch.clone());
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(sv.save(1, &LiveState::of(&c)), Ok(true));
        c.out(3, None, None).unwrap();
        let mode = |m| std::fs::set_permissions(&sd, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        let r = sv.save(2, &LiveState::of(&c));
        mode(0o755);
        if r.is_ok() {
            // Running as root: the permission does not stop the write.
            let _ = std::fs::remove_dir_all(&d);
            return;
        }
        let mut c2 = Control::new(0);
        c2.load_show(1, show(), None).unwrap();
        let _ = restore(&mut c2, &p, &latch, 4);
        assert!(c2.taken().is_empty(), "the TAKE came back {:?}", taken(&c2));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// F10: on Linux a failed directory sync after the rename fails the
    /// save; elsewhere it is ignored on purpose.
    #[test]
    fn a_failed_directory_sync_fails_the_save_on_linux() {
        let d = dir("f10");
        let p = d.join("state.json");
        let r = write_atomic_with(&p, b"{}", |_| Err(std::io::Error::other("injected EIO")));
        if cfg!(target_os = "linux") {
            let e = r.unwrap_err();
            assert!(
                e.contains("could not be synced") && e.contains("injected EIO"),
                "{e}"
            );
        } else {
            assert_eq!(r, Ok(()));
        }
        assert_eq!(write_atomic_with(&p, b"{}", |_| Ok(())), Ok(()));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// F9 (review r3): a saved TAKE, a start whose autoload fails (the
    /// restore refused, a tombstone written), CLEAN with no show, then a
    /// start with the show readable again: no TAKE, CLEAN kept.
    #[test]
    fn a_refused_restore_with_no_show_replaces_the_old_take() {
        let d = dir("f9");
        let p = d.join("state.json");
        let latch = latch_dir(&d);
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, None, None).unwrap();
        let mut sv = StateSaver::new(p.clone(), latch.clone());
        assert_eq!(sv.save(1, &LiveState::of(&c)), Ok(true));
        // Start 2: no show.
        let mut c2 = Control::new(0);
        assert!(matches!(
            restore(&mut c2, &p, &latch, 1),
            Restore::Refused(_)
        ));
        let mut sv2 = StateSaver::new(p.clone(), latch.clone());
        sv2.save_now(&LiveState::tombstone(c2.output())).unwrap();
        assert_eq!(
            read(&p).unwrap(),
            Some(LiveState::tombstone(OutputMode::Normal))
        );
        let mut t2 = LiveTrack::default();
        t2.settle(&c2);
        c2.clean(2);
        let (g, s) = t2
            .change(&c2)
            .expect("CLEAN with no show is a change to save");
        assert_eq!(s, LiveState::tombstone(OutputMode::Clean));
        assert_eq!(sv2.save(g + 1, &s), Ok(true));
        // Start 3: the show is readable again.
        let mut c3 = Control::new(0);
        c3.load_show(1, show(), None).unwrap();
        let r = restore(&mut c3, &p, &latch, 3);
        assert!(
            matches!(r, Restore::Restored(ref w) if w.contains("output mode clean")),
            "{r:?}"
        );
        assert!(
            c3.taken().is_empty(),
            "F9: the refused old TAKE came back {:?}",
            taken(&c3)
        );
        assert_eq!(
            c3.output(),
            OutputMode::Clean,
            "F9: the CLEAN pressed with no show was lost"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn tombstones_round_trip_and_never_carry_takes() {
        let t = LiveState::tombstone(OutputMode::Clean);
        let j = t.to_json();
        assert!(
            j.contains("\"show\":null") && j.contains("\"show_digest\":null"),
            "{j}"
        );
        assert_eq!(LiveState::from_json(&j), Ok(t));
        let bad = LiveState::tombstone(OutputMode::Normal)
            .to_json()
            .replace("\"taken\":[]", "\"taken\":[1]");
        assert!(LiveState::from_json(&bad).is_err());
        let half = LiveState::tombstone(OutputMode::Normal)
            .to_json()
            .replace("\"show\":null", "\"show\":\"x\"");
        assert!(LiveState::from_json(&half).is_err());
        assert_eq!(
            LiveState::of(&Control::new(0)),
            LiveState::tombstone(OutputMode::Normal)
        );
    }

    #[test]
    fn the_default_latch_is_off_the_state_files_file_system() {
        let l = default_latch(Path::new("/var/lib/notele/control-state.json"));
        assert_eq!(
            l.file_name().unwrap().to_string_lossy(),
            "notele-control-state.unsafe"
        );
        assert!(!l.starts_with("/var/lib/notele"));
    }

    #[test]
    fn live_state_round_trips_through_the_file() {
        let d = dir("rt");
        let p = d.join("state.json");
        let latch = latch_dir(&d);
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        let s = LiveState::of(&c);
        assert_eq!(s.taken, [1002]);
        let mut sv = saver(&d);
        assert_eq!(sv.save(1, &s), Ok(true));
        // An older generation finishing later never overwrites a newer one.
        let older = LiveState {
            taken: Vec::new(),
            ..s.clone()
        };
        assert_eq!(sv.save(1, &older), Ok(false));
        assert_eq!(read(&p).unwrap(), Some(s.clone()));
        // A restarted control with the same show gets the take back.
        let mut c2 = Control::new(0);
        c2.load_show(1, show(), None).unwrap();
        let r = restore(&mut c2, &p, &latch, 3);
        assert!(
            matches!(r, Restore::Restored(ref w) if w.contains("1002")),
            "{r:?}"
        );
        assert_eq!(taken(&c2), [1002]);
        assert!(c2.alarms(3).iter().all(|a| a.code != "state_not_restored"));
        // Clean round trips too, and then nothing is taken.
        c.clean(4);
        assert_eq!(sv.save(2, &LiveState::of(&c)), Ok(true));
        let mut c3 = Control::new(0);
        c3.load_show(1, show(), None).unwrap();
        assert!(matches!(
            restore(&mut c3, &p, &latch, 5),
            Restore::Restored(_)
        ));
        assert_eq!(c3.output(), OutputMode::Clean);
        assert!(c3.taken().is_empty());
        // No file: nothing to restore and no alarm.
        let mut c4 = Control::new(0);
        c4.load_show(1, show(), None).unwrap();
        assert_eq!(
            restore(&mut c4, &d.join("none.json"), &latch, 1),
            Restore::NoFile
        );
        assert!(c4.alarms(1).iter().all(|a| a.code != "state_not_restored"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_state_of_another_show_or_digest_is_refused() {
        let d = dir("mm");
        let p = d.join("state.json");
        let latch = latch_dir(&d);
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, None, None).unwrap();
        let s = LiveState::of(&c);
        let sh = of_show(&c);
        for (what, other) in [
            (
                "another show",
                LiveState {
                    show: Some(SavedShow {
                        name: "Other".into(),
                        ..sh.clone()
                    }),
                    ..s.clone()
                },
            ),
            (
                "another digest",
                LiveState {
                    show: Some(SavedShow {
                        digest: [8; 32],
                        ..sh.clone()
                    }),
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
            let r = restore(&mut c2, &p, &latch, 3);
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
            matches!(restore(&mut c3, &p, &latch, 1), Restore::Refused(ref w) if w.contains("no show"))
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_corrupt_state_file_is_refused() {
        let d = dir("bad");
        let p = d.join("state.json");
        let latch = latch_dir(&d);
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c.take(2, None, None).unwrap();
        let good = LiveState::of(&c).to_json();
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
            let r = restore(&mut c2, &p, &latch, 3);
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
            show: Some(SavedShow {
                name: "x".repeat((n % 200) as usize + 1),
                digest: [n as u8; 32],
            }),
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
        let mut sv = StateSaver::new(p.clone(), d.join("latch.unsafe"));
        for n in 1..300u32 {
            assert_eq!(sv.save(u64::from(n), &mk(n)), Ok(true));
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
            show: Some(SavedShow {
                name: "Test".into(),
                digest: [7; 32],
            }),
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
