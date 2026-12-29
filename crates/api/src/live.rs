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
//! **Restore needs positive proof (review r5, D-068 i amended).** Beside
//! the file sits a **commit token** on tmpfs (`[state] token`, default
//! [`default_token`]): the canonical state path, the generation and the
//! SHA-256 of the state file's bytes ([`Token`]). Before a change of what
//! is taken or the output mode reaches the render, the core or the event
//! subscribers, the token is unlinked ([`CommitGuard::publish`]); after
//! the save of that change has fully succeeded, the token is written for
//! it, and only if no newer change has been published since
//! ([`CommitGuard::commit`]). A start restores only when the token reads,
//! names this state file and matches its bytes, and the show matches; any
//! other outcome (no token: a crash anywhere between a change and its
//! save, or a reboot; an error reading either file; a token of another
//! state file) restores nothing. A token on the state file's own file
//! system, or not on tmpfs, disables restoring for the run
//! ([`check_token_location`]). While an output-changing core operation is
//! in flight (CLEAN's MIX_DISABLE, NORMAL's MIX_ENABLE) no commit writes a
//! token; its completion announces and hands out the state that results
//! (review r6 N4). Every save outcome is applied with its generation, so a
//! late commit never clears a newer failure (`Control::note_committed`,
//! N1). Game state, undo and the rest of persistence are M5-01's.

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

/// The commit token's format name.
pub const TOKEN_FORMAT: &str = "notele-control-commit";

/// SHA-256 of `bytes`.
pub fn sha256(bytes: &[u8]) -> [u8; 32] {
    let mut h = notele_core::hash::Sha256::new();
    h.update(bytes);
    h.finish()
}

/// The canonical form of a state file's path: the file itself resolved
/// when it exists, else its directory resolved and the name joined, else
/// the path made absolute. Two configurations naming one file through
/// different spellings get the same path.
pub fn canonical_state_path(path: &Path) -> PathBuf {
    if let Ok(p) = std::fs::canonicalize(path) {
        return p;
    }
    if let (Some(name), Ok(dir)) = (path.file_name(), std::fs::canonicalize(parent_dir(path))) {
        return dir.join(name);
    }
    std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The default commit token of a state file: `notele-control-<h>.commit`
/// in `$XDG_RUNTIME_DIR`, else `notele-<uid>-<h>.commit` in `/dev/shm`
/// (tmpfs on Linux: survives a control crash, not a reboot), else, on
/// development hosts with neither, the temporary directory. `<h>` is the
/// first 16 hex digits of the SHA-256 of the canonical state path, so two
/// state files never share a token (review r5 R2).
pub fn default_token(state_file: &Path) -> PathBuf {
    let canon = canonical_state_path(state_file);
    let h = hex(&sha256(canon.as_os_str().as_encoded_bytes())[..8]);
    if let Some(d) = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join(format!("notele-control-{h}.commit"));
    }
    let shm = Path::new("/dev/shm");
    if shm.is_dir() {
        return shm.join(format!("notele-{}-{h}.commit", user_id()));
    }
    std::env::temp_dir().join(format!("notele-control-{h}.commit"))
}

/// This process's user id (the owner of `/proc/self` on Linux), for the
/// `/dev/shm` token name; `unknown` where it cannot be read.
fn user_id() -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if let Ok(m) = std::fs::metadata("/proc/self") {
            return m.uid().to_string();
        }
    }
    std::env::var("USER").unwrap_or_else(|_| "unknown".to_owned())
}

/// A commit token: the state file it vouches for, the generation saved,
/// and the SHA-256 of the file's bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Token {
    pub state: PathBuf,
    pub generation: u64,
    pub sha256: [u8; 32],
}

impl Token {
    pub fn to_json(&self) -> String {
        json!({
            "format": TOKEN_FORMAT,
            "state": self.state.to_string_lossy(),
            "generation": self.generation,
            "sha256": hex(&self.sha256),
        })
        .to_string()
    }

    pub fn from_json(text: &str) -> Result<Token, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        let o = v.as_object().ok_or("not a JSON object")?;
        if o.len() != 4 || o.get("format").and_then(Value::as_str) != Some(TOKEN_FORMAT) {
            return Err(format!(
                "not a {TOKEN_FORMAT} token (format, state, generation, sha256)"
            ));
        }
        Ok(Token {
            state: PathBuf::from(
                o.get("state")
                    .and_then(Value::as_str)
                    .ok_or("state: expected a path")?,
            ),
            generation: o
                .get("generation")
                .and_then(Value::as_u64)
                .ok_or("generation: expected a whole number")?,
            sha256: o
                .get("sha256")
                .and_then(Value::as_str)
                .and_then(unhex32)
                .ok_or("sha256: expected 64 hex digits")?,
        })
    }
}

