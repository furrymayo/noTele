//! Status blocks (SPEC §3.3, §13.3): one per process in shared memory,
//! written by the process, read by the supervisor (and by the next run of the
//! same process for warm start). They outlive the processes.
//!
//! Two independently sequence-locked sections:
//! - the **heartbeat**, written every frame or every 100 ms: pid, `RunId`,
//!   state, beat count, last `FrameId`, time, start time and 16 counters
//!   whose meaning each process defines (§17.2);
//! - the **payload**, written when it changes: an opaque block (up to
//!   [`STATUS_PAYLOAD_CAPACITY`] bytes) such as the last published
//!   `PoseEstimate`, which analysis restores on warm start (§3.3).
//!
//! Layout (after the 64-byte common header, little-endian): role u32 at 64;
//! heartbeat sequence at 128, fields from 136 (pid u32, state u32, run u64,
//! count u64, last frame + 1 u64, time u64, start time u64, 16 x u64
//! counters); payload sequence at 512, length u32 at 520, bytes from 528.

use crate::header::{self, COMMON_LEN, Common, get_u32, put_u32};
use crate::sys::{self, Access, Mapping};
use crate::{Error, ObjectKind, ReadMiss};
use notele_core::ChannelId;
use notele_core::time::{FrameId, MonoNs, RunId};
use std::sync::atomic::{AtomicU64, Ordering, fence};

/// Counters per heartbeat.
pub const STATUS_COUNTERS: usize = 16;
/// Largest payload a status block holds.
pub const STATUS_PAYLOAD_CAPACITY: usize = 8192;
/// A render or analysis heartbeat older than this means the process hangs
/// (SPEC §3.3), as does a video-core heartbeat (an alarm only).
pub const HUNG_FRAME_PROCESS_NS: u64 = 250_000_000;
/// A control heartbeat older than this means control hangs (SPEC §3.3).
pub const HUNG_CONTROL_NS: u64 = 1_000_000_000;

const OFF_ROLE: usize = 64;
const OFF_HB_SEQ: usize = 128;
const OFF_HB: usize = 136;
const HB_LEN: usize = 48 + 8 * STATUS_COUNTERS;
const OFF_PL_SEQ: usize = 512;
const OFF_PL_LEN: usize = 520;
const OFF_PL: usize = 528;
const TOTAL: usize = (OFF_PL + STATUS_PAYLOAD_CAPACITY).div_ceil(4096) * 4096;
const _: () = assert!(OFF_ROLE == COMMON_LEN && OFF_HB + HB_LEN <= OFF_PL_SEQ);
/// Busy or torn reads are retried this many times before the miss is
/// returned (a writer holds a section for microseconds).
const READ_ATTEMPTS: usize = 4;

/// The noTele processes (SPEC §3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ProcessRole {
    VideoCore,
    Analysis,
    Render,
    Control,
    Supervisor,
    App,
}

impl ProcessRole {
    /// Short name used in object names.
    pub fn short(self) -> &'static str {
        match self {
            ProcessRole::VideoCore => "vid",
            ProcessRole::Analysis => "ana",
            ProcessRole::Render => "ren",
            ProcessRole::Control => "ctl",
            ProcessRole::Supervisor => "sup",
            ProcessRole::App => "app",
        }
    }

    fn code(self) -> u32 {
        match self {
            ProcessRole::VideoCore => 1,
            ProcessRole::Analysis => 2,
            ProcessRole::Render => 3,
            ProcessRole::Control => 4,
            ProcessRole::Supervisor => 5,
            ProcessRole::App => 6,
        }
    }

    fn from_code(c: u32) -> Option<ProcessRole> {
        [
            ProcessRole::VideoCore,
            ProcessRole::Analysis,
            ProcessRole::Render,
            ProcessRole::Control,
            ProcessRole::Supervisor,
            ProcessRole::App,
        ]
        .into_iter()
        .find(|r| r.code() == c)
    }
}

/// One heartbeat (SPEC §3.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Heartbeat {
    pub pid: u32,
    /// The video-core run: its own for the video core, the one it is attached
    /// to for the others (a new value from the video core means it
    /// restarted).
    pub run: RunId,
    /// Process state; each process defines its codes.
    pub state: u32,
    /// Beats since the block was created (continues across restarts).
    pub count: u64,
    pub last_frame: Option<FrameId>,
    pub at: MonoNs,
    /// When the current process started.
    pub started: MonoNs,
    pub counters: [u64; STATUS_COUNTERS],
}

impl Heartbeat {
    /// Nanoseconds since this beat.
    pub fn age_ns(&self, now: MonoNs) -> u64 {
        now.0.saturating_sub(self.at.0)
    }

