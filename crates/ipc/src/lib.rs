//! `notele-ipc`: the transport between the noTele processes (docs/SPEC.md
//! §13): the frame ring, the layer ring, the status blocks, the message
//! channels, and the protocol version every one of them carries.
//!
//! Implemented by card M4-01 (ACCEPTANCE T-IPC):
//! - [`frame_ring`]: one per channel, written by the video core, read by
//!   render and analysis (§13.1); also the video core's delay line.
//! - [`layer_ring`]: one per channel, created by the video core, written by
//!   the render, read by the video core at the layer deadline (§13.2).
//! - [`status`]: one status block per process (heartbeat, last frame, state,
//!   counters, and a payload kept for warm start), read by the supervisor
//!   (§3.3, §13.3).
//! - [`msg`]: framed messages over Unix-domain stream sockets, newest wins
//!   per message kind, a sender that never blocks (§13.3, §13.4).
//! - [`wire`]: the pinned serialisation format of message payloads (§13.3,
//!   D-033) and its encoding of the identity types.
//!
//! What this crate does **not** contain: the payload encodings of the shared
//! types that are still changing (`SceneSnapshot`, `PoseEstimate` with its
//! `PoseSource`, `KeyerPreset`, `GraphicConfidence`). Each is written with
//! [`wire`] by the card that first sends it (M4-04 render, M5-10 control,
//! M4-03 analysis), so this crate never has to follow their changes.
//!
//! Rules every object follows (§13): it starts with a magic number and
//! [`PROTOCOL_VERSION`], and a process refuses to attach to anything else
//! ([`Error::VersionMismatch`], §15 row S2); no producer ever waits for a
//! consumer (rings overwrite, readers detect torn copies with a sequence lock
//! and discard them; message senders replace what the peer has not taken
//! yet). The one `unsafe` module is [`sys`] (§16 scoped exception, D-033).

use notele_core::ChannelId;
use std::fmt;

pub mod frame_ring;
mod header;
pub mod layer_ring;
pub mod msg;
pub mod names;
pub mod rtkit;
pub mod rtmon;
pub mod scene;
pub mod status;
pub mod vcore;
// Scoped `unsafe` exception (docs/SPEC.md §16, D-033): POSIX shared memory,
// the monotonic clock and the real-time thread setup calls (D-035). The only
// module with this attribute; see `crates/ipc/Cargo.toml` and the test
// `unsafe_is_confined_to_sys`.
#[allow(unsafe_code)]
pub mod sys;
pub mod wire;

pub use frame_ring::{
    FrameBuf, FrameMeta, FrameRingReader, FrameRingSpec, FrameRingWriter, FrameSlotInfo,
    InputSignal,
};
pub use layer_ring::{LayerMask, LayerRingOwner, LayerRingSpec, LayerRingWriter, LayerSlotInfo};
pub use msg::{Conn, Listener, MsgKind};
pub use names::ShmNames;
pub use status::{Heartbeat, ProcessRole, StatusAttach, StatusReader, StatusWriter};
pub use sys::{lock_memory, now, pin_thread, set_thread_fifo};

/// The version of every shared-memory layout and message framing in this
/// crate. Bumped by any change a process built from an older commit could
/// misread; a process seeing another value refuses to attach (§15 row S2).
/// 3: `GraphicGate` carries the graphic's image load state (M4-04).
/// 4: the scene carries a field anchor's surface, `Shape::Outline` and a
/// graphic's own wrong-graphic limit (MB-01).
/// 5: `CutReason::NotRegistered` (MB-04r, the registered pose).
pub const PROTOCOL_VERSION: u32 = 5;

/// What a shared-memory object is. Stored in its header, so a reader opening
/// the wrong object by mistake is refused instead of misreading it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ObjectKind {
    FrameRing,
    LayerRing,
    Status,
}

impl ObjectKind {
    pub(crate) fn code(self) -> u32 {
        match self {
            ObjectKind::FrameRing => 1,
            ObjectKind::LayerRing => 2,
            ObjectKind::Status => 3,
        }
    }
}

/// Why a read from a ring or status block produced nothing usable. Never an
/// error of the process: the caller counts it and goes on (§5.4, §13).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadMiss {
    /// The writer was inside this slot when the read started.
    Busy,
    /// The writer changed the slot while it was being copied; the copy was
    /// discarded and counted (§13.1).
    Torn,
    /// The slot holds an older frame: the requested one is not written yet.
    NotYet,
    /// The slot holds a newer frame: the requested one was overwritten.
    Overwritten,
    /// The slot holds a frame of another video-core run.
    OtherRun,
    /// Layer ring: the layer was committed after the deadline (§13.2).
    Late,
    /// The object's geometry does not allow the read (a corrupt header).
    Corrupt,
}