/// Where the commit token may live (R4), checked once at start: its
/// directory exists, is on another file system than the state file's
/// directory (`st_dev`), and on Linux is tmpfs (`/proc/self/mountinfo`).
/// `Err`: why restoring is disabled for this run (saving goes on).
pub fn check_token_location(state_file: &Path, token: &Path) -> Result<(), String> {
    let token_dir = parent_dir(token);
    let state_dir = parent_dir(state_file);
    let tm = std::fs::metadata(&token_dir)
        .map_err(|e| format!("the token directory {}: {e}", token_dir.display()))?;
    let sm = std::fs::metadata(&state_dir)
        .map_err(|e| format!("the state directory {}: {e}", state_dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if tm.dev() == sm.dev() {
            return Err(format!(
                "the token {} is on the state file's file system: one failure there could take both",
                token.display()
            ));
        }
    }
    #[cfg(not(unix))]
    let _ = (tm, sm);
    if cfg!(target_os = "linux") {
        let canon = std::fs::canonicalize(&token_dir)
            .map_err(|e| format!("the token directory {}: {e}", token_dir.display()))?;
        let info = std::fs::read_to_string("/proc/self/mountinfo")
            .map_err(|e| format!("/proc/self/mountinfo: {e}"))?;
        match mount_fstype(&info, &canon) {
            Some(t) if t == "tmpfs" => {}
            Some(t) => {
                return Err(format!(
                    "the token directory {} is on {t}, not tmpfs: a token there would survive a reboot",
                    canon.display()
                ));
            }
            None => {
                return Err(format!(
                    "no mount found for the token directory {}",
                    canon.display()
                ));
            }
        }
    }
    Ok(())
}

/// The file system type of the mount holding `path` (absolute, resolved):
/// the longest mount point in `mountinfo` (`/proc/self/mountinfo` text)
/// that is `path` or one of its ancestors.
pub fn mount_fstype(mountinfo: &str, path: &Path) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for line in mountinfo.lines() {
        let fields: Vec<&str> = line.split(' ').collect();
        let (Some(point), Some(dash)) = (fields.get(4), fields.iter().position(|f| *f == "-"))
        else {
            continue;
        };
        let Some(fstype) = fields.get(dash + 1) else {
            continue;
        };
        let point = unescape_mount(point);
        let mp = Path::new(&point);
        if path.starts_with(mp) {
            let depth = mp.components().count();
            if best.as_ref().is_none_or(|(d, _)| depth >= *d) {
                best = Some((depth, (*fstype).to_owned()));
            }
        }
    }
    best.map(|(_, t)| t)
}

/// `mountinfo` escapes space, tab, newline and backslash as `\ooo`.
fn unescape_mount(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 4], 8)
        {
            out.push(v);
            i += 4;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// What a save did ([`StateSaver::save`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Saved {
    /// Saved and committed: the token vouches for it (or there is no
    /// token to write: restoring is disabled).
    Committed,
    /// Saved, but a newer change was published meanwhile: no token; the
    /// newer change's save writes its own.
    Superseded,
    /// Not written: a newer generation was written already.
    Skipped,
    /// Saved, but an output-changing core operation (NORMAL's MIX_ENABLE,
    /// CLEAN's MIX_DISABLE) is still in flight: no token; its completion
    /// announces and saves the state that results (review r6 N4).
    Deferred,
}

/// What [`CommitGuard::commit`] did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Commit {
    Written,
    Superseded,
    Deferred,
}

/// The commit token's keeper, shared by the hub (which publishes changes)
/// and the saver (which commits them). One mutex orders the unlink of a
/// publish against the write of a commit.
#[derive(Debug)]
pub struct CommitGuard {
    pub token: PathBuf,
    /// The canonical state path the token names.
    pub state: PathBuf,
    /// `false` when restoring is disabled for the run: commits write no
    /// token (publishes still unlink).
    write_tokens: bool,
    inner: std::sync::Mutex<GuardInner>,
}

#[derive(Debug)]
struct GuardInner {
    published: u64,
    /// Output-changing core operations in flight (review r6 N4).
    pending_ops: u64,
    fs: Box<dyn StateFs>,
}

impl CommitGuard {
    pub fn new(state_file: &Path, token: PathBuf, write_tokens: bool) -> CommitGuard {
        CommitGuard::with_fs(state_file, token, write_tokens, Box::new(RealFs))
    }

    pub fn with_fs(
        state_file: &Path,
        token: PathBuf,
        write_tokens: bool,
        fs: Box<dyn StateFs>,
    ) -> CommitGuard {
        CommitGuard {
            token,
            state: canonical_state_path(state_file),
            write_tokens,
            inner: std::sync::Mutex::new(GuardInner {
                published: 0,
                pending_ops: 0,
                fs,
            }),
        }
    }

    /// Before change `generation` is published: records it as the newest
    /// and unlinks the token (absent is fine). `Err`: the unlink failed, so
    /// an older state may still be restorable; the change goes ahead (an
    /// OUT or CLEAN is never refused) and the caller raises the alarm.
    pub fn publish(&self, generation: u64) -> Result<(), String> {
        self.publish_with(generation, 0)
    }

    /// [`CommitGuard::publish`] and, in the same critical section, `ops`
    /// added to the output operations in flight (+1 before an operation's
    /// core turn, -1 at its completion), so no commit can fall between the
    /// two.
    pub fn publish_with(&self, generation: u64, ops: i64) -> Result<(), String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "the commit token's lock is poisoned".to_owned())?;
        g.published = g.published.max(generation);
        g.pending_ops = g.pending_ops.saturating_add_signed(ops);
        let token = self.token.clone();
        g.fs.remove(&token)
    }

    /// Output-changing core operations in flight.
    pub fn pending_ops(&self) -> u64 {
        match self.inner.lock() {
            Ok(g) => g.pending_ops,
            Err(p) => p.into_inner().pending_ops,
        }
    }

    /// The newest generation published.
    pub fn published(&self) -> u64 {
        match self.inner.lock() {
            Ok(g) => g.published,
            Err(p) => p.into_inner().published,
        }
    }

    /// After the save of `generation` (the file now holds `bytes`) fully
    /// succeeded: writes the token for it if it is still the newest
    /// published and no output-changing core operation is in flight
    /// (whose result the file cannot hold yet, N4).
    pub fn commit(&self, generation: u64, bytes: &[u8]) -> Result<Commit, String> {
        let mut g = self
            .inner
            .lock()
            .map_err(|_| "the commit token's lock is poisoned".to_owned())?;
        if generation != g.published {
            return Ok(Commit::Superseded);
        }
        if g.pending_ops > 0 {
            return Ok(Commit::Deferred);
        }
        if !self.write_tokens {
            return Ok(Commit::Written);
        }
        let t = Token {
            state: self.state.clone(),
            generation,
            sha256: sha256(bytes),
        };
        let token = self.token.clone();
        g.fs.replace(&token, t.to_json().as_bytes())
            .map(|()| Commit::Written)
            .map_err(|e| {
                format!("the state was saved, but its commit token could not be written ({e}): a restart restores nothing")
            })
    }
}

