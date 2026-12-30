//! The input trace (card t_863c40bd, D-069 a, c): one fixed-size record per
//! buffer at each stage of an input pipeline, plus the scheduling state of
//! the threads that wrote them, to a CSV file. Off unless configured
//! (`[input] trace` of the video core): without a [`Trace`] no probe, thread
//! or buffer is added anywhere.
//!
//! **The queue.** A bounded multi-producer, single-consumer queue of
//! [`TraceRecord`]s, every slot allocated in [`Trace::new`] (a Vyukov
//! bounded queue: each slot carries a sequence number that says whose turn
//! it is). Producers are GStreamer's streaming threads and the video core's
//! capture thread; the one consumer is the `notele-trace` thread
//! ([`TraceWriter`]). Pushing ([`Trace::record`]) reads the candidate slot's
//! turn, makes one strong compare-exchange on the head, and on a win a few
//! atomic stores into the slot and one release store that publishes it: no
//! allocation, lock or I/O, so it is legal on a real-time thread (SPEC
//! §3.4). A producer that loses the compare-exchange has written nothing and
//! tries the next position, **at most [`MAX_PUSH_ATTEMPTS`] compare-exchanges
//! per record** (review B1): after that, and at once when the queue is full,
//! the record is dropped and counted by reason ([`Trace::dropped_full`],
//! [`Trace::dropped_contended`]). A lost race never touches a record, and
//! nothing ever waits for the consumer or for another producer.
//!
//! **Threads.** A record carries the kernel id of the thread that wrote it,
//! read once per thread, when it registers, and cached in a thread-local
//! (never read per record). GStreamer's threads register on their first
//! record by claiming an entry in a fixed table ([`MAX_THREADS`]) with
//! atomics: no lock and no heap allocation; the writer names them from the
//! kernel. **Where the id is read** (D-069 second amendment, a): once, from
//! procfs (`/proc/thread-self/stat`, no disk), on the thread's first traced
//! record, and cached; every later record of that thread uses the cache.
//! That one read is allowed on GStreamer streaming threads: they are not RT
//! threads (SPEC §3.4 binds the RT threads) and they already block in reads
//! and pushes of their own. It is never done on the RT capture thread's
//! steady loop: the capture thread registers (with its name) through
//! [`Trace::register_current_thread`] before it marks itself RT, and a test
//! keeps it so ([`tid_reads_on_this_thread`]). "No probe ever waits" means
//! no lock, no allocation per buffer and no unbounded loop; it does not
//! cover this one-time procfs read. On other hosts the id is a registration
//! number and the file's header says so.
//!
//! **Streams** (amendment b). A record of a stage that can carry several
//! streams (the file input's `demux`, `dec_in`, `dec_out`) carries a stream
//! slot, given to each demuxer source pad and each decoder where it appears
//! ([`STREAM_SLOTS`]; a ninth is not traced and the file says so), with its
//! own count per stage and slot. The writer names each slot (`stream`), its
//! stream id once known (`stream_id`), and which stream reached
//! `videoconvert` (`selected`); the report reads that stream only. A stage
//! with one stream declares its probe (`probe`: attached, or refused by
//! GStreamer; the capture call's `pull` with them), as a slot row declares
//! a tagged stage's (fifth amendment b): the report reads a stage that is
//! not declared as not traced.
//!
//! **The file** ([`Trace::start_writer`]) is appended to, never truncated:
//! a core that restarts with the same configuration (systemd restarts one
//! that finished its frame budget, or was killed) adds a run of its own,
//! which starts with its own header (the process id in its first line), so
//! the run before it survives; after a torn last row (a run killed
//! mid-write) the new header starts a line of its own. `notele-trace`
//! drains the queue every [`DRAIN_EVERY`] and writes and flushes the rows,
//! so a `SIGKILL` leaves the file as of the last completed flush (nominally
//! the last interval; a stalled writer or disk can make it longer).
//! Flushing hands the rows to the kernel and the writer never syncs, so a
//! power loss can lose more. The file grows without limit: a trace is for
//! bounded diagnostic runs. A clean [`TraceWriter::finish`] drains the rest
//! and writes a footer. Every [`SAMPLE_EVERY`] it also reads
//! `/proc/self/task/<tid>/{stat,schedstat,wchan}` of every registered thread
//! (Linux only; elsewhere the header says the sampler is off) and writes a
//! `sched` row when the state letter, the fault counts or the wait channel
//! changed since the previous sample, and every [`SCHED_ROW_EVERY`]
//! otherwise. The times (user, system, on CPU, runnable but waiting) and the
//! slice count advance whenever a thread runs, so they never trigger a row
//! on their own.
//!
//! Columns ([`CSV_HEADER`]): `mono_ns,tid,point,seq,a,b` for a record (the
//! clock the trace was made with, `CLOCK_MONOTONIC` ns in the video core;
//! the stage name; the stage's own buffer count; two stage-specific values,
//! see [`TraceStage`]), then the `sched` columns `state, minflt, majflt,
//! utime, stime` (clock ticks), `cpu_ns, wait_ns, slices` (schedstat) and
//! `text` (the wait channel; a thread's name on its `thread` row). Lines
//! starting with `#` are the header, notes (which element each probe sits
//! on) and the footer. Other points: `thread` (a thread registered), `gone`
//! (its `/proc` entry vanished), `drops` (`a` = records dropped so far
//! because the queue was full, `b` = because a producer lost
//! [`MAX_PUSH_ATTEMPTS`] compare-exchanges in a row; both cumulative within
//! the run).

use std::cell::Cell;
use std::fmt;
use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::IoError;

/// Records the queue holds by default: about 150 s of a 60 Hz file input
/// at seven records a frame, 3 MB.
pub const DEFAULT_CAPACITY: usize = 1 << 16;
/// How often `notele-trace` drains the queue to the file and flushes it.
pub const DRAIN_EVERY: Duration = Duration::from_millis(100);
/// How often the sampler reads the registered threads' `/proc` state.
pub const SAMPLE_EVERY: Duration = Duration::from_millis(1);
/// Longest stretch without a `sched` row for a thread whose state did not
/// change.
pub const SCHED_ROW_EVERY: Duration = Duration::from_millis(50);
/// The most compare-exchanges one push makes before it drops its record
/// (review B1): the capture thread's cost per record is bounded, whatever
/// the other producers do.
pub const MAX_PUSH_ATTEMPTS: u32 = 4;
/// The CSV header line. `stream` (appended after `text`, so every older
/// column keeps its place) is a record's stream slot, empty when the stage
/// has one stream (read, conv, pull, NDI's stages).
pub const CSV_HEADER: &str =
    "mono_ns,tid,point,seq,a,b,state,minflt,majflt,utime,stime,cpu_ns,wait_ns,slices,text,stream";
/// Stream slots per run for demuxer source pads and decoders (amendment b),
/// allocated at open: slots `0..STREAM_SLOTS`. A pad or decoder past them is
/// not traced and the file says so.
pub const STREAM_SLOTS: u8 = 8;
/// The slot of `decodebin`'s own output (videoconvert's input): the raw-video
/// `dec_out`, used by the report when no decoder carries the selected stream.
pub const STREAM_DECODEBIN_OUT: u8 = 8;
/// Threads a trace registers, in a fixed table (no lock on the record
/// path); a thread past it is recorded with its id but not sampled.
pub const MAX_THREADS: usize = 64;
/// Stream codes in a slot's packed word: 0 = no stream, 1 + slot.
const STREAM_CODES: usize = STREAM_DECODEBIN_OUT as usize + 2;

/// A stage of an input pipeline (D-069 b) and what its `a` and `b` hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TraceStage {
    /// File: a buffer `filesrc` hands the demuxer. `a` offset, `b` size.
    Read,
    /// File: a video buffer out of the demuxer; NDI: a video buffer out of
    /// `ndisrcdemux`. `a` PTS ns (`u64::MAX`: none), `b` size.
    Demux,
    /// File: a buffer into the decoder. `a` PTS, `b` size.
    DecIn,
    /// File: a buffer out of the decoder (or, for raw video with no
    /// decoder, out of `decodebin`; the header says which). `a` PTS, `b`
    /// size.
    DecOut,
    /// File: a frame out of `videoconvert`, i.e. the `appsink`'s arrival.
    /// `a` PTS, `b` size.
    Conv,
    /// A `capture` call on the capture thread. File: `a` the wait in ns,
    /// `b` the outcome ([`pull`]). NDI (it never waits): `a` the frames left in
    /// the synchroniser after this tick's take, plus the frames taken from
    /// the appsink this tick `<< 32`; `b` the outcome.
    Pull,
    /// NDI: a buffer out of `ndisrc`. `a` PTS, `b` size.
    Recv,
    /// NDI: a video frame at the video `appsink`'s pad (its arrival). `a`
    /// PTS, `b` size.
    Sink,
}

/// The `b` of a [`TraceStage::Pull`] record.
pub mod pull {
    /// A frame was delivered (file: a sample; NDI: a new picture).
    pub const TAKEN: u64 = 0;
    /// No sample within the timeout (file).
    pub const TIMEOUT: u64 = 1;
    /// End of stream (file).
    pub const END: u64 = 2;
    /// An error (either input).
    pub const ERROR: u64 = 3;
    /// NDI: the last picture repeated.
    pub const REPEATED: u64 = 4;
    /// NDI: no signal (nothing to take or repeat, no receiver, or the
    /// receiver being swapped).
    pub const NO_SIGNAL: u64 = 5;
    /// NDI: a frame in a refused format.
    pub const WRONG_FORMAT: u64 = 6;
}

impl TraceStage {
    pub const ALL: [TraceStage; 8] = [
        TraceStage::Read,
        TraceStage::Demux,
        TraceStage::DecIn,
        TraceStage::DecOut,
        TraceStage::Conv,
        TraceStage::Pull,
        TraceStage::Recv,
        TraceStage::Sink,
    ];

    /// The name in the CSV's `point` column.
    pub fn name(self) -> &'static str {
        match self {
            TraceStage::Read => "read",
            TraceStage::Demux => "demux",
            TraceStage::DecIn => "dec_in",
            TraceStage::DecOut => "dec_out",
            TraceStage::Conv => "conv",
            TraceStage::Pull => "pull",
            TraceStage::Recv => "recv",
            TraceStage::Sink => "sink",
        }
    }

    fn index(self) -> usize {
        match self {
            TraceStage::Read => 0,
            TraceStage::Demux => 1,
            TraceStage::DecIn => 2,
            TraceStage::DecOut => 3,
            TraceStage::Conv => 4,
            TraceStage::Pull => 5,
            TraceStage::Recv => 6,
            TraceStage::Sink => 7,
        }
    }

    fn from_index(i: u64) -> Option<TraceStage> {
        TraceStage::ALL.get(usize::try_from(i).ok()?).copied()
    }
}