/// Errors attaching to or creating an IPC object, or using a connection.
#[derive(Debug)]
pub enum Error {
    /// An operating-system call failed.
    Os {
        op: &'static str,
        name: String,
        source: std::io::Error,
    },
    /// No object or socket of that name exists.
    NotFound { name: String },
    /// The object exists but its creator has not published it yet.
    NotReady { name: String },
    /// The object does not start with this crate's magic number.
    BadMagic { name: String, found: u64 },
    /// The object or message was written by another protocol version
    /// (§15 row S2): the process refuses to attach.
    VersionMismatch {
        name: String,
        found: u32,
        expected: u32,
    },
    /// The object is of another kind than the one asked for.
    WrongKind {
        name: String,
        found: u32,
        expected: u32,
    },
    /// The object's or request's sizes are inconsistent or not the expected
    /// ones.
    Geometry { name: String, detail: String },
    /// An access outside the mapping (a bug or a corrupt header).
    Bounds {
        offset: usize,
        len: usize,
        size: usize,
    },
    /// A write through a read-only mapping.
    ReadOnly,
    /// A shared-memory name that is not portable (`sys::check_name`).
    Name(String),
    /// A frame id that does not follow the previous one written.
    FrameOrder { last: u64, got: u64 },
    /// A malformed message stream (bad magic, oversize frame).
    Protocol(String),
    /// The peer closed the connection.
    Closed,
    /// An ordered message was refused: `queued` ordered messages already
    /// wait for a peer that is not reading (`msg::ORDERED_QUEUE_MAX`).
    Full { kind: u16, queued: usize },
    /// A payload that does not decode.
    Wire(wire::WireError),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Os { op, name, source } => write!(f, "{op} {name}: {source}"),
            Error::NotFound { name } => write!(f, "{name}: not found"),
            Error::NotReady { name } => write!(f, "{name}: not initialised yet"),
            Error::BadMagic { name, found } => {
                write!(f, "{name}: not a noTele IPC object (magic {found:#018x})")
            }
            Error::VersionMismatch {
                name,
                found,
                expected,
            } => write!(
                f,
                "{name}: protocol version {found}, this build speaks {expected}; refusing to attach"
            ),
            Error::WrongKind {
                name,
                found,
                expected,
            } => write!(f, "{name}: object kind {found}, expected {expected}"),
            Error::Geometry { name, detail } => write!(f, "{name}: {detail}"),
            Error::Bounds { offset, len, size } => {
                write!(f, "access {offset}+{len} outside a {size}-byte mapping")
            }
            Error::ReadOnly => write!(f, "write through a read-only mapping"),
            Error::Name(n) => write!(
                f,
                "shared-memory name {n:?}: must be '/' then 1 to 29 of [A-Za-z0-9._-]"
            ),
            Error::FrameOrder { last, got } => {
                write!(f, "frame {got} written after frame {last}")
            }
            Error::Protocol(d) => write!(f, "message stream: {d}"),
            Error::Closed => write!(f, "peer closed the connection"),
            Error::Full { kind, queued } => write!(
                f,
                "message kind {kind} refused: {queued} ordered messages already queued for a peer that is not reading"
            ),
            Error::Wire(e) => write!(f, "payload: {e}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Os { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<wire::WireError> for Error {
    fn from(e: wire::WireError) -> Self {
        Error::Wire(e)
    }
}

/// Channel stored in a header: `None` for per-machine processes (control,
/// supervisor).
pub(crate) fn channel_code(ch: Option<ChannelId>) -> u32 {
    match ch {
        Some(c) => 0x1_0000 | u32::from(c.0),
        None => 0,
    }
}

pub(crate) fn channel_from_code(code: u32) -> Option<ChannelId> {
    if code & 0x1_0000 != 0 {
        Some(ChannelId((code & 0xffff) as u16))
    } else {
        None
    }
}

#[cfg(test)]
pub(crate) mod test_util {
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A shared-memory name unique to this process and call, short enough
    /// for macOS.
    pub fn unique(tag: &str) -> String {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        format!("/tu{}-{tag}{n}", std::process::id() % 1_000_000)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn crate_identity() {
        assert_eq!(env!("CARGO_PKG_NAME"), "notele-ipc");
    }

    /// docs/SPEC.md §16 and D-033: `unsafe` is allowed in `src/sys.rs` only.
    /// Fails if any other source file of the crate allows or uses it, or if
    /// `lib.rs` allows it on anything but `mod sys`.
    #[test]
    fn unsafe_is_confined_to_sys() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut files = Vec::new();
        let mut stack = vec![dir.join("src"), dir.join("tests")];
        while let Some(d) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else {
                continue;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x == "rs") {
                    files.push(p);
                }
            }
        }
        assert!(files.len() >= 8, "found {files:?}");
        // Built from pieces so this file does not match itself.
        let allow = ["allow(", "unsafe_code)"].concat();
        let kw = ["uns", "afe"].concat();
        let uses = [
            format!("{kw} {{"),
            format!("{kw} fn"),
            format!("{kw} impl"),
            format!("{kw} extern"),
        ];
        for f in files {
            let src = std::fs::read_to_string(&f).unwrap();
            let name = f.file_name().unwrap().to_string_lossy().into_owned();
            let in_src = f.parent().is_some_and(|p| p.ends_with("src"));
            if name == "sys.rs" && in_src {
                continue;
            }
            let code: Vec<&str> = src
                .lines()
                .filter(|l| !l.trim_start().starts_with("//"))
                .collect();
            if name == "lib.rs" && in_src {
                let n = code.iter().filter(|l| l.contains(&allow)).count();
                assert_eq!(n, 1, "lib.rs: one allow, on mod sys");
                let i = code.iter().position(|l| l.contains(&allow)).unwrap();
                assert_eq!(code.get(i + 1).map(|s| s.trim()), Some("pub mod sys;"));
            } else {
                assert!(!src.contains(&allow), "{name} allows unsafe code");
            }
            for l in &code {
                for u in &uses {
                    assert!(!l.contains(u.as_str()), "{name}: {l}");
                }
            }
        }
    }
}