/// Tracks the changes the hub publishes and hands them out for saving
/// (under the hub lock), so every change is saved once, in order. Each
/// change gets its generation when it is announced, before it is
/// published ([`LiveTrack::announce`]), which unlinks the commit token.
#[derive(Clone, Debug, Default)]
pub struct LiveTrack {
    /// The newest generation announced.
    generation: u64,
    /// The newest generation handed out for saving.
    handed: u64,
    last: Option<LiveState>,
    guard: Option<std::sync::Arc<CommitGuard>>,
}

impl LiveTrack {
    /// A track whose announcements unlink `guard`'s token.
    pub fn with_guard(guard: std::sync::Arc<CommitGuard>) -> LiveTrack {
        LiveTrack {
            guard: Some(guard),
            ..LiveTrack::default()
        }
    }

    pub fn set_guard(&mut self, guard: std::sync::Arc<CommitGuard>) {
        self.guard = Some(guard);
    }

    /// A change is about to be published: a new generation, and the token
    /// unlinked. Returns the generation and the unlink's result (`Err`:
    /// the alarm for that generation; the change goes ahead).
    pub fn announce(&mut self) -> (u64, Result<(), String>) {
        self.announce_with(0)
    }

    /// [`LiveTrack::announce`] that also starts (`ops` = 1) or ends (-1)
    /// an output-changing core operation ([`CommitGuard::publish_with`]).
    pub fn announce_with(&mut self, ops: i64) -> (u64, Result<(), String>) {
        // Never at or below what the guard has seen (a tombstone published
        // through it at start, say), so a save is never skipped as older.
        let floor = self.guard.as_ref().map_or(0, |g| g.published());
        self.generation = self.generation.max(floor).saturating_add(1);
        let r = match &self.guard {
            Some(g) => g.publish_with(self.generation, ops),
            None => Ok(()),
        };
        (self.generation, r)
    }

    /// The newest generation announced.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// The newest generation handed out for saving.
    pub fn handed(&self) -> u64 {
        self.handed
    }

    /// [`LiveTrack::announce`] if `control`'s state differs from the last
    /// one handed out and no announcement is pending for it. `None`:
    /// nothing to announce.
    pub fn announce_if_changed(&mut self, control: &Control) -> Option<(u64, Result<(), String>)> {
        let now = LiveState::of(control);
        (self.last.as_ref() != Some(&now) && self.generation == self.handed)
            .then(|| self.announce())
    }

    /// The state to save if it changed or a change was announced since the
    /// last call: its generation and content. A change nobody announced
    /// (no code path should make one) is announced here first.
    pub fn change(&mut self, control: &Control) -> Option<(u64, LiveState)> {
        let now = LiveState::of(control);
        if self.generation == self.handed && self.last.as_ref() == Some(&now) {
            return None;
        }
        if self.generation == self.handed {
            let _ = self.announce();
        }
        self.handed = self.generation;
        self.last = Some(now.clone());
        Some((self.generation, now))
    }

    /// Marks the current state as saved without a change (after a restore:
    /// the file and its token already hold it).
    pub fn settle(&mut self, control: &Control) {
        self.handed = self.generation;
        self.last = Some(LiveState::of(control));
    }

    /// Forgets the last state, so the next [`LiveTrack::change`] hands the
    /// current one out again (a retry after a failed write).
    pub fn forget(&mut self) {
        self.last = None;
    }
}

/// Writes the states it is handed, newest generation only (two request
/// threads may finish their writes out of order), and commits each to the
/// token when it is still the newest published. Lives behind its own lock,
/// never the hub's (lock order: saver, then the guard's).
#[derive(Debug)]
pub struct StateSaver {
    pub path: PathBuf,
    written: u64,
    fs: Box<dyn StateFs>,
    guard: Option<std::sync::Arc<CommitGuard>>,
}

impl StateSaver {
    pub fn new(path: PathBuf, guard: Option<std::sync::Arc<CommitGuard>>) -> StateSaver {
        StateSaver::with_fs(path, guard, Box::new(RealFs))
    }

    pub fn with_fs(
        path: PathBuf,
        guard: Option<std::sync::Arc<CommitGuard>>,
        fs: Box<dyn StateFs>,
    ) -> StateSaver {
        StateSaver {
            path,
            written: 0,
            fs,
            guard,
        }
    }