/// One record, as the consumer reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TraceRecord {
    pub mono_ns: u64,
    pub tid: u32,
    pub stage: TraceStage,
    /// The record's stream slot ([`STREAM_SLOTS`], [`STREAM_DECODEBIN_OUT`]);
    /// `None` for a stage with one stream.
    pub stream: Option<u8>,
    /// The count of this stage's records on this stream, from 0.
    pub seq: u64,
    pub a: u64,
    pub b: u64,
}

/// What the input found reaches `videoconvert` (amendment b), written as a
/// `selected` row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Selected {
    /// By stream id: the slots whose stream id it is.
    Id(String),
    /// No stream id: the slots on the pads upstream of the link.
    Slots(Vec<u8>),
    /// Neither tells; the reason.
    Unknown(String),
}

/// Reads a stream's id when it is known (a weak pad, on the writer thread).
pub(crate) type StreamIdFn = Box<dyn Fn() -> Option<String> + Send + Sync>;

/// A stream slot: what it is, and its id once known.
struct StreamEntry {
    slot: u8,
    owner: String,
    resolve: Option<StreamIdFn>,
    id: Option<String>,
    announced: bool,
    id_written: bool,
    /// The stages this slot carries probes for (amendment 2 b), and how many
    /// of them the last `slot` row listed.
    stages: Vec<TraceStage>,
    stages_written: Option<usize>,
}

/// The thread table: fixed at open, filled without a lock (amendment a).
struct Threads {
    tid: Box<[AtomicU32]>,
    serial: Box<[AtomicU64]>,
    ready: Box<[AtomicBool]>,
    next: AtomicUsize,
    overflow: AtomicU64,
    /// Names given by an explicit registration (not the record path).
    names: Mutex<Vec<(u64, String)>>,
}

/// One queue slot. `turn` is the Vyukov sequence number: `pos` when the
/// slot is free for the producer of position `pos`, `pos + 1` once that
/// producer has published it, `pos + capacity` once the consumer has read
/// it. The fields are atomics so the queue needs no `unsafe`.
struct Slot {
    turn: AtomicUsize,
    mono_ns: AtomicU64,
    /// `tid << 16 | stream code << 8 | stage index` (stream code 0 = none,
    /// else slot + 1).
    tid_stage: AtomicU64,
    seq: AtomicU64,
    a: AtomicU64,
    b: AtomicU64,
}

/// A thread that has registered with a trace: one lifetime. A kernel id
/// the kernel reuses for a new thread is a new entry (review S2): entries
/// are keyed by a per-thread serial, not by the id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TracedThread {
    pub tid: u32,
    pub name: String,
    /// Process-unique per thread, so a reused `tid` is told apart.
    pub serial: u64,
}

struct Inner {
    /// Process-unique, so the thread-local cache knows which trace it is for.
    id: u64,
    slots: Box<[Slot]>,
    mask: usize,
    head: AtomicUsize,
    /// The consumer's position; only the consumer moves it.
    tail: AtomicUsize,
    dropped_full: AtomicU64,
    dropped_contended: AtomicU64,
    recorded: AtomicU64,
    /// Per stage and stream code.
    stage_seq: [[AtomicU64; STREAM_CODES]; 8],
    clock: fn() -> u64,
    #[cfg(test)]
    hooks: test_hooks::Hooks,
    threads: Threads,
    next_stream: AtomicU8,
    streams_untraced: AtomicU64,
    /// Stream slots (written only where a pad or element appears).
    streams: Mutex<Vec<StreamEntry>>,
    /// Selections not yet written, with the decoder declaration.
    selections: Mutex<Vec<(u64, Selected, Option<bool>)>>,
    /// Probe declarations of the one-stream stages not yet written: the
    /// stage, and whether its probe is attached.
    probes: Mutex<Vec<(TraceStage, bool)>>,
    /// Notes not yet written to the file (probe placement and the like).
    notes: Mutex<Vec<String>>,
}

static NEXT_TRACE_ID: AtomicU64 = AtomicU64::new(1);
/// Traces alive in this process, and probes ever attached for one: a run
/// without `[input] trace` must leave both where they were (the video
/// core's allocation test checks it).
static TRACES_ALIVE: AtomicU64 = AtomicU64::new(0);
static PROBES_ATTACHED: AtomicU64 = AtomicU64::new(0);

/// Input traces alive in this process.
pub fn traces_alive() -> u64 {
    TRACES_ALIVE.load(Ordering::Relaxed)
}

/// Trace probes ever attached in this process.
pub fn probes_attached() -> u64 {
    PROBES_ATTACHED.load(Ordering::Relaxed)
}

/// Counts one attached probe (the file and NDI backends' helper).
#[cfg_attr(not(feature = "file"), allow(dead_code))]
pub(crate) fn count_probe() {
    PROBES_ATTACHED.fetch_add(1, Ordering::Relaxed);
}

impl Drop for Inner {
    fn drop(&mut self) {
        TRACES_ALIVE.fetch_sub(1, Ordering::Relaxed);
    }
}
/// Registration numbers where the host has no kernel thread id to read.
#[cfg(not(target_os = "linux"))]
static NEXT_LOCAL_TID: AtomicU32 = AtomicU32::new(1);

static NEXT_THREAD_SERIAL: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// This thread's serial (0: not given yet). Const-initialised, no
    /// destructor.
    static THREAD_SERIAL: Cell<u64> = const { Cell::new(0) };
}

/// The calling thread's serial, given on first use.
fn thread_serial() -> u64 {
    THREAD_SERIAL
        .try_with(|c| {
            if c.get() == 0 {
                c.set(NEXT_THREAD_SERIAL.fetch_add(1, Ordering::Relaxed));
            }
            c.get()
        })
        .unwrap_or(0)
}

thread_local! {
    /// `(trace id, tid)` of the trace this thread last registered with.
    /// Const-initialised and without a destructor: reading it never
    /// allocates.
    static REGISTERED: Cell<(u64, u32)> = const { Cell::new((0, 0)) };
}

#[cfg(not(target_os = "linux"))]
thread_local! {
    /// This thread's registration number, once it has one (0: none yet).
    static LOCAL_TID: Cell<u32> = const { Cell::new(0) };
}

/// The input trace's producer side; cheap to clone, shared by every probe.
#[derive(Clone)]
pub struct Trace {
    inner: Arc<Inner>,
}

impl fmt::Debug for Trace {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Trace")
            .field("capacity", &self.capacity())
            .field("recorded", &self.recorded())
            .field("dropped", &self.dropped())
            .finish()
    }
}

/// Two handles are equal when they are the same trace.
impl PartialEq for Trace {
    fn eq(&self, other: &Trace) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl Eq for Trace {}

impl Trace {
    /// A trace whose queue holds `capacity` records (rounded up to a power
    /// of two, at least 2), every slot allocated here. `clock` stamps each
    /// record; the video core passes its `CLOCK_MONOTONIC` reading, the
    /// clock of its `frames.csv`.
    pub fn new(capacity: usize, clock: fn() -> u64) -> Trace {
        let cap = capacity.max(2).next_power_of_two();
        TRACES_ALIVE.fetch_add(1, Ordering::Relaxed);
        let slots = (0..cap)
            .map(|i| Slot {
                turn: AtomicUsize::new(i),
                mono_ns: AtomicU64::new(0),
                tid_stage: AtomicU64::new(0),
                seq: AtomicU64::new(0),
                a: AtomicU64::new(0),
                b: AtomicU64::new(0),
            })
            .collect();
        Trace {
            inner: Arc::new(Inner {
                id: NEXT_TRACE_ID.fetch_add(1, Ordering::Relaxed),
                slots,
                mask: cap - 1,
                head: AtomicUsize::new(0),
                tail: AtomicUsize::new(0),
                dropped_full: AtomicU64::new(0),
                dropped_contended: AtomicU64::new(0),
                recorded: AtomicU64::new(0),
                stage_seq: std::array::from_fn(|_| std::array::from_fn(|_| AtomicU64::new(0))),
                clock,
                threads: Threads {
                    tid: (0..MAX_THREADS).map(|_| AtomicU32::new(0)).collect(),
                    serial: (0..MAX_THREADS).map(|_| AtomicU64::new(0)).collect(),
                    ready: (0..MAX_THREADS).map(|_| AtomicBool::new(false)).collect(),
                    next: AtomicUsize::new(0),
                    overflow: AtomicU64::new(0),
                    names: Mutex::new(Vec::new()),
                },
                next_stream: AtomicU8::new(0),
                streams_untraced: AtomicU64::new(0),
                streams: Mutex::new(Vec::new()),
                selections: Mutex::new(Vec::new()),
                probes: Mutex::new(Vec::new()),
                notes: Mutex::new(Vec::new()),
                #[cfg(test)]
                hooks: test_hooks::Hooks::default(),
            }),
        }
    }

    pub fn capacity(&self) -> usize {
        self.inner.slots.len()
    }

    /// Records pushed into the queue so far.
    pub fn recorded(&self) -> u64 {
        self.inner.recorded.load(Ordering::Relaxed)
    }

    /// Records dropped, for either reason.
    pub fn dropped(&self) -> u64 {
        self.dropped_full() + self.dropped_contended()
    }

    /// Records dropped because the queue was full.
    pub fn dropped_full(&self) -> u64 {
        self.inner.dropped_full.load(Ordering::Relaxed)
    }

    /// Records dropped because their producer lost [`MAX_PUSH_ATTEMPTS`]
    /// compare-exchanges in a row.
    pub fn dropped_contended(&self) -> u64 {
        self.inner.dropped_contended.load(Ordering::Relaxed)
    }

    /// The trace's clock, now.
    pub fn now(&self) -> u64 {
        (self.inner.clock)()
    }