    /// Older than `limit_ns` (for example [`HUNG_FRAME_PROCESS_NS`]).
    pub fn is_stale(&self, now: MonoNs, limit_ns: u64) -> bool {
        self.age_ns(now) > limit_ns
    }

    fn encode(&self) -> [u8; HB_LEN] {
        let mut b = [0u8; HB_LEN];
        b[0..4].copy_from_slice(&self.pid.to_le_bytes());
        b[4..8].copy_from_slice(&self.state.to_le_bytes());
        let words = [
            self.run.0,
            self.count,
            self.last_frame.map_or(0, |f| f.0.saturating_add(1)),
            self.at.0,
            self.started.0,
        ];
        for (i, w) in words.iter().chain(self.counters.iter()).enumerate() {
            b[8 + 8 * i..16 + 8 * i].copy_from_slice(&w.to_le_bytes());
        }
        b
    }

    fn decode(b: &[u8; HB_LEN]) -> Heartbeat {
        let w = |i: usize| {
            let mut a = [0u8; 8];
            a.copy_from_slice(&b[8 + 8 * i..16 + 8 * i]);
            u64::from_le_bytes(a)
        };
        let mut p = [0u8; 4];
        p.copy_from_slice(&b[0..4]);
        let mut s = [0u8; 4];
        s.copy_from_slice(&b[4..8]);
        let mut counters = [0u64; STATUS_COUNTERS];
        for (i, c) in counters.iter_mut().enumerate() {
            *c = w(5 + i);
        }
        Heartbeat {
            pid: u32::from_le_bytes(p),
            run: RunId(w(0)),
            state: u32::from_le_bytes(s),
            count: w(1),
            last_frame: w(2).checked_sub(1).map(FrameId),
            at: MonoNs(w(3)),
            started: MonoNs(w(4)),
            counters,
        }
    }
}

/// What [`StatusWriter::open_or_create`] found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatusAttach {
    /// No block existed.
    Created,
    /// The previous run's block, with its payload, was kept (warm start).
    Reused,
    /// A block existed but was not usable (another version, kind, role or
    /// size, or never initialised); it was replaced and its payload lost.
    Replaced(String),
}

fn seq_write<F: FnOnce() -> Result<(), Error>>(seq: &AtomicU64, f: F) -> Result<(), Error> {
    let s = seq.load(Ordering::Relaxed);
    let odd = if s.is_multiple_of(2) { s + 1 } else { s + 2 };
    seq.store(odd, Ordering::Relaxed);
    fence(Ordering::Release);
    let r = f();
    // Close the section even if the copy failed: the content is then the
    // writer's problem, not a stuck reader's.
    seq.store(odd + 1, Ordering::Release);
    r
}

fn seq_read<T>(
    map: &Mapping,
    seq_off: usize,
    mut f: impl FnMut() -> Result<T, ReadMiss>,
) -> Result<T, ReadMiss> {
    let seq = map.atomic(seq_off).map_err(|_| ReadMiss::Corrupt)?;
    let mut miss = ReadMiss::Busy;
    for _ in 0..READ_ATTEMPTS {
        let s1 = seq.load(Ordering::Acquire);
        if s1 == 0 {
            return Err(ReadMiss::NotYet);
        }
        if s1 % 2 == 1 {
            miss = ReadMiss::Busy;
            std::hint::spin_loop();
            continue;
        }
        let v = f()?;
        fence(Ordering::Acquire);
        if seq.load(Ordering::Relaxed) == s1 {
            return Ok(v);
        }
        miss = ReadMiss::Torn;
    }
    Err(miss)
}

fn read_heartbeat(map: &Mapping) -> Result<Heartbeat, ReadMiss> {
    seq_read(map, OFF_HB_SEQ, || {
        let mut b = [0u8; HB_LEN];
        map.read(OFF_HB, &mut b).map_err(|_| ReadMiss::Corrupt)?;
        Ok(Heartbeat::decode(&b))
    })
}

fn read_payload(map: &Mapping, dst: &mut Vec<u8>) -> Result<usize, ReadMiss> {
    seq_read(map, OFF_PL_SEQ, || {
        let n = get_u32(map, OFF_PL_LEN).map_err(|_| ReadMiss::Corrupt)? as usize;
        if n > STATUS_PAYLOAD_CAPACITY {
            // A torn length; the sequence check would reject it anyway.
            return Err(ReadMiss::Torn);
        }
        dst.resize(n, 0);
        map.read(OFF_PL, dst).map_err(|_| ReadMiss::Corrupt)?;
        Ok(n)
    })
}

/// A process's own status block.
#[derive(Debug)]
pub struct StatusWriter {
    map: Mapping,
    name: String,
    count: u64,
    started: MonoNs,
    unlink_on_drop: bool,
}