    /// Writes `state` unless a newer generation was written already, then
    /// commits it ([`CommitGuard::commit`]). An `Err` says what failed, for
    /// the `state_not_saved` alarm; the token was unlinked when the change
    /// was published, so the old file is not restorable either way.
    pub fn save(&mut self, generation: u64, state: &LiveState) -> Result<Saved, String> {
        if generation <= self.written {
            return Ok(Saved::Skipped);
        }
        let bytes = state.to_json();
        self.fs.replace(&self.path, bytes.as_bytes()).map_err(|e| {
            format!("{e}; nothing is restored at a restart until a save succeeds (no commit token)")
        })?;
        self.written = generation;
        match &self.guard {
            Some(g) => match g.commit(generation, bytes.as_bytes())? {
                Commit::Written => Ok(Saved::Committed),
                Commit::Superseded => Ok(Saved::Superseded),
                Commit::Deferred => Ok(Saved::Deferred),
            },
            None => Ok(Saved::Committed),
        }
    }

    /// Publishes and saves `state` at once (the tombstone of a refused
    /// restore at start, before the server runs).
    pub fn save_now(&mut self, state: &LiveState) -> Result<(), String> {
        let g = self
            .written
            .max(self.guard.as_ref().map_or(0, |g| g.published()))
            .saturating_add(1);
        if let Some(guard) = &self.guard {
            guard.publish(g)?;
        }
        match self.save(g, state)? {
            Saved::Committed => Ok(()),
            other => Err(format!("the state was not committed ({other:?})")),
        }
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
    /// Restoring is disabled for this run, and why
    /// (`state_restore_disabled` raised; R4): the token's place is not safe
    /// ([`check_token_location`]). The caller writes a tombstone and writes
    /// no tokens.
    Disabled(String),
}

/// Whether `path` exists: `Ok(false)` only on a positive NotFound; any
/// other error is an error (R1: never "absent" on a metadata error).
fn present(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

/// Reads a file of at most `max` bytes.
fn read_small(path: &Path, max: u64) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let f = File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    f.take(max + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > max {
        return Err(format!(
            "{}: larger than the {max} bytes it can be",
            path.display()
        ));
    }
    Ok(bytes)
}

/// The state `path` holds if the commit token `token` vouches for it:
/// `Ok(None)` when neither exists (a first start); `Err(why)` for every
/// other case that is not positive proof.
pub fn committed_state(path: &Path, token: &Path) -> Result<Option<LiveState>, String> {
    let state_there = present(path).map_err(|e| format!("state file not inspectable: {e}"))?;
    let token_there = present(token).map_err(|e| format!("commit token not inspectable: {e}"))?;
    match (state_there, token_there) {
        (false, false) => return Ok(None),
        (false, true) => {
            return Err(format!(
                "a commit token {} but no state file {}",
                token.display(),
                path.display()
            ));
        }
        (true, false) => {
            return Err(format!(
                "no commit token {}: the state file may be older than what was on air (control stopped between a change and its save, or the machine restarted)",
                token.display()
            ));
        }
        (true, true) => {}
    }
    let t = read_small(token, 4096).and_then(|b| {
        String::from_utf8(b)
            .map_err(|_| format!("{}: not text", token.display()))
            .and_then(|s| Token::from_json(&s).map_err(|e| format!("{}: {e}", token.display())))
    })?;
    let canon = canonical_state_path(path);
    if t.state != canon {
        return Err(format!(
            "the commit token {} is for {}, not {}",
            token.display(),
            t.state.display(),
            canon.display()
        ));
    }
    let bytes = read_small(path, MAX_FILE_BYTES)?;
    if sha256(&bytes) != t.sha256 {
        return Err(format!(
            "the state file {} is not the one its commit token vouches for (generation {})",
            path.display(),
            t.generation
        ));
    }
    let text = String::from_utf8(bytes).map_err(|_| format!("{}: not text", path.display()))?;
    LiveState::from_json(&text)
        .map(Some)
        .map_err(|e| format!("state file unreadable: {}: {e}", path.display()))
}

/// The start-up restore: [`check_token_location`] first (a failure there
/// disables restoring for the run), then [`restore`].
pub fn restore_at_start(control: &mut Control, path: &Path, token: &Path, now_ms: u64) -> Restore {
    if let Err(why) = check_token_location(path, token) {
        control.note_restore_disabled(now_ms, why.clone());
        return Restore::Disabled(why);
    }
    restore(control, path, token, now_ms)
}

/// Restores the committed state onto `control` (after the autoload show):
/// only with positive proof ([`committed_state`]) and the same show.
pub fn restore(control: &mut Control, path: &Path, token: &Path, now_ms: u64) -> Restore {
    let refuse = |control: &mut Control, why: String| {
        control.note_not_restored(now_ms, why.clone());
        Restore::Refused(why)
    };
    match committed_state(path, token) {
        Ok(None) => Restore::NoFile,
        Ok(Some(s)) => match control.restore_live(now_ms, &s) {
            Ok(what) => Restore::Restored(what),
            Err(why) => refuse(control, why),
        },
        Err(why) => refuse(control, why),
    }
}

/// A fault-injecting [`StateFs`] for tests here and in `crate::server`.
#[cfg(test)]
pub(crate) mod test_fs {
    use super::*;
    use std::sync::{Arc, Mutex};

    type Hook = Box<dyn FnMut(&str, &Path) + Send>;

    /// The real file system, with the operations on chosen paths failing,
    /// and a hook run after every operation that succeeded (where a test
    /// looks at what a restart would restore).
    #[derive(Clone, Default)]
    pub struct FaultFs {
        pub fail_replace: Arc<Mutex<Vec<PathBuf>>>,
        pub fail_remove: Arc<Mutex<Vec<PathBuf>>>,
        pub after: Arc<Mutex<Option<Hook>>>,
    }

    impl std::fmt::Debug for FaultFs {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("FaultFs")
        }
    }

    impl FaultFs {
        fn hook(&self, op: &str, path: &Path) {
            if let Some(h) = self.after.lock().unwrap().as_mut() {
                h(op, path);
            }
        }
    }

    impl StateFs for FaultFs {
        fn replace(&mut self, path: &Path, bytes: &[u8]) -> Result<(), String> {
            if self.fail_replace.lock().unwrap().iter().any(|p| p == path) {
                return Err(format!("{}: injected write failure", path.display()));
            }
            write_atomic(path, bytes)?;
            self.hook("replace", path);
            Ok(())
        }
        fn remove(&mut self, path: &Path) -> Result<(), String> {
            if self.fail_remove.lock().unwrap().iter().any(|p| p == path) {
                return Err(format!("{}: injected unlink failure", path.display()));
            }
            remove_durably(path)?;
            self.hook("remove", path);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_fs::FaultFs;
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

    fn shown() -> Control {
        let mut c = Control::new(0);
        c.load_show(1, show(), None).unwrap();
        c
    }

    /// The state file and its token (in a directory of its own) under `d`.
    fn paths(d: &Path) -> (PathBuf, PathBuf) {
        std::fs::create_dir_all(d.join("tok")).unwrap();
        (d.join("state.json"), d.join("tok/state.commit"))
    }

    /// A guard, a saver and a track over `fs`, as the server makes them.
    fn rig(p: &Path, t: &Path, fs: &FaultFs) -> (Arc<CommitGuard>, StateSaver, LiveTrack) {
        let g = Arc::new(CommitGuard::with_fs(
            p,
            t.to_path_buf(),
            true,
            Box::new(fs.clone()),
        ));
        let sv = StateSaver::with_fs(p.to_path_buf(), Some(g.clone()), Box::new(fs.clone()));
        let track = LiveTrack::with_guard(g.clone());
        (g, sv, track)
    }

    /// What the hub does for one request that changed `c`: announce (the
    /// token goes), publish, hand out; then the save.
    fn press(track: &mut LiveTrack, sv: &mut StateSaver, c: &Control) -> Result<Saved, String> {
        if let Some((_, r)) = track.announce_if_changed(c) {
            r?;
        }
        let (g, s) = track.change(c).expect("a change to save");
        sv.save(g, &s)
    }

    /// What a restart on the same show would put on air: `Some(taken)`
    /// when it restores, `None` when it refuses or finds nothing.
    fn restart(p: &Path, t: &Path) -> Option<Vec<u32>> {
        let mut c = shown();
        match restore(&mut c, p, t, 9) {
            Restore::Restored(_) => Some(taken(&c)),
            _ => None,
        }
    }

    /// F1 (review r3), now the token (r5): a TAKE committed, the OUT's save
    /// fails, control dies: the next control on the same show restores
    /// nothing; the next good save commits and restores.
    #[test]
    fn a_failed_out_save_never_lets_the_take_come_back() {
        let d = dir("f1");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (_, mut sv, mut track) = rig(&p, &t, &fs);
        let mut c = shown();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        assert_eq!(restart(&p, &t), Some(vec![1002]));
        c.out(3, None, None).unwrap();
        fs.fail_replace.lock().unwrap().push(p.clone());
        let e = press(&mut track, &mut sv, &c).unwrap_err();
        assert!(e.contains("injected write failure"), "{e}");
        assert!(e.contains("no commit token"), "{e}");
        // Control dies; the next one on the same show.
        let mut c2 = shown();
        let r = restore(&mut c2, &p, &t, 4);
        assert!(
            matches!(r, Restore::Refused(ref w) if w.contains("no commit token")),
            "{r:?}"
        );
        assert!(
            c2.taken().is_empty(),
            "F1: the OUT that failed to save came back as TAKE {:?}",
            taken(&c2)
        );
        assert!(c2.alarms(4).iter().any(|a| a.code == "state_not_restored"));
        // The retry: the newest state published and saved again, committed.
        fs.fail_replace.lock().unwrap().clear();
        track.forget();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        assert_eq!(restart(&p, &t), Some(vec![]));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// R3 (review r5): a control interrupted at any boundary of an OUT
    /// never leaves the old TAKE restorable, and the newest committed
    /// state is: after the unlink, after the publish, after the save
    /// before the token, after the token. Then the same with each of the
    /// state write and the token write failing.
    #[test]
    fn no_interruption_leaves_an_old_take_restorable() {
        let d = dir("r3");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (_, mut sv, mut track) = rig(&p, &t, &fs);
        let mut c = shown();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        assert_eq!(restart(&p, &t), Some(vec![1002]));
        type Seen = Vec<(String, Option<Vec<u32>>)>;
        let seen: Arc<Mutex<Seen>> = Arc::default();
        {
            let (seen, p, t) = (seen.clone(), p.clone(), t.clone());
            *fs.after.lock().unwrap() = Some(Box::new(move |op, path| {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                seen.lock()
                    .unwrap()
                    .push((format!("after {op} {name}"), restart(&p, &t)));
            }));
        }
        c.out(3, None, None).unwrap();
        track.announce_if_changed(&c).unwrap().1.unwrap();
        seen.lock()
            .unwrap()
            .push(("after publish".into(), restart(&p, &t)));
        let (g, s) = track.change(&c).unwrap();
        assert_eq!(sv.save(g, &s), Ok(Saved::Committed));
        let got = seen.lock().unwrap().clone();
        let labels: Vec<&str> = got.iter().map(|(l, _)| l.as_str()).collect();
        assert_eq!(
            labels,
            [
                "after remove state.commit",
                "after publish",
                "after replace state.json",
                "after replace state.commit"
            ]
        );
        for (label, r) in &got[..3] {
            assert_eq!(r, &None, "R3: {label}: a restart restored {r:?}");
        }
        assert_eq!(got[3].1, Some(vec![]), "the newest committed state");
        // A TAKE again, then an OUT whose state write fails, then one whose
        // token write fails: a restart restores nothing either time.
        *fs.after.lock().unwrap() = None;
        c.take(4, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        c.out(5, None, None).unwrap();
        fs.fail_replace.lock().unwrap().push(p.clone());
        assert!(press(&mut track, &mut sv, &c).is_err());
        assert_eq!(restart(&p, &t), None, "R3: the state write failed");
        fs.fail_replace.lock().unwrap().clear();
        c.take(6, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        c.out(7, None, None).unwrap();
        fs.fail_replace.lock().unwrap().push(t.clone());
        let e = press(&mut track, &mut sv, &c).unwrap_err();
        assert!(e.contains("commit token could not be written"), "{e}");
        assert_eq!(restart(&p, &t), None, "R3: the token write failed");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The unlink before a change fails: the change goes ahead, the error
    /// is returned for the red alarm, and the change's commit replaces the
    /// stale token.
    #[test]
    fn a_failed_unlink_is_reported_and_the_commit_replaces_the_token() {
        let d = dir("unlink");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (_, mut sv, mut track) = rig(&p, &t, &fs);
        let mut c = shown();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        c.out(3, None, None).unwrap();
        fs.fail_remove.lock().unwrap().push(t.clone());
        let e = track.announce_if_changed(&c).unwrap().1.unwrap_err();
        assert!(e.contains("injected unlink failure"), "{e}");
        let (g, s) = track.change(&c).unwrap();
        assert_eq!(sv.save(g, &s), Ok(Saved::Committed));
        assert_eq!(restart(&p, &t), Some(vec![]));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// R1 (review r5): a token directory that cannot be searched is not
    /// "no token": restoring refuses.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_token_directory_refuses() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("r1");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (_, mut sv, mut track) = rig(&p, &t, &fs);
        let mut c = shown();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        let td = d.join("tok");
        std::fs::set_permissions(&td, std::fs::Permissions::from_mode(0o000)).unwrap();
        let root = std::fs::read_dir(&td).is_ok();
        let mut c2 = shown();
        let r = restore(&mut c2, &p, &t, 4);
        std::fs::set_permissions(&td, std::fs::Permissions::from_mode(0o700)).unwrap();
        if !root {
            assert!(
                matches!(r, Restore::Refused(ref w) if w.contains("not inspectable")),
                "R1: {r:?}"
            );
            assert!(c2.taken().is_empty(), "R1: the TAKE came back");
        }
        // An unreadable state file too.
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o000)).unwrap();
        let r = restart(&p, &t);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
        if !root {
            assert_eq!(r, None, "R1: an unreadable state file restored");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// R2 (review r5): two state files get two default tokens, and a token
    /// written for one never vouches for the other, even when both name
    /// one token path.
    #[test]
    fn two_state_files_never_validate_each_other() {
        let d = dir("r2");
        let a = d.join("a/state.json");
        let b = d.join("b/state.json");
        std::fs::create_dir_all(a.parent().unwrap()).unwrap();
        std::fs::create_dir_all(b.parent().unwrap()).unwrap();
        assert_ne!(
            default_token(&a),
            default_token(&b),
            "R2: one default token"
        );
        assert_eq!(default_token(&d.join("a/./state.json")), default_token(&a));
        std::fs::create_dir_all(d.join("tok")).unwrap();
        let shared = d.join("tok/shared.commit");
        let fs = FaultFs::default();
        let (_, mut sa, mut ta) = rig(&a, &shared, &fs);
        let (_, mut sb, mut tb) = rig(&b, &shared, &fs);
        let mut ca = shown();
        ca.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut ta, &mut sa, &ca), Ok(Saved::Committed));
        assert_eq!(restart(&a, &shared), Some(vec![1002]));
        // B saves its own state through the same token path.
        let mut cb = shown();
        cb.clean(3);
        assert_eq!(press(&mut tb, &mut sb, &cb), Ok(Saved::Committed));
        let mut c = shown();
        let r = restore(&mut c, &a, &shared, 4);
        assert!(
            matches!(r, Restore::Refused(ref w) if w.contains("is for")),
            "R2: {r:?}"
        );
        assert!(c.taken().is_empty(), "R2: A's TAKE restored on B's token");
        assert_eq!(restart(&b, &shared), Some(vec![]));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// R4 (review r5): a token on the state file's file system disables
    /// restoring for the run; on Linux so does one off tmpfs.
    #[test]
    fn a_token_on_the_state_files_file_system_disables_restore() {
        let d = dir("r4");
        let (p, t) = paths(&d);
        let e = check_token_location(&p, &t).unwrap_err();
        assert!(e.contains("file system"), "{e}");
        let e = check_token_location(&p, &d.join("missing/x.commit")).unwrap_err();
        assert!(e.contains("token directory"), "{e}");
        // On Linux: a token in /dev/shm (tmpfs) for a state file on a file
        // system that is not tmpfs: the temporary directory, or the crate's
        // own directory where /tmp is tmpfs too (the first-use workstation).
        let shm = Path::new("/dev/shm");
        if cfg!(target_os = "linux") && shm.is_dir() {
            let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap();
            let not_tmpfs = [
                std::fs::canonicalize(&d).unwrap(),
                PathBuf::from(env!("CARGO_MANIFEST_DIR")),
            ]
            .into_iter()
            .find(|dir| mount_fstype(&info, dir).as_deref() != Some("tmpfs"));
            if mount_fstype(&info, shm).as_deref() == Some("tmpfs")
                && let Some(dir) = not_tmpfs
            {
                assert_eq!(
                    check_token_location(&dir.join("state.json"), &shm.join("x.commit")),
                    Ok(())
                );
                eprintln!("tmpfs positive branch ran: state in {}", dir.display());
            }
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// R4 at start: a committed TAKE whose token shares the state file's
    /// file system is not restored; the run says why.
    #[test]
    fn a_start_with_the_token_beside_the_state_restores_nothing() {
        let d = dir("r4start");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (_, mut sv, mut track) = rig(&p, &t, &fs);
        let mut c = shown();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        let mut c2 = shown();
        let r = restore_at_start(&mut c2, &p, &t, 4);
        assert!(
            matches!(r, Restore::Disabled(ref w) if w.contains("file system")),
            "R4: {r:?}"
        );
        assert!(c2.taken().is_empty(), "R4: the TAKE came back");
        assert!(
            c2.alarms(4)
                .iter()
                .any(|a| a.code == "state_restore_disabled")
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_mount_of_a_path_is_its_longest_mount_point() {
        let info = "22 1 8:2 / / rw,relatime shared:1 - ext4 /dev/sda2 rw\n\
                    25 22 0:23 / /dev/shm rw,nosuid shared:3 - tmpfs tmpfs rw\n\
                    30 22 0:26 / /run/user/1000 rw shared:9 - tmpfs tmpfs rw,mode=700\n\
                    31 22 0:27 / /mnt/a\\040b rw - xfs /dev/x rw\n\
                    bad line\n";
        let t = |p: &str| mount_fstype(info, Path::new(p));
        assert_eq!(t("/run/user/1000").as_deref(), Some("tmpfs"));
        assert_eq!(t("/run/user/1000/notele").as_deref(), Some("tmpfs"));
        assert_eq!(t("/run/user").as_deref(), Some("ext4"));
        assert_eq!(t("/dev/shmx").as_deref(), Some("ext4"));
        assert_eq!(t("/dev/shm").as_deref(), Some("tmpfs"));
        assert_eq!(t("/mnt/a b/c").as_deref(), Some("xfs"));
        assert_eq!(mount_fstype("", Path::new("/x")), None);
    }

    #[test]
    fn tokens_round_trip_and_refuse_anything_else() {
        let tok = Token {
            state: PathBuf::from("/var/lib/notele/control-state.json"),
            generation: 7,
            sha256: [3; 32],
        };
        assert_eq!(Token::from_json(&tok.to_json()), Ok(tok.clone()));
        for bad in [
            String::new(),
            "[]".to_owned(),
            tok.to_json().replace(TOKEN_FORMAT, "x"),
            tok.to_json().replacen('{', "{\"x\":1,", 1),
            tok.to_json()
                .replace("\"generation\":7", "\"generation\":-1"),
            tok.to_json().replace(&"03".repeat(32), "03"),
        ] {
            assert!(Token::from_json(&bad).is_err(), "{bad}");
        }
        let n = default_token(Path::new("/var/lib/notele/control-state.json"));
        let name = n.file_name().unwrap().to_string_lossy().into_owned();
        assert!(
            name.starts_with("notele-") && name.ends_with(".commit"),
            "{name}"
        );
        assert!(!n.starts_with("/var/lib/notele"));
    }

    /// A save older than one already written is skipped; one superseded by
    /// a newer publish is saved but not committed (R8's building blocks).
    #[test]
    fn only_the_newest_published_save_is_committed() {
        let d = dir("gen");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (g, mut sv, _) = rig(&p, &t, &fs);
        let s = LiveState::tombstone(OutputMode::Normal);
        g.publish(1).unwrap();
        g.publish(2).unwrap();
        assert_eq!(sv.save(1, &s), Ok(Saved::Superseded));
        assert!(!t.exists());
        assert_eq!(sv.save(2, &s), Ok(Saved::Committed));
        assert!(t.exists());
        assert_eq!(sv.save(1, &s), Ok(Saved::Skipped));
        assert_eq!(sv.save(2, &s), Ok(Saved::Skipped));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// F1 through the real file system: the state directory turns
    /// read-only, the OUT's save fails, the token (elsewhere) is gone.
    #[cfg(unix)]
    #[test]
    fn a_read_only_state_directory_fails_closed() {
        use std::os::unix::fs::PermissionsExt;
        let d = dir("f1ro");
        let sd = d.join("state");
        std::fs::create_dir_all(&sd).unwrap();
        let p = sd.join("state.json");
        std::fs::create_dir_all(d.join("tok")).unwrap();
        let t = d.join("tok/state.commit");
        let g = Arc::new(CommitGuard::new(&p, t.clone(), true));
        let mut sv = StateSaver::new(p.clone(), Some(g.clone()));
        let mut track = LiveTrack::with_guard(g);
        let mut c = shown();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        c.out(3, None, None).unwrap();
        let mode = |m| std::fs::set_permissions(&sd, std::fs::Permissions::from_mode(m)).unwrap();
        mode(0o555);
        let r = press(&mut track, &mut sv, &c);
        mode(0o755);
        if r.is_ok() {
            // Running as root: the permission does not stop the write.
            let _ = std::fs::remove_dir_all(&d);
            return;
        }
        assert_eq!(restart(&p, &t), None, "the TAKE came back");
        let _ = std::fs::remove_dir_all(&d);
    }

    /// F9 (review r3): a saved TAKE, a start whose autoload fails (the
    /// restore refused, a tombstone committed), CLEAN with no show, then a
    /// start with the show readable again: no TAKE, CLEAN kept.
    #[test]
    fn a_refused_restore_with_no_show_replaces_the_old_take() {
        let d = dir("f9");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (_, mut sv, mut track) = rig(&p, &t, &fs);
        let mut c = shown();
        c.take(2, None, None).unwrap();
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        // Start 2: no show.
        let mut c2 = Control::new(0);
        assert!(matches!(restore(&mut c2, &p, &t, 1), Restore::Refused(_)));
        let (_, mut sv2, mut t2) = rig(&p, &t, &fs);
        sv2.save_now(&LiveState::tombstone(c2.output())).unwrap();
        assert_eq!(
            read(&p).unwrap(),
            Some(LiveState::tombstone(OutputMode::Normal))
        );
        t2.settle(&c2);
        c2.clean(2);
        assert_eq!(
            LiveState::of(&c2),
            LiveState::tombstone(OutputMode::Clean),
            "CLEAN with no show is a change to save"
        );
        assert_eq!(press(&mut t2, &mut sv2, &c2), Ok(Saved::Committed));
        // Start 3: the show is readable again.
        let mut c3 = shown();
        let r = restore(&mut c3, &p, &t, 3);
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
    fn live_state_round_trips_through_the_file() {
        let d = dir("rt");
        let (p, t) = paths(&d);
        let fs = FaultFs::default();
        let (_, mut sv, mut track) = rig(&p, &t, &fs);
        let mut c = shown();
        c.take(2, Some(GraphicId(1002)), None).unwrap();
        assert_eq!(LiveState::of(&c).taken, [1002]);
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        // A restarted control with the same show gets the take back.
        let mut c2 = shown();
        let r = restore(&mut c2, &p, &t, 3);
        assert!(
            matches!(r, Restore::Restored(ref w) if w.contains("1002")),
            "{r:?}"
        );
        assert_eq!(taken(&c2), [1002]);
        assert!(c2.alarms(3).iter().all(|a| a.code != "state_not_restored"));
        // Clean round trips too, and then nothing is taken.
        c.clean(4);
        assert_eq!(press(&mut track, &mut sv, &c), Ok(Saved::Committed));
        let mut c3 = shown();
        assert!(matches!(restore(&mut c3, &p, &t, 5), Restore::Restored(_)));
        assert_eq!(c3.output(), OutputMode::Clean);
        assert!(c3.taken().is_empty());
        // Neither file: nothing to restore and no alarm (a first start).
        let mut c4 = shown();
        assert_eq!(
            restore(&mut c4, &d.join("none.json"), &d.join("tok/none.commit"), 1),
            Restore::NoFile
        );
        assert!(c4.alarms(1).iter().all(|a| a.code != "state_not_restored"));
        // A token but no file, or a file but no token (a reboot): refused.
        std::fs::copy(&t, d.join("tok/none.commit")).unwrap();
        assert_eq!(
            restart(&d.join("none.json"), &d.join("tok/none.commit")),
            None
        );
        std::fs::remove_file(&t).unwrap();
        let mut c5 = shown();
        let r = restore(&mut c5, &p, &t, 1);
        assert!(
            matches!(r, Restore::Refused(ref w) if w.contains("no commit token")),
            "{r:?}"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Writes `text` as the state file and a token that vouches for it.
    fn committed(p: &Path, t: &Path, text: &str) {
        write_atomic(p, text.as_bytes()).unwrap();
        let tok = Token {
            state: canonical_state_path(p),
            generation: 1,
            sha256: sha256(text.as_bytes()),
        };
        write_atomic(t, tok.to_json().as_bytes()).unwrap();
    }

    #[test]
    fn a_state_of_another_show_or_digest_is_refused() {
        let d = dir("mm");
        let (p, t) = paths(&d);
        let mut c = shown();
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
            committed(&p, &t, &other.to_json());
            let mut c2 = shown();
            let r = restore(&mut c2, &p, &t, 3);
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
        committed(&p, &t, &s.to_json());
        assert!(
            matches!(restore(&mut c3, &p, &t, 1), Restore::Refused(ref w) if w.contains("no show"))
        );
        // The file changed after its token was written: refused.
        write_atomic(
            &p,
            LiveState::tombstone(OutputMode::Clean).to_json().as_bytes(),
        )
        .unwrap();
        let mut c4 = shown();
        assert!(matches!(
            restore(&mut c4, &p, &t, 1),
            Restore::Refused(ref w) if w.contains("not the one its commit token vouches for")
        ));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_corrupt_state_file_is_refused() {
        let d = dir("bad");
        let (p, t) = paths(&d);
        let mut c = shown();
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
            committed(&p, &t, text);
            let mut c2 = shown();
            let r = restore(&mut c2, &p, &t, 3);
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
        // A corrupt token: refused too.
        committed(&p, &t, &good);
        std::fs::write(&t, "{\"format\":").unwrap();
        assert_eq!(restart(&p, &t), None);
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
        let mut sv = StateSaver::new(p.clone(), None);
        for n in 1..300u32 {
            assert_eq!(sv.save(u64::from(n), &mk(n)), Ok(Saved::Committed));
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