    /// Registers the calling thread under `name` and returns its id. A
    /// real-time thread calls this before its steady loop, so its records
    /// never take the registration path. Registering again is cheap and
    /// harmless; a new thread that got a reused kernel id registers as a new
    /// lifetime (its serial differs). The name is stored under a lock: this
    /// is not the record path.
    pub fn register_current_thread(&self, name: &str) -> u32 {
        let tid = self.register_quietly();
        let serial = thread_serial();
        if let Ok(mut n) = self.inner.threads.names.lock()
            && !n.iter().any(|(s, _)| *s == serial)
        {
            n.push((serial, name.to_owned()));
        }
        tid
    }

    /// The record path's registration (a thread's first record): its id is
    /// read once and its entry claimed in the fixed thread table, with no
    /// lock and no heap allocation (amendment a). The writer names it.
    fn register_quietly(&self) -> u32 {
        let id = self.inner.id;
        if let Ok((tid_of, tid)) = REGISTERED.try_with(Cell::get)
            && tid_of == id
        {
            return tid;
        }
        let tid = current_tid();
        let _ = REGISTERED.try_with(|c| c.set((id, tid)));
        self.claim_thread(tid, thread_serial());
        tid
    }

    /// One entry in the thread table unless this thread (its serial) has
    /// one already. Lock-free; a full table counts the thread and leaves it
    /// unsampled.
    fn claim_thread(&self, tid: u32, serial: u64) {
        let th = &self.inner.threads;
        let n = th.next.load(Ordering::Acquire).min(MAX_THREADS);
        if (0..n).any(|i| {
            th.ready[i].load(Ordering::Acquire) && th.serial[i].load(Ordering::Relaxed) == serial
        }) {
            return;
        }
        let i = th.next.fetch_add(1, Ordering::AcqRel);
        if i >= MAX_THREADS {
            th.overflow.fetch_add(1, Ordering::Relaxed);
            return;
        }
        th.tid[i].store(tid, Ordering::Relaxed);
        th.serial[i].store(serial, Ordering::Relaxed);
        th.ready[i].store(true, Ordering::Release);
    }

    /// The threads registered so far, in order; a thread named by an
    /// explicit registration has that name, any other "?" (the writer
    /// names those from the kernel).
    pub fn threads(&self) -> Vec<TracedThread> {
        let th = &self.inner.threads;
        let names = th.names.lock().map(|n| n.clone()).unwrap_or_default();
        let n = th.next.load(Ordering::Acquire).min(MAX_THREADS);
        (0..n)
            .filter(|&i| th.ready[i].load(Ordering::Acquire))
            .map(|i| {
                let serial = th.serial[i].load(Ordering::Relaxed);
                TracedThread {
                    tid: th.tid[i].load(Ordering::Relaxed),
                    name: names
                        .iter()
                        .find(|(s, _)| *s == serial)
                        .map_or_else(|| "?".to_owned(), |(_, n)| n.clone()),
                    serial,
                }
            })
            .collect()
    }

    /// A stream slot for a demuxer source pad or a decoder that just
    /// appeared (amendment b); called where it appears (a signal callback,
    /// which may lock and allocate), never per buffer. `resolve` reads its
    /// stream id when known. `None` when every slot is taken: that one is
    /// not traced, and a note says so.
    #[cfg_attr(not(feature = "file"), allow(dead_code))]
    pub(crate) fn stream_slot(&self, owner: String, resolve: Option<StreamIdFn>) -> Option<u8> {
        let slot = self
            .inner
            .next_stream
            .try_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                (n < STREAM_SLOTS).then_some(n + 1)
            })
            .ok();
        match slot {
            Some(slot) => {
                if let Ok(mut st) = self.inner.streams.lock() {
                    st.push(StreamEntry {
                        slot,
                        owner,
                        resolve,
                        id: None,
                        announced: false,
                        id_written: false,
                        stages: Vec::new(),
                        stages_written: None,
                    });
                }
                Some(slot)
            }
            None => {
                self.inner.streams_untraced.fetch_add(1, Ordering::Relaxed);
                self.note(format!(
                    "stream {owner} not traced: all {STREAM_SLOTS} stream slots are in use"
                ));
                None
            }
        }
    }

    /// Declares that slot `slot` carries a probe for `stage` (amendment 2
    /// b), for its `slot` row; called where the probe is attached (a signal
    /// callback, or the input's open for slot [`STREAM_DECODEBIN_OUT`]),
    /// never per buffer.
    #[cfg_attr(not(feature = "file"), allow(dead_code))]
    pub(crate) fn stream_stage(&self, slot: u8, stage: TraceStage, owner: &str) {
        if let Ok(mut st) = self.inner.streams.lock() {
            if !st.iter().any(|e| e.slot == slot) {
                st.push(StreamEntry {
                    slot,
                    owner: owner.to_owned(),
                    resolve: None,
                    id: None,
                    announced: false,
                    id_written: false,
                    stages: Vec::new(),
                    stages_written: None,
                });
            }
            if let Some(e) = st.iter_mut().find(|e| e.slot == slot)
                && !e.stages.contains(&stage)
            {
                e.stages.push(stage);
            }
        }
    }

    /// The input's finding of which stream reaches `videoconvert`, for a
    /// `selected` row (written by the writer), with whether a decoder
    /// carries it (`None`: not known), the decision the report takes for
    /// `dec_out` (amendment 2 b). Called at that link (a signal callback);
    /// every slot's id is read now as well, so a stream that ends soon after
    /// is still matched.
    #[cfg_attr(not(feature = "file"), allow(dead_code))]
    pub(crate) fn select(&self, sel: Selected, decoder: Option<bool>) {
        if let Ok(mut st) = self.inner.streams.lock() {
            resolve_ids(&mut st);
        }
        let now = self.now();
        if let Ok(mut q) = self.inner.selections.lock() {
            q.push((now, sel, decoder));
        }
    }

    /// Declares a probe of a stage with one stream (fifth amendment b):
    /// `attached`, or refused by GStreamer, for a `probe` row (text the
    /// stage, a = 1 attached, 0 refused). Called where the probe is attached
    /// (the input's open or a signal callback), never per buffer.
    #[cfg_attr(not(feature = "file"), allow(dead_code))]
    pub(crate) fn declare_probe(&self, stage: TraceStage, attached: bool) {
        if let Ok(mut q) = self.inner.probes.lock() {
            q.push((stage, attached));
        }
    }

    /// The probe declarations not yet written (the NDI live input's test).
    #[cfg(all(test, feature = "ndi"))]
    pub(crate) fn declared_probes_for_test(&self) -> Vec<(TraceStage, bool)> {
        self.inner
            .probes
            .lock()
            .map(|q| q.clone())
            .unwrap_or_default()
    }

    /// A line for the file's header (or, after the writer started, a `#`
    /// line at the next drain): which element a probe sits on, and the
    /// like. Not for a real-time thread.
    pub fn note(&self, line: impl Into<String>) {
        if let Ok(mut n) = self.inner.notes.lock() {
            n.push(line.into());
        }
    }

    /// Every lock this module has, held until the guard drops (tests).
    #[cfg(test)]
    pub(crate) fn hold_every_lock_for_test(&self) -> impl Drop + '_ {
        use std::sync::MutexGuard;
        #[allow(dead_code)]
        struct Held<'a>(
            MutexGuard<'a, Vec<(u64, String)>>,
            MutexGuard<'a, Vec<StreamEntry>>,
            MutexGuard<'a, Vec<(u64, Selected, Option<bool>)>>,
            MutexGuard<'a, Vec<(TraceStage, bool)>>,
            MutexGuard<'a, Vec<String>>,
            test_hooks::Held<'a>,
        );
        impl Drop for Held<'_> {
            fn drop(&mut self) {}
        }
        let i = &self.inner;
        Held(
            i.threads.names.lock().unwrap_or_else(|e| e.into_inner()),
            i.streams.lock().unwrap_or_else(|e| e.into_inner()),
            i.selections.lock().unwrap_or_else(|e| e.into_inner()),
            i.probes.lock().unwrap_or_else(|e| e.into_inner()),
            i.notes.lock().unwrap_or_else(|e| e.into_inner()),
            i.hooks.hold(),
        )
    }

    fn take_notes(&self) -> Vec<String> {
        self.inner
            .notes
            .lock()
            .map(|mut n| std::mem::take(&mut *n))
            .unwrap_or_default()
    }

    /// Pushes one record of `stage` now (a stage with one stream); `seq` is
    /// the stage's own count. At most [`MAX_PUSH_ATTEMPTS`] compare-exchanges
    /// and atomic stores: no allocation, lock or I/O. A full queue or a lost
    /// contention drops it (counted by reason).
    pub fn record(&self, stage: TraceStage, a: u64, b: u64) {
        self.record_on(stage, None, a, b);
    }

    /// [`Trace::record`] for a record of stream slot `slot`, with the
    /// stage's count on that stream.
    pub fn record_stream(&self, stage: TraceStage, slot: u8, a: u64, b: u64) {
        self.record_on(stage, Some(slot), a, b);
    }

    fn record_on(&self, stage: TraceStage, stream: Option<u8>, a: u64, b: u64) {
        let tid = self.cached_tid();
        let code = stream.map_or(0, |s| usize::from(s.min(STREAM_DECODEBIN_OUT)) + 1);
        let seq = self.inner.stage_seq[stage.index()][code].fetch_add(1, Ordering::Relaxed);
        self.push(TraceRecord {
            mono_ns: (self.inner.clock)(),
            tid,
            stage,
            stream,
            seq,
            a,
            b,
        });
    }

    /// The calling thread's id: from the thread-local cache, or claimed in
    /// the thread table now (a GStreamer thread's first record).
    fn cached_tid(&self) -> u32 {
        match REGISTERED.try_with(Cell::get) {
            Ok((id, tid)) if id == self.inner.id => tid,
            Ok(_) => self.register_quietly(),
            // The thread is being torn down: no cache, no registration.
            Err(_) => 0,
        }
    }

    /// The queue's push; see the module documentation. Each attempt reads
    /// the candidate slot's turn and makes at most one strong
    /// compare-exchange; there are at most [`MAX_PUSH_ATTEMPTS`].
    fn push(&self, r: TraceRecord) {
        let inner = &*self.inner;
        let mut pos = inner.head.load(Ordering::Relaxed);
        let mut won = None;
        for _attempt in 0..MAX_PUSH_ATTEMPTS {
            let slot = &inner.slots[pos & inner.mask];
            let turn = slot.turn.load(Ordering::Acquire);
            if (turn.wrapping_sub(pos) as isize) < 0 {
                // The slot still holds a record from one lap ago: full.
                inner.dropped_full.fetch_add(1, Ordering::Relaxed);
                #[cfg(test)]
                self.inner.hooks.end_push();
                return;
            }
            if turn != pos {
                // Another producer took this position since we read the
                // head: try the newest head (one attempt spent).
                pos = inner.head.load(Ordering::Relaxed);
                continue;
            }
            #[cfg(test)]
            self.inner.hooks.before_cas(self);
            #[cfg(test)]
            self.inner.hooks.count_cas();
            // Free for this position: claim it. A loser writes nothing.
            match inner.head.compare_exchange(
                pos,
                pos.wrapping_add(1),
                Ordering::Relaxed,
                Ordering::Relaxed,
            ) {
                Ok(_) => {
                    won = Some(slot);
                    break;
                }
                Err(now) => pos = now,
            }
        }
        #[cfg(test)]
        self.inner.hooks.end_push();
        let Some(slot) = won else {
            inner.dropped_contended.fetch_add(1, Ordering::Relaxed);
            return;
        };
        #[cfg(test)]
        self.inner.hooks.after_claim();
        slot.mono_ns.store(r.mono_ns, Ordering::Relaxed);
        let code = r
            .stream
            .map_or(0, |s| u64::from(s.min(STREAM_DECODEBIN_OUT)) + 1);
        slot.tid_stage.store(
            u64::from(r.tid) << 16 | code << 8 | r.stage.index() as u64,
            Ordering::Relaxed,
        );
        slot.seq.store(r.seq, Ordering::Relaxed);
        slot.a.store(r.a, Ordering::Relaxed);
        slot.b.store(r.b, Ordering::Relaxed);
        slot.turn.store(pos.wrapping_add(1), Ordering::Release);
        inner.recorded.fetch_add(1, Ordering::Relaxed);
    }

    /// Moves every published record into `out`, oldest first, and returns
    /// how many. One consumer only (the writer, or a test): two concurrent
    /// drains would race on the tail.
    pub fn drain(&self, out: &mut Vec<TraceRecord>) -> usize {
        let inner = &*self.inner;
        let mut pos = inner.tail.load(Ordering::Relaxed);
        let mut n = 0;
        loop {
            let slot = &inner.slots[pos & inner.mask];
            if slot.turn.load(Ordering::Acquire) != pos.wrapping_add(1) {
                // Empty, or the producer of this position has not published
                // yet: what follows waits for the next drain.
                break;
            }
            let ts = slot.tid_stage.load(Ordering::Relaxed);
            let rec = TraceStage::from_index(ts & 0xFF).map(|stage| TraceRecord {
                mono_ns: slot.mono_ns.load(Ordering::Relaxed),
                tid: u32::try_from(ts >> 16).unwrap_or(u32::MAX),
                stage,
                stream: match (ts >> 8) & 0xFF {
                    0 => None,
                    c => u8::try_from(c - 1).ok(),
                },
                seq: slot.seq.load(Ordering::Relaxed),
                a: slot.a.load(Ordering::Relaxed),
                b: slot.b.load(Ordering::Relaxed),
            });
            slot.turn
                .store(pos.wrapping_add(inner.mask + 1), Ordering::Release);
            pos = pos.wrapping_add(1);
            if let Some(r) = rec {
                out.push(r);
                n += 1;
            }
        }
        inner.tail.store(pos, Ordering::Relaxed);
        n
    }

    /// Opens `path` for appending (created if missing; an earlier run's rows
    /// stay), writes this run's header and starts the `notele-trace`
    /// thread. Call it after the input is open, so the
    /// header carries the probe notes; later notes follow as `#` lines.
    pub fn start_writer(&self, path: &Path) -> Result<TraceWriter, IoError> {
        let mut file = File::options()
            .create(true)
            .read(true)
            .append(true)
            .open(path)
            .map_err(|e| {
                IoError::Device(format!("input trace {}: cannot open: {e}", path.display()))
            })?;
        // A run killed mid-write can leave the file without a final newline;
        // this run's header must start a line of its own (review S1). The
        // old bytes stay as they are.
        let torn = ends_mid_line(&mut file).map_err(|e| {
            IoError::Device(format!(
                "input trace {}: reading its end: {e}",
                path.display()
            ))
        })?;
        let mut w = BufWriter::with_capacity(1 << 20, file);
        let header = (|| -> io::Result<()> {
            if torn {
                writeln!(w)?;
            }
            writeln!(
                w,
                "# notele input trace (D-069); pid {}; clock CLOCK_MONOTONIC ns; queue {} records",
                std::process::id(),
                self.capacity()
            )?;
            writeln!(
                w,
                "# push: at most {MAX_PUSH_ATTEMPTS} compare-exchanges per record, then dropped and counted as contended; a full queue drops at once (drops rows: a = full, b = contended)"
            )?;
            writeln!(w, "# tid: {TID_KIND}")?;
            writeln!(
                w,
                "# stream (last column): a record's stream slot, 0 to {} a demuxer source pad or a decoder (its stream row names it, its stream_id row gives its stream id), {STREAM_DECODEBIN_OUT} decodebin's output (the raw-video dec_out); empty for a stage with one stream. slot rows list the stages a slot carries probes for (text, + separated). selected rows name the stream that reaches videoconvert: a = 0 by stream id (text), 1 by pad ancestry (stream column), 2 unknown (text says why); b = 1 a decoder carries it, 0 none (raw video), empty not known. probe rows declare a stage with one stream (text the stage, a = 1 its probe attached, 0 refused by GStreamer; pull is the capture call): a stage neither a slot row nor a probe row declares is not traced",
                STREAM_SLOTS - 1
            )?;
            writeln!(w, "# sampler: {}", sampler::DESCRIPTION)?;
            for n in self.take_notes() {
                writeln!(w, "# {}", one_line(&n))?;
            }
            writeln!(w, "{CSV_HEADER}")?;
            w.flush()
        })();
        header.map_err(|e| {
            IoError::Device(format!("input trace {}: writing: {e}", path.display()))
        })?;
        let stop = Arc::new(AtomicBool::new(false));
        let trace = self.clone();
        let st = Arc::clone(&stop);
        let path_buf = path.to_path_buf();
        let handle = std::thread::Builder::new()
            .name("notele-trace".into())
            .spawn(move || writer_loop(&trace, w, &st))
            .map_err(|e| IoError::Device(format!("spawning notele-trace: {e}")))?;
        Ok(TraceWriter {
            stop,
            handle: Some(handle),
            path: path_buf,
        })
    }
}