impl StatusWriter {
    /// Attaches to the block under `name`, keeping it (and its payload) if it
    /// is a block of this version, role and channel, and creating it
    /// otherwise.
    pub fn open_or_create(
        name: &str,
        role: ProcessRole,
        channel: Option<ChannelId>,
    ) -> Result<(StatusWriter, StatusAttach), Error> {
        let started = sys::now();
        let reason = match Mapping::open(name, Access::ReadWrite) {
            Ok(map) => match header::validate(&map, name, ObjectKind::Status) {
                Ok(c)
                    if c.total == TOTAL as u64
                        && c.channel == channel
                        && get_u32(&map, OFF_ROLE)? == role.code() =>
                {
                    let count = read_heartbeat(&map).map_or(0, |h| h.count);
                    let w = StatusWriter {
                        map,
                        name: name.to_owned(),
                        count,
                        started,
                        unlink_on_drop: false,
                    };
                    return Ok((w, StatusAttach::Reused));
                }
                Ok(_) => "another role, channel or size".to_owned(),
                Err(e) => e.to_string(),
            },
            Err(Error::NotFound { .. }) => String::new(),
            Err(Error::NotReady { .. }) => "never initialised".to_owned(),
            Err(e) => return Err(e),
        };
        let map = Mapping::create(name, TOTAL)?;
        header::init(
            &map,
            &Common {
                kind: ObjectKind::Status,
                total: TOTAL as u64,
                pid: std::process::id(),
                channel,
                run: RunId(0),
                created: started,
            },
        )?;
        put_u32(&map, OFF_ROLE, role.code())?;
        header::publish(&map)?;
        let attach = if reason.is_empty() {
            StatusAttach::Created
        } else {
            StatusAttach::Replaced(reason)
        };
        let w = StatusWriter {
            map,
            name: name.to_owned(),
            count: 0,
            started,
            unlink_on_drop: false,
        };
        Ok((w, attach))
    }

    /// Removes the name on drop (tests; production keeps the block).
    pub fn set_unlink_on_drop(&mut self, on: bool) {
        self.unlink_on_drop = on;
    }

    /// Writes one heartbeat stamped with the current time. Never waits.
    pub fn beat(
        &mut self,
        run: RunId,
        state: u32,
        last_frame: Option<FrameId>,
        counters: &[u64; STATUS_COUNTERS],
    ) -> Result<Heartbeat, Error> {
        self.count += 1;
        let hb = Heartbeat {
            pid: std::process::id(),
            run,
            state,
            count: self.count,
            last_frame,
            at: sys::now(),
            started: self.started,
            counters: *counters,
        };
        let bytes = hb.encode();
        let map = &self.map;
        seq_write(map.atomic(OFF_HB_SEQ)?, || map.write(OFF_HB, &bytes))?;
        Ok(hb)
    }

    /// Replaces the payload (for example the last published estimate).
    pub fn set_payload(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > STATUS_PAYLOAD_CAPACITY {
            return Err(Error::Geometry {
                name: self.name.clone(),
                detail: format!("payload of {} bytes above capacity", bytes.len()),
            });
        }
        let map = &self.map;
        seq_write(map.atomic(OFF_PL_SEQ)?, || {
            put_u32(map, OFF_PL_LEN, bytes.len() as u32)?;
            map.write(OFF_PL, bytes)
        })
    }

    /// The payload as left by this or a previous run (warm start, SPEC §3.3).
    /// `Err(NotYet)` if none was ever written.
    pub fn payload(&self, dst: &mut Vec<u8>) -> Result<usize, ReadMiss> {
        read_payload(&self.map, dst)
    }
}

impl Drop for StatusWriter {
    fn drop(&mut self) {
        if self.unlink_on_drop {
            let _ = sys::unlink(&self.name);
        }
    }
}

/// Another process's status block, mapped read-only (the supervisor).
#[derive(Debug)]
pub struct StatusReader {
    map: Mapping,
    role: ProcessRole,
    channel: Option<ChannelId>,
}

impl StatusReader {
    pub fn open(name: &str) -> Result<StatusReader, Error> {
        let map = Mapping::open(name, Access::ReadOnly)?;
        let c = header::validate(&map, name, ObjectKind::Status)?;
        let bad = |detail: &str| Error::Geometry {
            name: name.to_owned(),
            detail: detail.to_owned(),
        };
        if c.total != TOTAL as u64 {
            return Err(bad("status block size"));
        }
        let role = ProcessRole::from_code(get_u32(&map, OFF_ROLE)?).ok_or(bad("role"))?;
        Ok(StatusReader {
            map,
            role,
            channel: c.channel,
        })
    }