/// Whether `file` is non-empty and its last byte is not a newline.
fn ends_mid_line(file: &mut File) -> io::Result<bool> {
    use std::io::{Read, Seek, SeekFrom};
    if file.metadata()?.len() == 0 {
        return Ok(false);
    }
    file.seek(SeekFrom::End(-1))?;
    let mut last = [0u8; 1];
    file.read_exact(&mut last)?;
    Ok(last[0] != b'\n')
}

#[cfg(target_os = "linux")]
const TID_KIND: &str = "kernel thread id (/proc/thread-self)";
#[cfg(not(target_os = "linux"))]
const TID_KIND: &str =
    "a registration number, not a kernel thread id (this host has no /proc/thread-self)";

thread_local! {
    /// How many times this thread read its id ([`tid_reads_on_this_thread`]).
    static TID_READS: Cell<u64> = const { Cell::new(0) };
}

/// How many times the calling thread has read its kernel id (from procfs on
/// Linux). A thread reads it once, on its first traced record or at its
/// explicit registration; the RT capture thread registers before its steady
/// loop, so this count never moves inside that loop (amendment 2 a; the
/// video core's allocation test checks it).
pub fn tid_reads_on_this_thread() -> u64 {
    TID_READS.try_with(Cell::get).unwrap_or(0)
}

/// The calling thread's kernel id (Linux: the first field of
/// `/proc/thread-self/stat`, a procfs read, no disk), else a registration
/// number. No heap allocation; called once per thread and counted.
fn current_tid() -> u32 {
    let _ = TID_READS.try_with(|c| c.set(c.get() + 1));
    #[cfg(target_os = "linux")]
    {
        // `/proc/thread-self/stat` starts with the thread id. A short path
        // and a stack buffer: no heap allocation on a thread's first record.
        use std::io::Read;
        let mut buf = [0u8; 24];
        let n = File::open("/proc/thread-self/stat")
            .and_then(|mut f| f.read(&mut buf))
            .unwrap_or(0);
        let mut tid = 0u32;
        for &c in &buf[..n] {
            if !c.is_ascii_digit() {
                break;
            }
            tid = tid.saturating_mul(10).saturating_add(u32::from(c - b'0'));
        }
        tid
    }
    #[cfg(not(target_os = "linux"))]
    {
        LOCAL_TID
            .try_with(|c| {
                if c.get() == 0 {
                    c.set(NEXT_LOCAL_TID.fetch_add(1, Ordering::Relaxed));
                }
                c.get()
            })
            .unwrap_or(0)
    }
}

/// `s` as one CSV-safe field: no commas, quotes or line breaks.
fn one_line(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            ',' | '"' | '\n' | '\r' => '_',
            c => c,
        })
        .collect()
}

/// What a finished [`TraceWriter`] wrote.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TraceStats {
    pub records: u64,
    /// Dropped because the queue was full.
    pub dropped: u64,
    /// Dropped after [`MAX_PUSH_ATTEMPTS`] lost compare-exchanges.
    pub dropped_contended: u64,
    pub sched_rows: u64,
    pub threads: u64,
}

impl fmt::Display for TraceStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} records, {} dropped (queue full), {} dropped (contended), {} sched rows, {} threads",
            self.records, self.dropped, self.dropped_contended, self.sched_rows, self.threads
        )
    }
}

/// The running `notele-trace` thread. [`TraceWriter::finish`] (or drop)
/// stops it after a last drain and closes the file.
pub struct TraceWriter {
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<io::Result<TraceStats>>>,
    path: PathBuf,
}

impl TraceWriter {
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Stops the thread: a last drain, the footer, flush and close.
    pub fn finish(mut self) -> Result<TraceStats, IoError> {
        self.stop_and_join()
    }

    fn stop_and_join(&mut self) -> Result<TraceStats, IoError> {
        self.stop.store(true, Ordering::Release);
        match self.handle.take().map(JoinHandle::join) {
            Some(Ok(Ok(s))) => Ok(s),
            Some(Ok(Err(e))) => Err(IoError::Device(format!(
                "input trace {}: {e}",
                self.path.display()
            ))),
            Some(Err(_)) => Err(IoError::Device("notele-trace panicked".into())),
            None => Err(IoError::Device("input trace already finished".into())),
        }
    }
}

impl Drop for TraceWriter {
    fn drop(&mut self) {
        if self.handle.is_some() {
            let _ = self.stop_and_join();
        }
    }
}

fn opt(v: u64) -> String {
    if v == u64::MAX {
        String::new()
    } else {
        v.to_string()
    }
}

fn write_record(w: &mut impl Write, r: &TraceRecord) -> io::Result<()> {
    writeln!(
        w,
        "{},{},{},{},{},{},,,,,,,,,,{}",
        r.mono_ns,
        r.tid,
        r.stage.name(),
        r.seq,
        opt(r.a),
        r.b,
        r.stream.map_or_else(String::new, |s| s.to_string())
    )
}

/// Reads the id of every slot that has none yet (the writer, or the
/// selection's signal callback; never a buffer probe).
fn resolve_ids(st: &mut [StreamEntry]) {
    for e in st.iter_mut().filter(|e| e.id.is_none()) {
        if let Some(f) = &e.resolve {
            e.id = f();
        }
    }
}

/// `stream`, `stream_id`, `slot`, `selected` and `probe` rows for what is
/// new.
fn write_streams(trace: &Trace, now: u64, w: &mut impl Write) -> io::Result<()> {
    let probes = trace
        .inner
        .probes
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default();
    for (stage, attached) in probes {
        writeln!(
            w,
            "{now},0,probe,0,{},,,,,,,,,,{},",
            u8::from(attached),
            stage.name()
        )?;
    }
    if let Ok(mut st) = trace.inner.streams.lock() {
        resolve_ids(&mut st);
        for e in st.iter_mut() {
            if !e.announced {
                writeln!(
                    w,
                    "{now},0,stream,{},,,,,,,,,,,{},{}",
                    e.slot,
                    one_line(&e.owner),
                    e.slot
                )?;
                e.announced = true;
            }
            if e.stages_written != Some(e.stages.len()) {
                let list: Vec<&str> = e.stages.iter().map(|s| s.name()).collect();
                writeln!(
                    w,
                    "{now},0,slot,{},,,,,,,,,,,{},{}",
                    e.slot,
                    list.join("+"),
                    e.slot
                )?;
                e.stages_written = Some(e.stages.len());
            }
            if !e.id_written
                && let Some(id) = &e.id
            {
                writeln!(
                    w,
                    "{now},0,stream_id,{},,,,,,,,,,,{},{}",
                    e.slot,
                    one_line(id),
                    e.slot
                )?;
                e.id_written = true;
            }
        }
    }
    let sels = trace
        .inner
        .selections
        .lock()
        .map(|mut q| std::mem::take(&mut *q))
        .unwrap_or_default();
    for (t, sel, decoder) in sels {
        let dec = decoder.map_or("", |d| if d { "1" } else { "0" });
        match sel {
            Selected::Id(id) => writeln!(w, "{t},0,selected,0,0,{dec},,,,,,,,,{},", one_line(&id))?,
            Selected::Slots(v) => {
                for slot in v {
                    writeln!(w, "{t},0,selected,0,1,{dec},,,,,,,,,ancestry,{slot}")?;
                }
            }
            Selected::Unknown(why) => {
                writeln!(w, "{t},0,selected,0,2,{dec},,,,,,,,,{},", one_line(&why))?
            }
        }
    }
    Ok(())
}

/// The thread's name as the kernel has it (Linux), for a thread that
/// registered on its first record.
fn kernel_name(tid: u32) -> String {
    #[cfg(target_os = "linux")]
    if let Ok(s) = std::fs::read_to_string(format!("/proc/self/task/{tid}/comm")) {
        return s.trim().to_owned();
    }
    let _ = tid;
    "?".to_owned()
}

/// The `notele-trace` thread: sample every millisecond, drain and flush
/// every 100 ms, until stopped. The intervals run on `Instant`; the trace's
/// own clock only stamps the rows.
fn writer_loop(trace: &Trace, mut w: BufWriter<File>, stop: &AtomicBool) -> io::Result<TraceStats> {
    let mut stats = TraceStats::default();
    let mut buf: Vec<TraceRecord> = Vec::with_capacity(trace.capacity());
    let mut sampler = sampler::Sampler::new();
    let mut known_threads = [false; MAX_THREADS];
    let mut threads_overflow = 0u64;
    let mut last_dropped = (0u64, 0u64);
    let start = Instant::now();
    let mut next_sample = start;
    let mut next_drain = start + DRAIN_EVERY;
    loop {
        let stopping = stop.load(Ordering::Acquire);
        let now = trace.now();
        let elapsed = start.elapsed();
        // New threads: a `thread` row, and the sampler opens their files.
        let th = &trace.inner.threads;
        let n = th.next.load(Ordering::Acquire).min(MAX_THREADS);
        for i in 0..n {
            if known_threads[i] || !th.ready[i].load(Ordering::Acquire) {
                continue;
            }
            known_threads[i] = true;
            let tid = th.tid[i].load(Ordering::Relaxed);
            let serial = th.serial[i].load(Ordering::Relaxed);
            let name = th
                .names
                .lock()
                .ok()
                .and_then(|n| n.iter().find(|(s, _)| *s == serial).map(|(_, n)| n.clone()))
                .unwrap_or_else(|| kernel_name(tid));
            // A kernel id registered again by a new thread: the old
            // lifetime ends here, before the new one's `thread` row.
            if let Some(rows) = sampler.add(tid) {
                writeln!(w, "{now},{tid},gone,{rows},,,,,,,,,,,,")?;
            }
            writeln!(w, "{now},{tid},thread,0,,,,,,,,,,,{},", one_line(&name))?;
            stats.threads += 1;
        }
        let over = th.overflow.load(Ordering::Relaxed);
        if over != threads_overflow {
            writeln!(
                w,
                "# {over} threads past the table of {MAX_THREADS}: recorded with their id, not sampled"
            )?;
            threads_overflow = over;
        }
        stats.sched_rows += sampler.sample(now, elapsed, &mut w)?;
        if Instant::now() >= next_drain || stopping {
            next_drain = Instant::now() + DRAIN_EVERY;
            for n in trace.take_notes() {
                writeln!(w, "# {}", one_line(&n))?;
            }
            write_streams(trace, now, &mut w)?;
            buf.clear();
            trace.drain(&mut buf);
            for r in &buf {
                write_record(&mut w, r)?;
            }
            stats.records += buf.len() as u64;
            let dropped = (trace.dropped_full(), trace.dropped_contended());
            if dropped != last_dropped {
                writeln!(w, "{now},0,drops,0,{},{},,,,,,,,,,", dropped.0, dropped.1)?;
                last_dropped = dropped;
            }
            w.flush()?;
        }
        if stopping {
            break;
        }
        // The next millisecond on the grid; a late wake-up skips ahead, it
        // never samples twice to catch up.
        next_sample += SAMPLE_EVERY;
        let t = Instant::now();
        if next_sample <= t {
            next_sample = t + SAMPLE_EVERY;
        }
        std::thread::sleep(next_sample - t);
    }
    stats.dropped = trace.dropped_full();
    stats.dropped_contended = trace.dropped_contended();
    writeln!(w, "# end: {stats}")?;
    w.flush()?;
    Ok(stats)
}

/// The scheduling sampler (D-069 c): Linux `/proc`, else nothing.
mod sampler {
    #[cfg(not(target_os = "linux"))]
    use std::io::{self, Write};
    #[cfg(not(target_os = "linux"))]
    use std::time::Duration;

    #[cfg(target_os = "linux")]
    pub const DESCRIPTION: &str = "every 1 ms, /proc/self/task/<tid>/{stat,schedstat,wchan} of every registered thread; a sched row on a change of state, faults or wait channel, else every 50 ms";
    #[cfg(not(target_os = "linux"))]
    pub const DESCRIPTION: &str =
        "off: this host has no /proc (Linux only); no sched rows in this file";

    #[cfg(not(target_os = "linux"))]
    pub struct Sampler;

    #[cfg(not(target_os = "linux"))]
    impl Sampler {
        pub fn new() -> Sampler {
            Sampler
        }

        pub fn add(&mut self, _tid: u32) -> Option<u64> {
            None
        }

        pub fn sample(
            &mut self,
            _now: u64,
            _elapsed: Duration,
            _w: &mut impl Write,
        ) -> io::Result<u64> {
            Ok(0)
        }
    }

    #[cfg(target_os = "linux")]
    pub use linux::Sampler;

    #[cfg(target_os = "linux")]
    mod linux {
        use std::fs::File;
        use std::io::{self, Write};
        use std::os::unix::fs::FileExt;
        use std::time::Duration;

        use super::super::SCHED_ROW_EVERY;

        /// One sample of one thread.
        #[derive(Clone, Debug, Default, PartialEq, Eq)]
        pub struct TaskSample {
            pub state: u8,
            pub minflt: u64,
            pub majflt: u64,
            pub utime: u64,
            pub stime: u64,
            pub cpu_ns: u64,
            pub wait_ns: u64,
            pub slices: u64,
            pub wchan: String,
        }

        impl TaskSample {
            /// What makes a row now: anything but the times and slices.
            fn same_state(&self, o: &TaskSample) -> bool {
                self.state == o.state
                    && self.minflt == o.minflt
                    && self.majflt == o.majflt
                    && self.wchan == o.wchan
            }
        }

        struct Task {
            tid: u32,
            stat: File,
            schedstat: Option<File>,
            wchan: Option<File>,
            last: Option<TaskSample>,
            last_row_ns: u64,
            rows: u64,
        }

        #[derive(Default)]
        pub struct Sampler {
            tasks: Vec<Task>,
            buf: Vec<u8>,
        }

        /// `stat` after the `(comm)`: state, then fields 4.. of proc(5).
        pub fn parse_stat(s: &str, out: &mut TaskSample) -> bool {
            let Some(close) = s.rfind(')') else {
                return false;
            };
            let mut f = s[close + 1..].split_ascii_whitespace();
            let Some(state) = f.next().and_then(|x| x.bytes().next()) else {
                return false;
            };
            out.state = state;
            // After the state: ppid pgrp session tty_nr tpgid flags minflt
            // cminflt majflt cmajflt utime stime (fields 4 to 15).
            let rest: Vec<u64> = f.take(12).map(|x| x.parse().unwrap_or(0)).collect();
            if rest.len() < 12 {
                return false;
            }
            out.minflt = rest[6];
            out.majflt = rest[8];
            out.utime = rest[10];
            out.stime = rest[11];
            true
        }