    pub fn role(&self) -> ProcessRole {
        self.role
    }

    pub fn channel(&self) -> Option<ChannelId> {
        self.channel
    }

    /// The newest heartbeat. `NotYet` before the first beat; `Busy` if a
    /// writer died inside the section.
    pub fn heartbeat(&self) -> Result<Heartbeat, ReadMiss> {
        read_heartbeat(&self.map)
    }

    pub fn payload(&self, dst: &mut Vec<u8>) -> Result<usize, ReadMiss> {
        read_payload(&self.map, dst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::unique;

    #[test]
    fn heartbeat_round_trips_and_ages() {
        let name = unique("st");
        let (mut w, a) =
            StatusWriter::open_or_create(&name, ProcessRole::Render, Some(ChannelId(0))).unwrap();
        w.set_unlink_on_drop(true);
        assert_eq!(a, StatusAttach::Created);
        let r = StatusReader::open(&name).unwrap();
        assert_eq!(
            (r.role(), r.channel()),
            (ProcessRole::Render, Some(ChannelId(0)))
        );
        assert_eq!(r.heartbeat(), Err(ReadMiss::NotYet));
        let mut c = [0u64; STATUS_COUNTERS];
        c[3] = 77;
        let hb = w.beat(RunId(4), 2, Some(FrameId(0)), &c).unwrap();
        let got = r.heartbeat().unwrap();
        assert_eq!(got, hb);
        assert_eq!(
            (got.count, got.last_frame, got.counters[3]),
            (1, Some(FrameId(0)), 77)
        );
        assert_eq!(got.pid, std::process::id());
        assert!(!got.is_stale(sys::now(), HUNG_FRAME_PROCESS_NS));
        assert!(got.is_stale(
            MonoNs(got.at.0 + HUNG_FRAME_PROCESS_NS + 1),
            HUNG_FRAME_PROCESS_NS
        ));
        let hb2 = w.beat(RunId(4), 2, None, &c).unwrap();
        assert_eq!((r.heartbeat().unwrap().count, hb2.last_frame), (2, None));
    }

    #[test]
    fn payload_survives_the_process_for_warm_start() {
        let name = unique("sp");
        {
            let (mut w, _) =
                StatusWriter::open_or_create(&name, ProcessRole::Analysis, Some(ChannelId(1)))
                    .unwrap();
            let mut buf = Vec::new();
            assert_eq!(w.payload(&mut buf), Err(ReadMiss::NotYet));
            w.beat(RunId(1), 0, Some(FrameId(99)), &[0; STATUS_COUNTERS])
                .unwrap();
            w.set_payload(b"last estimate").unwrap();
            assert!(
                w.set_payload(&vec![0; STATUS_PAYLOAD_CAPACITY + 1])
                    .is_err()
            );
        } // the process "crashes": the block stays
        let (mut w, a) =
            StatusWriter::open_or_create(&name, ProcessRole::Analysis, Some(ChannelId(1))).unwrap();
        w.set_unlink_on_drop(true);
        assert_eq!(a, StatusAttach::Reused);
        let mut buf = Vec::new();
        assert_eq!(w.payload(&mut buf), Ok(13));
        assert_eq!(buf, b"last estimate");
        // Beat count continues; the supervisor reads the same payload.
        assert_eq!(
            w.beat(RunId(1), 0, None, &[0; STATUS_COUNTERS])
                .unwrap()
                .count,
            2
        );
        let r = StatusReader::open(&name).unwrap();
        let mut b2 = Vec::new();
        assert_eq!(r.payload(&mut b2), Ok(13));
    }

    #[test]
    fn a_block_of_another_version_or_role_is_replaced_by_its_owner_and_refused_by_readers() {
        let name = unique("sv");
        let (w, _) =
            StatusWriter::open_or_create(&name, ProcessRole::Render, Some(ChannelId(0))).unwrap();
        header::set_version(&w.map, crate::PROTOCOL_VERSION + 1).unwrap();
        assert!(matches!(
            StatusReader::open(&name),
            Err(Error::VersionMismatch { .. })
        ));
        drop(w);
        let (w, a) =
            StatusWriter::open_or_create(&name, ProcessRole::Render, Some(ChannelId(0))).unwrap();
        assert!(
            matches!(a, StatusAttach::Replaced(ref s) if s.contains("protocol version")),
            "{a:?}"
        );
        drop(w);
        let (mut w, a) =
            StatusWriter::open_or_create(&name, ProcessRole::Analysis, Some(ChannelId(0))).unwrap();
        w.set_unlink_on_drop(true);
        assert!(matches!(a, StatusAttach::Replaced(_)), "{a:?}");
    }
}