        /// `schedstat`: on-CPU ns, runnable-waiting ns, slices.
        pub fn parse_schedstat(s: &str, out: &mut TaskSample) {
            let mut f = s.split_ascii_whitespace().map(|x| x.parse().unwrap_or(0));
            out.cpu_ns = f.next().unwrap_or(0);
            out.wait_ns = f.next().unwrap_or(0);
            out.slices = f.next().unwrap_or(0);
        }

        fn read_at(f: &File, buf: &mut Vec<u8>) -> io::Result<usize> {
            buf.resize(4096, 0);
            let n = f.read_at(buf, 0)?;
            buf.truncate(n);
            Ok(n)
        }

        impl Sampler {
            pub fn new() -> Sampler {
                Sampler::default()
            }

            /// Opens a newly registered thread's files. A task already held
            /// under this id belonged to a thread that has gone (the id was
            /// reused): it is dropped and its row count returned, so the
            /// writer ends that lifetime with a `gone` row (review S2).
            pub fn add(&mut self, tid: u32) -> Option<u64> {
                let old = self
                    .tasks
                    .iter()
                    .position(|t| t.tid == tid)
                    .map(|i| self.tasks.remove(i).rows);
                let dir = format!("/proc/self/task/{tid}");
                let Ok(stat) = File::open(format!("{dir}/stat")) else {
                    return old;
                };
                self.tasks.push(Task {
                    tid,
                    stat,
                    schedstat: File::open(format!("{dir}/schedstat")).ok(),
                    wchan: File::open(format!("{dir}/wchan")).ok(),
                    last: None,
                    last_row_ns: 0,
                    rows: 0,
                });
                old
            }

            /// Samples every task; returns the rows written. `now` stamps
            /// the rows; `elapsed` (the writer's own time) paces the 50 ms
            /// rule.
            pub fn sample(
                &mut self,
                now: u64,
                elapsed: Duration,
                w: &mut impl Write,
            ) -> io::Result<u64> {
                let mut rows = 0;
                let every = SCHED_ROW_EVERY.as_nanos() as u64;
                let el = elapsed.as_nanos() as u64;
                let buf = &mut self.buf;
                let mut gone = Vec::new();
                for (i, t) in self.tasks.iter_mut().enumerate() {
                    let mut s = TaskSample::default();
                    let ok = read_at(&t.stat, buf).is_ok_and(|n| n > 0)
                        && parse_stat(&String::from_utf8_lossy(buf), &mut s);
                    if !ok {
                        writeln!(w, "{now},{},gone,{},,,,,,,,,,,,", t.tid, t.rows)?;
                        gone.push(i);
                        continue;
                    }
                    if let Some(f) = &t.schedstat
                        && read_at(f, buf).is_ok()
                    {
                        parse_schedstat(&String::from_utf8_lossy(buf), &mut s);
                    }
                    if let Some(f) = &t.wchan
                        && read_at(f, buf).is_ok()
                    {
                        s.wchan = super::super::one_line(String::from_utf8_lossy(buf).trim());
                    }
                    let changed = t.last.as_ref().is_none_or(|l| !l.same_state(&s));
                    if changed || el.saturating_sub(t.last_row_ns) >= every {
                        writeln!(
                            w,
                            "{now},{},sched,{},,,{},{},{},{},{},{},{},{},{},",
                            t.tid,
                            t.rows,
                            char::from(s.state),
                            s.minflt,
                            s.majflt,
                            s.utime,
                            s.stime,
                            s.cpu_ns,
                            s.wait_ns,
                            s.slices,
                            s.wchan
                        )?;
                        t.rows += 1;
                        t.last_row_ns = el;
                        rows += 1;
                    }
                    t.last = Some(s);
                }
                for i in gone.into_iter().rev() {
                    self.tasks.remove(i);
                }
                Ok(rows)
            }
        }

        #[cfg(test)]
        mod tests {
            use super::*;
            use std::time::Duration;

            #[test]
            fn stat_and_schedstat_parse() {
                let mut s = TaskSample::default();
                let line = "1234 (qtdemux0:sink (x)) D 1 1 1 0 -1 4194368 77 0 3 0 120 45 0 0 20 0 9 0 100 0 0";
                assert!(parse_stat(line, &mut s));
                assert_eq!(
                    (s.state, s.minflt, s.majflt, s.utime, s.stime),
                    (b'D', 77, 3, 120, 45)
                );
                parse_schedstat("5000 700 42\n", &mut s);
                assert_eq!((s.cpu_ns, s.wait_ns, s.slices), (5000, 700, 42));
                assert!(!parse_stat("no paren", &mut s));
            }

            #[test]
            fn own_thread_is_sampled() {
                let tid = super::super::super::current_tid();
                assert!(tid > 0);
                let mut sm = Sampler::default();
                sm.add(tid);
                let mut out = Vec::new();
                let ms = Duration::from_millis;
                assert_eq!(sm.sample(1, ms(1), &mut out).unwrap(), 1);
                // The same state 1 ms later writes nothing (unless the
                // thread faulted in between), 50 ms later always a row.
                let _ = sm.sample(2, ms(2), &mut out).unwrap();
                assert_eq!(sm.sample(3, ms(52), &mut out).unwrap(), 1);
                let text = String::from_utf8(out).unwrap();
                assert!(text.contains(&format!(",{tid},sched,0,,,R,")), "{text}");
                // The id registered again (a new thread got it): the old
                // task goes, with its row count, and a new one starts.
                assert!(matches!(sm.add(tid), Some(n) if n >= 2));
                assert_eq!(sm.add(9_999_999), None);
            }
        }
    }
}

/// Test-only hooks into [`Trace::push`]: a callback before each
/// compare-exchange (to make another producer win the race, on demand), one
/// between claiming a slot and publishing it (to pause a producer there),
/// and the number of compare-exchanges each push made.
#[cfg(test)]
mod test_hooks {
    use std::cell::Cell;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};

    type BeforeCas = Box<dyn FnMut(&super::Trace) + Send>;
    type AfterClaim = Box<dyn FnMut() + Send>;

    #[derive(Default)]
    pub struct Hooks {
        pub before_cas: Mutex<Option<BeforeCas>>,
        pub after_claim: Mutex<Option<AfterClaim>>,
        /// Compare-exchanges of the last push to finish (the outer one when
        /// a hook pushed from inside it), the most of any push, and pushes.
        pub last_cas: AtomicU32,
        pub max_cas: AtomicU32,
        pub pushes: AtomicU64,
    }

    thread_local! {
        static CAS_THIS_PUSH: Cell<u32> = const { Cell::new(0) };
    }

    /// The hooks' own locks, held (the never-waits test).
    pub struct Held<'a>(
        #[allow(dead_code)] std::sync::MutexGuard<'a, Option<BeforeCas>>,
        #[allow(dead_code)] std::sync::MutexGuard<'a, Option<AfterClaim>>,
    );

    impl Hooks {
        pub fn hold(&self) -> Held<'_> {
            Held(
                self.before_cas.lock().unwrap_or_else(|e| e.into_inner()),
                self.after_claim.lock().unwrap_or_else(|e| e.into_inner()),
            )
        }

        /// Runs the hook taken out of its slot, so a push from inside it
        /// (another producer winning the race) does not run it again.
        pub fn before_cas(&self, t: &super::Trace) {
            // try_lock: the hooks never make a push wait either.
            let hook = self.before_cas.try_lock().ok().and_then(|mut g| g.take());
            if let Some(mut h) = hook {
                let saved = CAS_THIS_PUSH.with(|c| c.replace(0));
                h(t);
                CAS_THIS_PUSH.with(|c| c.set(saved));
                if let Ok(mut g) = self.before_cas.try_lock() {
                    *g = Some(h);
                }
            }
        }

        pub fn count_cas(&self) {
            CAS_THIS_PUSH.with(|c| c.set(c.get() + 1));
        }

        pub fn end_push(&self) {
            let n = CAS_THIS_PUSH.with(|c| c.replace(0));
            self.last_cas.store(n, Ordering::Relaxed);
            self.max_cas.fetch_max(n, Ordering::Relaxed);
            self.pushes.fetch_add(1, Ordering::Relaxed);
        }

        pub fn after_claim(&self) {
            let hook = self.after_claim.try_lock().ok().and_then(|mut g| g.take());
            if let Some(mut h) = hook {
                h();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::atomic::AtomicU64;

    static TICK: AtomicU64 = AtomicU64::new(0);
    fn tick() -> u64 {
        TICK.fetch_add(1, Ordering::Relaxed)
    }

    /// `b` is a function of `a`, so a record mixed from two pushes shows.
    fn check_of(a: u64) -> u64 {
        a.wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ 0x5555
    }

    #[test]
    fn records_come_out_in_order_with_their_fields() {
        let t = Trace::new(8, tick);
        assert_eq!(t.capacity(), 8);
        let tid = t.register_current_thread("test");
        t.record(TraceStage::Read, 10, 20);
        t.record(TraceStage::Read, 11, 21);
        t.record(TraceStage::Pull, 5, pull::TIMEOUT);
        let mut out = Vec::new();
        assert_eq!(t.drain(&mut out), 3);
        assert_eq!(
            out.iter()
                .map(|r| (r.stage, r.seq, r.a, r.b, r.tid))
                .collect::<Vec<_>>(),
            vec![
                (TraceStage::Read, 0, 10, 20, tid),
                (TraceStage::Read, 1, 11, 21, tid),
                (TraceStage::Pull, 0, 5, pull::TIMEOUT, tid),
            ]
        );
        assert!(out[0].mono_ns < out[1].mono_ns);
        assert_eq!(t.drain(&mut out), 0);
    }

    #[test]
    fn a_full_queue_drops_and_counts_and_recovers() {
        let t = Trace::new(4, tick);
        for i in 0..10 {
            t.record(TraceStage::Conv, i, 0);
        }
        assert_eq!((t.recorded(), t.dropped()), (4, 6));
        let mut out = Vec::new();
        assert_eq!(t.drain(&mut out), 4);
        assert_eq!(
            out.iter().map(|r| r.a).collect::<Vec<_>>(),
            vec![0, 1, 2, 3]
        );
        // Wraps around: the slots are reusable.
        for i in 0..4 {
            t.record(TraceStage::Conv, 100 + i, 0);
        }
        out.clear();
        assert_eq!(t.drain(&mut out), 4);
        assert_eq!(out[3].a, 103);
        assert_eq!(t.dropped(), 6);
    }

    /// Eight producers race on a small queue while one consumer drains it:
    /// every record that went in comes out exactly once, whole, and in its
    /// producer's order; every other was counted as dropped. The queue
    /// laps hundreds of times, so lost compare-exchange races happen
    /// constantly.
    #[test]
    fn many_producers_never_corrupt_a_record() {
        const PRODUCERS: u64 = 8;
        const EACH: u64 = 50_000;
        let t = Trace::new(64, tick);
        let done = Arc::new(AtomicBool::new(false));
        let consumer = {
            let t = t.clone();
            let done = Arc::clone(&done);
            std::thread::spawn(move || {
                let mut all = Vec::new();
                loop {
                    let finished = done.load(Ordering::Acquire);
                    t.drain(&mut all);
                    if finished {
                        t.drain(&mut all);
                        return all;
                    }
                    std::hint::spin_loop();
                }
            })
        };
        let producers: Vec<_> = (0..PRODUCERS)
            .map(|p| {
                let t = t.clone();
                std::thread::spawn(move || {
                    let tid = t.register_current_thread("producer");
                    for i in 0..EACH {
                        let a = p << 32 | i;
                        t.record(TraceStage::Demux, a, check_of(a));
                    }
                    tid
                })
            })
            .collect();
        let tids: HashSet<u32> = producers.into_iter().map(|h| h.join().unwrap()).collect();
        done.store(true, Ordering::Release);
        let all = consumer.join().unwrap();
        assert_eq!(tids.len(), PRODUCERS as usize, "one id per thread");
        assert_eq!(
            all.len() as u64 + t.dropped(),
            PRODUCERS * EACH,
            "every record is either drained or counted as dropped"
        );
        assert_eq!(all.len() as u64, t.recorded());
        let h = &t.inner.hooks;
        assert_eq!(h.pushes.load(Ordering::Relaxed), PRODUCERS * EACH);
        let worst = h.max_cas.load(Ordering::Relaxed);
        assert!(
            worst <= MAX_PUSH_ATTEMPTS,
            "a push made {worst} compare-exchanges"
        );
        let mut seen = HashSet::new();
        let mut last: Vec<Option<u64>> = vec![None; PRODUCERS as usize];
        let mut tid_of: Vec<Option<u32>> = vec![None; PRODUCERS as usize];
        for r in &all {
            assert_eq!(r.b, check_of(r.a), "a torn record: {r:?}");
            assert_eq!(r.stage, TraceStage::Demux);
            assert!(seen.insert(r.a), "a record came out twice: {r:?}");
            let p = (r.a >> 32) as usize;
            let i = r.a & 0xFFFF_FFFF;
            assert!(last[p].is_none_or(|l| i > l), "out of order: {r:?}");
            last[p] = Some(i);
            assert_eq!(*tid_of[p].get_or_insert(r.tid), r.tid, "tid changed");
            assert!(tids.contains(&r.tid));
        }
        let seqs: HashSet<u64> = all.iter().map(|r| r.seq).collect();
        assert_eq!(seqs.len(), all.len(), "each record has its own stage count");
        eprintln!(
            "{} drained, {} dropped full, {} dropped contended of {}; most compare-exchanges in one push {worst}",
            all.len(),
            t.dropped_full(),
            t.dropped_contended(),
            PRODUCERS * EACH
        );
    }

    /// Review B1: another producer wins every race (the hook pushes a
    /// record of its own before each compare-exchange). The push gives up
    /// after exactly MAX_PUSH_ATTEMPTS compare-exchanges and counts its
    /// record as contended; the winners' records are all there, whole.
    #[test]
    fn a_push_that_always_loses_gives_up_after_the_bound() {
        let t = Trace::new(64, tick);
        let mut n = 0u64;
        *t.inner.hooks.before_cas.lock().unwrap() = Some(Box::new(move |t: &Trace| {
            t.record(TraceStage::Read, 1000 + n, 7);
            n += 1;
        }));
        t.record(TraceStage::Demux, 1, 2);
        let h = &t.inner.hooks;
        assert_eq!(h.last_cas.load(Ordering::Relaxed), MAX_PUSH_ATTEMPTS);
        assert_eq!(h.max_cas.load(Ordering::Relaxed), MAX_PUSH_ATTEMPTS);
        assert_eq!(
            h.pushes.load(Ordering::Relaxed),
            1 + u64::from(MAX_PUSH_ATTEMPTS)
        );
        assert_eq!((t.dropped_full(), t.dropped_contended()), (0, 1));
        let mut out = Vec::new();
        t.drain(&mut out);
        assert_eq!(out.len(), MAX_PUSH_ATTEMPTS as usize);
        assert!(out.iter().all(|r| r.stage == TraceStage::Read && r.b == 7));
        assert_eq!(
            out.iter().map(|r| r.a).collect::<Vec<_>>(),
            (1000..1000 + u64::from(MAX_PUSH_ATTEMPTS)).collect::<Vec<_>>()
        );
    }

    /// Two lost races, then a win: three compare-exchanges, the record
    /// after the two winners'.
    #[test]
    fn a_push_that_loses_twice_succeeds_on_the_third() {
        let t = Trace::new(64, tick);
        let mut left = 2;
        *t.inner.hooks.before_cas.lock().unwrap() = Some(Box::new(move |t: &Trace| {
            if left > 0 {
                left -= 1;
                t.record(TraceStage::Read, left, 0);
            }
        }));
        t.record(TraceStage::Demux, 42, 0);
        assert_eq!(t.inner.hooks.last_cas.load(Ordering::Relaxed), 3);
        assert_eq!(t.dropped(), 0);
        let mut out = Vec::new();
        t.drain(&mut out);
        assert_eq!(
            out.iter().map(|r| (r.stage, r.a)).collect::<Vec<_>>(),
            vec![
                (TraceStage::Read, 1),
                (TraceStage::Read, 0),
                (TraceStage::Demux, 42)
            ]
        );
    }

    /// A producer paused after it claimed a slot and before it published
    /// it: a later producer's record is published, but the drain stops at
    /// the unpublished slot (it never reads a partial record and never
    /// skips it), and once the paused producer publishes, both come out,
    /// in order, whole.
    #[test]
    fn a_producer_paused_before_publishing_holds_the_drain_and_recovers() {
        use std::sync::mpsc;
        let t = Trace::new(8, tick);
        let (claimed_tx, claimed_rx) = mpsc::channel::<()>();
        let (go_tx, go_rx) = mpsc::channel::<()>();
        *t.inner.hooks.after_claim.lock().unwrap() = Some(Box::new(move || {
            let _ = claimed_tx.send(());
            let _ = go_rx.recv();
        }));
        let p = {
            let t = t.clone();
            std::thread::spawn(move || t.record(TraceStage::Read, 11, check_of(11)))
        };
        claimed_rx.recv().unwrap();
        t.record(TraceStage::Conv, 22, check_of(22));
        let mut out = Vec::new();
        assert_eq!(t.drain(&mut out), 0, "nothing past the unpublished slot");
        assert_eq!(t.drain(&mut out), 0);
        go_tx.send(()).unwrap();
        p.join().unwrap();
        assert_eq!(t.drain(&mut out), 2);
        assert_eq!(
            out.iter().map(|r| (r.stage, r.a, r.b)).collect::<Vec<_>>(),
            vec![
                (TraceStage::Read, 11, check_of(11)),
                (TraceStage::Conv, 22, check_of(22))
            ]
        );
        assert_eq!(t.dropped(), 0);
    }

    /// Review S1: a core killed mid-write leaves the file without a final
    /// newline. The next run's header must still start a line of its own,
    /// and the torn row must stay as it was (nothing truncated).
    #[test]
    fn a_run_appended_after_a_torn_row_starts_on_its_own_line() {
        let dir = std::env::temp_dir().join(format!("notele-trace-torn-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.csv");
        let torn = format!(
            "# notele input trace (D-069); pid 1\n{CSV_HEADER}\n10,1,read,0,0,5,,,,,,,,,,\n11,1,dem"
        );
        std::fs::write(&path, &torn).unwrap();
        Trace::new(16, tick)
            .start_writer(&path)
            .unwrap()
            .finish()
            .unwrap();
        let s = std::fs::read_to_string(&path).unwrap();
        assert!(s.starts_with(&torn), "the old run is kept as it was");
        assert!(
            s[torn.len()..].starts_with("\n# notele input trace (D-069); pid "),
            "{:?}",
            &s[torn.len()..torn.len().min(s.len()) + 40.min(s.len() - torn.len())]
        );
        // A file that already ends in a newline gets no extra line.
        let before = s.len();
        Trace::new(16, tick)
            .start_writer(&path)
            .unwrap()
            .finish()
            .unwrap();
        let s2 = std::fs::read_to_string(&path).unwrap();
        assert!(s2[before..].starts_with("# notele input trace (D-069); pid "));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Review S2: a new thread that got a kernel id another (gone) thread
    /// had registers as a lifetime of its own; the same thread registering
    /// again does not.
    #[test]
    fn a_reused_kernel_id_is_a_new_lifetime() {
        let t = Trace::new(8, tick);
        t.claim_thread(5, 1001);
        t.claim_thread(5, 1001);
        t.claim_thread(5, 1002);
        let th = t.threads();
        assert_eq!(
            th.iter().map(|x| (x.tid, x.serial)).collect::<Vec<_>>(),
            vec![(5, 1001), (5, 1002)]
        );
    }

    /// Amendment (a): a record from a thread the trace has never seen (a
    /// GStreamer streaming thread's first buffer, which registers it) and
    /// every record after it complete while another thread holds every lock
    /// the trace module has. Nothing on the record path waits.
    #[test]
    fn a_record_never_waits_for_a_lock_the_trace_holds() {
        use std::sync::mpsc;
        let t = Trace::new(64, tick);
        let held = t.hold_every_lock_for_test();
        let (tx, rx) = mpsc::channel();
        let tc = t.clone();
        let h = std::thread::spawn(move || {
            tc.record(TraceStage::Demux, 1, 2);
            tc.record(TraceStage::Demux, 3, 4);
            let _ = tx.send(());
        });
        let done = rx.recv_timeout(Duration::from_secs(2)).is_ok();
        drop(held);
        h.join().unwrap();
        assert!(done, "a record waited on a trace lock");
        let mut out = Vec::new();
        t.drain(&mut out);
        assert_eq!(out.len(), 2);
    }

    /// The trace's rows of `point`, as CSV fields.
    fn rows_of<'a>(text: &'a str, point: &str) -> Vec<Vec<&'a str>> {
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .map(|l| l.split(',').collect::<Vec<_>>())
            .filter(|c| c.len() == 16 && c[2] == point)
            .collect()
    }

    /// Amendment (b): records carry their stream slot and count per stage
    /// and slot; eight slots are given, a ninth stream is not traced and
    /// the file says so; slots are named and their ids written by the
    /// writer, and a stream that appears after the selection (and a stream
    /// selected by its pads because it has no id) is written as well.
    #[test]
    fn streams_are_tagged_named_and_selected() {
        let dir = std::env::temp_dir().join(format!("notele-trace-streams-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.csv");
        let _ = std::fs::remove_file(&path);
        let t = Trace::new(256, tick);
        let w = t.start_writer(&path).unwrap();
        let slots: Vec<Option<u8>> = (0..9)
            .map(|k| {
                let id = format!("stream-{k}");
                t.stream_slot(format!("pad{k}"), Some(Box::new(move || Some(id.clone()))))
            })
            .collect();
        assert_eq!(slots[..8], (0..8).map(Some).collect::<Vec<_>>()[..]);
        assert_eq!(slots[8], None, "a ninth stream is not traced");
        t.record_stream(TraceStage::Demux, 0, 10, 1);
        t.record_stream(TraceStage::Demux, 1, 20, 1);
        t.record_stream(TraceStage::Demux, 0, 11, 1);
        t.record_stream(TraceStage::DecOut, STREAM_DECODEBIN_OUT, 10, 1);
        t.record(TraceStage::Conv, 10, 1);
        t.stream_stage(0, TraceStage::Demux, "pad0");
        t.stream_stage(1, TraceStage::DecIn, "pad1");
        t.stream_stage(1, TraceStage::DecOut, "pad1");
        t.stream_stage(STREAM_DECODEBIN_OUT, TraceStage::DecOut, "decodebin output");
        t.select(Selected::Id("stream-0".into()), Some(false));
        t.select(Selected::Slots(vec![3]), Some(true));
        t.select(
            Selected::Unknown("no id, no traced pad upstream".into()),
            None,
        );
        w.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let demux = rows_of(&text, "demux");
        assert_eq!(
            demux
                .iter()
                .map(|c| (c[15], c[3], c[4]))
                .collect::<Vec<_>>(),
            vec![("0", "0", "10"), ("1", "0", "20"), ("0", "1", "11")],
            "seq counts per stream"
        );
        assert_eq!(rows_of(&text, "dec_out")[0][15], "8");
        assert_eq!(rows_of(&text, "conv")[0][15], "");
        let named: Vec<_> = rows_of(&text, "stream")
            .iter()
            .map(|c| (c[15].to_owned(), c[14].to_owned()))
            .collect();
        assert_eq!(
            named.len(),
            9,
            "eight slots and decodebin's output: {named:?}"
        );
        assert!(named.contains(&("0".into(), "pad0".into())));
        let ids = rows_of(&text, "stream_id");
        assert!(ids.iter().any(|c| c[15] == "0" && c[14] == "stream-0"));
        let sel = rows_of(&text, "selected");
        assert_eq!(
            sel.iter()
                .map(|c| (c[4], c[5], c[14], c[15]))
                .collect::<Vec<_>>(),
            vec![
                ("0", "0", "stream-0", ""),
                ("1", "1", "ancestry", "3"),
                ("2", "", "no id_ no traced pad upstream", "")
            ]
        );
        // Amendment 2 (b): each slot's stages, the last row per slot.
        let mut stages = std::collections::BTreeMap::new();
        for c in rows_of(&text, "slot") {
            stages.insert(c[15].to_owned(), c[14].to_owned());
        }
        assert_eq!(stages.get("0").map(String::as_str), Some("demux"));
        assert_eq!(stages.get("1").map(String::as_str), Some("dec_in+dec_out"));
        assert_eq!(
            stages.get("2").map(String::as_str),
            Some(""),
            "a slot without probes says so"
        );
        assert_eq!(stages.get("8").map(String::as_str), Some("dec_out"));
        assert!(
            text.contains("# stream pad8 not traced: all 8 stream slots are in use"),
            "{text}"
        );
        assert!(text.contains("# stream (last column)"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Fifth amendment (b): a stage with one stream declares its probe, a
    /// refused one as such (`probe` rows: text the stage, a = 1 attached,
    /// 0 refused; the stream column empty), before or after the writer
    /// starts. GStreamer cannot be made to refuse a buffer probe here (it
    /// returns no id only for an idle probe that ran at once), so the
    /// refusal is declared directly: this tests the row and its writer,
    /// `file::add_trace_probe` passes its `add_probe` result to it.
    #[test]
    fn one_stream_probes_are_declared_attached_or_refused() {
        let dir = std::env::temp_dir().join(format!("notele-trace-probes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("p.csv");
        let _ = std::fs::remove_file(&path);
        let t = Trace::new(256, tick);
        t.declare_probe(TraceStage::Read, true);
        let w = t.start_writer(&path).unwrap();
        t.declare_probe(TraceStage::Conv, false);
        t.declare_probe(TraceStage::Pull, true);
        w.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        assert_eq!(
            rows_of(&text, "probe")
                .iter()
                .map(|c| (c[14], c[4], c[15]))
                .collect::<Vec<_>>(),
            vec![("read", "1", ""), ("conv", "0", ""), ("pull", "1", "")],
            "{text}"
        );
        assert!(text.contains("probe rows declare a stage with one stream"));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A stream that appears after the selection (a late pad) gets its slot,
    /// its stream row and its id row after the selected row, so the report
    /// can still match it to the selected stream id.
    #[test]
    fn a_stream_that_appears_after_the_selection_is_named() {
        let dir = std::env::temp_dir().join(format!("notele-trace-late-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("l.csv");
        let _ = std::fs::remove_file(&path);
        let t = Trace::new(64, tick);
        let w = t.start_writer(&path).unwrap();
        t.select(Selected::Id("video-1".into()), Some(false));
        std::thread::sleep(Duration::from_millis(250));
        let late = t.stream_slot(
            "qtdemux0:video_1".into(),
            Some(Box::new(|| Some("video-1".into()))),
        );
        assert_eq!(late, Some(0));
        t.record_stream(TraceStage::Demux, 0, 5, 1);
        w.finish().unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let order: Vec<&str> = text
            .lines()
            .filter_map(|l| l.split(',').nth(2))
            .filter(|p| ["selected", "stream", "stream_id", "demux"].contains(p))
            .collect();
        assert_eq!(
            order,
            vec!["selected", "stream", "stream_id", "demux"],
            "{text}"
        );
        assert!(rows_of(&text, "stream_id")[0][14] == "video-1");
        assert!(
            rows_of(&text, "slot").iter().any(|c| c[15] == "0"),
            "the late slot's stage row"
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn a_thread_registers_once_per_trace() {
        let t = Trace::new(8, tick);
        let a = t.register_current_thread("one");
        let b = t.register_current_thread("two");
        assert_eq!(a, b);
        assert_eq!(t.threads().len(), 1);
        assert_eq!(t.threads()[0].name, "one");
        let u = Trace::new(8, tick);
        assert_ne!(t, u);
        assert_eq!(u.register_current_thread("other"), a);
        // Back on the first trace: the cache says another trace, so the
        // thread registers again, without a second entry.
        t.record(TraceStage::Read, 0, 0);
        assert_eq!(t.threads().len(), 1);
    }

    #[test]
    fn the_writer_writes_header_records_and_footer() {
        let dir = std::env::temp_dir().join(format!("notele-trace-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.csv");
        let _ = std::fs::remove_file(&path);
        let t = Trace::new(1024, tick);
        t.note("probe read on filesrc0:src");
        // The writer paces itself on its own clock, whatever stamps the
        // records (here a counter).
        let w = t.start_writer(&path).unwrap();
        t.register_current_thread("main");
        t.record(TraceStage::Read, 0, 4096);
        t.record(TraceStage::Demux, u64::MAX, 5);
        // The first drain comes within 100 ms: the file has the rows before
        // the writer ends (what a SIGKILL leaves).
        let t0 = std::time::Instant::now();
        loop {
            let s = std::fs::read_to_string(&path).unwrap();
            if s.contains(",demux,") {
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(2), "{s}");
            std::thread::sleep(Duration::from_millis(10));
        }
        t.note("a later note");
        let stats = w.finish().unwrap();
        assert_eq!((stats.records, stats.dropped, stats.threads), (2, 0, 1));
        let s = std::fs::read_to_string(&path).unwrap();
        let lines: Vec<&str> = s.lines().collect();
        assert!(lines[0].starts_with("# notele input trace"));
        assert!(s.contains("# probe read on filesrc0:src\n"));
        assert!(s.contains("# a later note\n"));
        assert!(s.contains(&format!("\n{CSV_HEADER}\n")));
        assert!(s.contains(",read,0,0,4096,,,,,,,,,,\n"), "{s}");
        assert!(s.contains(",demux,0,,5,,,,,,,,,,\n"), "{s}");
        assert!(s.contains(",thread,0,,,,,,,,,,,main,\n"), "{s}");
        assert!(
            lines
                .last()
                .unwrap()
                .starts_with("# end: 2 records, 0 dropped")
        );
        for l in lines.iter().filter(|l| !l.starts_with('#')) {
            assert_eq!(l.split(',').count(), 16, "{l}");
        }
        if cfg!(target_os = "linux") {
            assert!(s.contains(",sched,0,,,"), "{s}");
        } else {
            assert!(s.contains("# sampler: off"));
            assert!(!s.contains(",sched,"));
        }
        // A second run on the same path (a restarted core) appends its own
        // header and rows; the first run's rows stay.
        let t2 = Trace::new(16, tick);
        t2.start_writer(&path).unwrap().finish().unwrap();
        let s2 = std::fs::read_to_string(&path).unwrap();
        assert!(s2.starts_with(&s), "the first run is kept");
        assert_eq!(s2.matches("# notele input trace (D-069); pid ").count(), 2);
        assert_eq!(s2.matches(&format!("\n{CSV_HEADER}\n")).count(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
