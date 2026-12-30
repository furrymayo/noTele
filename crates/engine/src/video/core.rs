//! The video core (SPEC §3.2, §5, §13; brief §2): capture, the delay line,
//! the mixer and the output clock.
//!
//! RealTime mode runs three real-time threads over one [`HostClock`]:
//!
//! - `notele-cap` sleeps to the end of each frame period, captures frame `n`,
//!   stamps `captured_at` and publishes it to the frame ring (D-035);
//! - `notele-mix` reads frame `N` back from the ring, waits for its layer
//!   until the layer deadline (20 ms after capture) and mixes it into one of
//!   [`OUT_BUFFERS`] output buffers, each claimed FREE -> MIX -> FREE while
//!   it is written; a missing or late layer means a clean frame;
//! - `notele-out` wakes on every tick `k`, presents frame `N = k - D`
//!   (`D = L - lead`) from the mixed buffer if it is ready (claimed FREE ->
//!   OUT -> FREE while it is read), else clean from the delay line, else
//!   black. It never waits for the mix thread or a layer (brief §2.2),
//!   beats the status block and pushes one [`FrameRecord`] per tick.
//!
//! Offline mode runs capture, mix (waiting for the layer as long as the
//! configuration allows) and present for every frame on the calling thread.
//! It has no output clock, so it records no timing verdicts: the `MIX_LATE`
//! and `PRESENT_LATE` flags and counters stay zero (SPEC §3.5).
//!
//! Allocation happens in [`VideoCore::start`] only. On an RT thread after
//! its loop starts there is no allocation, no lock, no I/O and no logging
//! (SPEC §3.4): records and log lines go through lock-free queues to the
//! `notele-log` thread. The mix and output threads read the delay line
//! through their own read-only mappings of the frame ring
//! ([`FrameRingReader`]), because the writer is owned by the capture thread.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use notele_core::geometry::ImageSize;
use notele_core::time::{FrameId, FrameRate, MAX_LATENCY_FRAMES, MonoNs, RunId};
use notele_core::video::PixelLayout;
use notele_io::sim::{Scripted, SimInput, SimSpec};
use notele_io::trace::{Trace, TraceWriter};
use notele_io::{FrameBuf as IoFrame, FrameBufMut, IoError, SignalStatus, Tick, VideoInput};
use notele_ipc::frame_ring::{FRAME_RING_SLOTS, FrameBuf as RingBuf, HOUSE_ANC_CAPACITY};
use notele_ipc::status::STATUS_COUNTERS;
use notele_ipc::{
    FrameMeta, FrameRingReader, FrameRingSpec, FrameRingWriter, InputSignal, LayerRingOwner,
    LayerRingSpec, ProcessRole, ReadMiss, ShmNames, StatusWriter, now,
};

use super::avcodec::{self, AncBuf};
use super::clock::{HostClock, SPIN_NS, layer_deadline, sleep_until};
use super::config::{Config, ConfigError, InputKind, LayerSource, Mode, OutputKind, RtPolicy};
use super::events::{
    FrameQueue, FrameRecord, LogQueue, MixNoteValues, MixTable, WordBuf, flags, layer_result,
    signal,
};
use super::layer::{self, MaskRef, TILE_BYTES, TILE_WORDS, TileSet};
use super::mix::{mix_planar16, mix_v210};
use super::report::{RunSummary, SummaryInputs};
use super::rt::{self, RtSetup};
use super::sink::{CheckSink, CheckSpec, NullSink, Sink, SinkReport};
use super::testrender;
use notele_ipc::rtmon::{
    Fault, FaultCell, MonitorConfig, OwnSpec, Policy, RtMonitor, RtReport, RtSlots, RtSys,
};

/// Output buffers between the mix and output threads.
///
/// Capacity rule. While the output presents frame `n - handoff` at tick `n`,
/// the mixer works on some frame `m` with `n - handoff < m <= n + 1`: it
/// skips every frame whose tick has passed, and capture can be one frame
/// ahead of the output's tick. Frame `f` uses buffer `f % OUT_BUFFERS`, so
/// the two threads touch different buffers for every legal configuration
/// iff `OUT_BUFFERS > handoff + 1`, that is `OUT_BUFFERS >=
/// MAX_HANDOFF_TICKS + 2`. Eight buffers cost 8 pictures (about 8.3 MB each
/// at 1080p Planar16), accepted in review round 4 of card M4-02.
pub const OUT_BUFFERS: usize = 8;
/// The largest `Config::handoff_ticks()` (`latency_frames - lead_frames`) a
/// valid configuration can have: `latency_frames` is at most
/// `MAX_LATENCY_FRAMES` (5, `config.rs` checks `3..=5`) and `lead_frames`
/// at least 0, so 5.
pub const MAX_HANDOFF_TICKS: u64 = MAX_LATENCY_FRAMES as u64;
const _: () = assert!(
    OUT_BUFFERS >= MAX_HANDOFF_TICKS as usize + 2,
    "OUT_BUFFERS must exceed the largest handoff by two: the mixer and the output never share a buffer"
);
/// Most interleaved audio samples per frame (801 x 16).
pub const AUDIO_SAMPLES_MAX: usize = 801 * 16;
/// Lead-in before tick 0 so every thread is running when the clock starts.
pub const START_DELAY_NS: u64 = 50_000_000;
/// The core's own real-time threads, in the RT monitor's slot order
/// (D-075).
const RT_THREADS: [&str; 3] = ["notele-cap", "notele-mix", "notele-out"];
/// What the `SIGXCPU` handler writes (D-075; the stable prefix the crash
/// harness reads).
const XCPU_LINE: &[u8] =
    b"notele-video: rt: SIGXCPU: a real-time thread ran 100 ms without blocking \
(soft RLIMIT_RTTIME); at 200 ms the kernel kills the core\n";
/// Per-frame records the logger can be behind before records are dropped.
pub const FRAME_QUEUE_LEN: usize = 4096;
/// Log lines the logger can be behind.
pub const LOG_QUEUE_LEN: usize = 1024;
/// How long `wait()` gives a file output to finish.
pub const FINISH_TIMEOUT: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_micros(200);
/// Log queue of the capture thread (and the Offline loop).
pub const LOG_CAP: usize = 0;
/// Log queue of the mix thread.
pub const LOG_MIX: usize = 1;
/// Log queue of the output thread.
pub const LOG_OUT: usize = 2;

/// Counter indices of the status block and the summary (DESIGN §8). All 16
/// slots of the status block are taken; the output-buffer claim counts live
/// in `Shared` and the summary instead.
pub mod counter {
    pub const FRAMES_CAPTURED: usize = 0;
    pub const FRAMES_OUTPUT: usize = 1;
    pub const INPUT_DROPPED: usize = 2;
    /// Frames published as no-signal: the input said so, or `capture`
    /// failed (disconnected, unsupported format, device error; the
    /// `CAPTURE_ERROR` log line names the kind).
    pub const INPUT_NO_SIGNAL: usize = 3;
    pub const INPUT_WRONG_FORMAT: usize = 4;
    pub const LAYER_USED: usize = 5;
    pub const LAYER_MISSED: usize = 6;
    pub const MIX_LATE: usize = 7;
    pub const PRESENT_LATE: usize = 8;
    pub const DEVICE_SLIPPED: usize = 9;
    pub const LAYER_TORN: usize = 10;
    pub const LOG_DROPPED: usize = 11;
    pub const CONTROL_REFUSED: usize = 12;
    pub const INPUT_TIMEOUTS: usize = 13;
    pub const RING_MISS: usize = 14;
    /// The sink's `present` returned an error (capture errors are not
    /// counted here: see `INPUT_NO_SIGNAL`).
    pub const OUTPUT_ERRORS: usize = 15;

    pub const NAMES: [&str; 16] = [
        "frames_captured",
        "frames_output",
        "input_dropped",
        "input_no_signal",
        "input_wrong_format",
        "layer_used",
        "layer_missed",
        "mix_late",
        "present_late",
        "device_slipped",
        "layer_torn",
        "log_dropped",
        "control_refused",
        "input_timeouts",
        "ring_miss",
        "output_errors",
    ];
}

/// State codes of the status block.
pub mod state {
    pub const STARTING: u64 = 1;
    pub const RUNNING: u64 = 2;
    pub const DRAINING: u64 = 3;
    pub const STOPPED: u64 = 4;
    pub const FAILED: u64 = 5;

    pub fn name(code: u64) -> &'static str {
        match code {
            STARTING => "starting",
            RUNNING => "running",
            DRAINING => "draining",
            STOPPED => "stopped",
            FAILED => "failed",
            _ => "unknown",
        }
    }
}

/// Log-line codes pushed by the RT threads (code + 3 arguments), formatted
/// by the logger thread.
pub mod log_code {
    pub const CAPTURE_ERROR: u64 = 1;
    pub const MIX_BUFFER_BUSY: u64 = 2;
    pub const PRESENT_ERROR: u64 = 3;
    pub const CONTROL_REFUSED: u64 = 4;
    pub const RING_MISS: u64 = 5;
    pub const MIX_SKIPPED_LATE: u64 = 6;
    pub const CONTROL_CLIENT_LIMIT: u64 = 7;
    /// The output found its buffer ready but claimed by the mixer: a clean
    /// frame went out (structurally impossible with the `OUT_BUFFERS`
    /// capacity rule; counted in the summary so it can never pass silently).
    pub const OUT_BUFFER_CLAIMED: u64 = 8;
    /// Ancillary packets of a frame were dropped (D-041 a): `a` = frame,
    /// `b` = packets the input refused past the pool, `c` = packets the
    /// ring payload could not hold. Logged on the first such frame after a
    /// clean one (the alarm edge); every packet is counted in
    /// `anc_dropped` (summary and status payload).
    pub const ANC_DROPPED: u64 = 9;

    pub fn format(rec: [u64; 4]) -> String {
        let [code, a, b, c] = rec;
        match code {
            CAPTURE_ERROR => format!("capture error on frame {a} (kind {b}); published no-signal"),
            MIX_BUFFER_BUSY => format!("frame {a}: output buffer {b} busy, frame not mixed"),
            OUT_BUFFER_CLAIMED => {
                format!("tick {a}: frame {b} buffer claimed by the mixer, clean frame")
            }
            ANC_DROPPED => format!(
                "ALARM ancillary data dropped on frame {a}: {b} packets past the {}-packet pool, {c} past the ring payload; counted in anc_dropped",
                super::avcodec::ANC_MAX_PACKETS
            ),
            PRESENT_ERROR => format!("tick {a} (frame {b}): the output refused the frame"),
            CONTROL_REFUSED => format!(
                "control client not reading its replies: {a} queued, connection closed (client {b})"
            ),
            RING_MISS => format!("tick {a}: frame {b} not in the ring (miss {c}); black"),
            MIX_SKIPPED_LATE => {
                format!("frames {a}..{b} skipped by the mix thread: output at tick {c}")
            }
            CONTROL_CLIENT_LIMIT => format!("control: a {a}th client was refused"),
            _ => format!("log code {code} ({a}, {b}, {c})"),
        }
    }
}

/// The video core's status-block payload (SPEC §13.3, D-041 c): counts
/// that do not fit the 16 heartbeat counters, written by the output thread
/// when one changes. Little-endian: magic `b"NVX1"`, then one u64 per
/// [`status_payload::NAMES`] entry, in order. A reader that finds another
/// magic ignores the payload.
pub mod status_payload {
    /// Identifies this layout.
    pub const MAGIC: [u8; 4] = *b"NVX1";
    pub const NAMES: [&str; 3] = ["anc_dropped", "mix_buffer_busy", "out_buffer_claimed"];
    /// Encoded length.
    pub const LEN: usize = 4 + 8 * NAMES.len();

    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Extra {
        /// Ancillary packets dropped (A12): past the capture pool, past
        /// the ring payload, or past the output's decode pool.
        pub anc_dropped: u64,
        pub mix_buffer_busy: u64,
        pub out_buffer_claimed: u64,
    }

    /// Fixed-size encode on the stack: nothing allocates.
    pub fn encode(e: &Extra) -> [u8; LEN] {
        let mut b = [0u8; LEN];
        b[..4].copy_from_slice(&MAGIC);
        for (i, v) in [e.anc_dropped, e.mix_buffer_busy, e.out_buffer_claimed]
            .into_iter()
            .enumerate()
        {
            b[4 + 8 * i..12 + 8 * i].copy_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// `None` for another layout or a short payload.
    pub fn decode(b: &[u8]) -> Option<Extra> {
        if b.len() < LEN || b[..4] != MAGIC {
            return None;
        }
        let v = |i: usize| {
            let mut w = [0u8; 8];
            w.copy_from_slice(&b[4 + 8 * i..12 + 8 * i]);
            u64::from_le_bytes(w)
        };
        Some(Extra {
            anc_dropped: v(0),
            mix_buffer_busy: v(1),
            out_buffer_claimed: v(2),
        })
    }
}

/// Why a run could not start or finish.
#[derive(Debug)]
pub enum CoreError {
    Config(ConfigError),
    Io(IoError),
    Ipc(notele_ipc::Error),
    /// A thread could not be spawned or joined.
    Thread(String),
    /// `rt.require = true` and a setting was refused.
    RtRefused {
        thread: &'static str,
        setup: String,
    },
    /// Offline mode: no layer arrived for `frame` within `offline_wait_ms`.
    OfflineLayerTimeout {
        frame: u64,
    },
    /// A combination this build cannot run.
    Unsupported(String),
}

impl fmt::Display for CoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CoreError::Config(e) => write!(f, "configuration: {e}"),
            CoreError::Io(e) => write!(f, "i/o: {e}"),
            CoreError::Ipc(e) => write!(f, "ipc: {e}"),
            CoreError::Thread(s) => write!(f, "thread: {s}"),
            CoreError::RtRefused { thread, setup } => {
                write!(
                    f,
                    "{thread}: real-time setup refused ({setup}) and rt.require is set"
                )
            }
            CoreError::OfflineLayerTimeout { frame } => {
                write!(
                    f,
                    "offline: no layer for frame {frame} within layers.offline_wait_ms"
                )
            }
            CoreError::Unsupported(s) => write!(f, "{s}"),
        }
    }
}

impl std::error::Error for CoreError {}

impl From<ConfigError> for CoreError {
    fn from(e: ConfigError) -> CoreError {
        CoreError::Config(e)
    }
}

impl From<IoError> for CoreError {
    fn from(e: IoError) -> CoreError {
        CoreError::Io(e)
    }
}

impl From<notele_ipc::Error> for CoreError {
    fn from(e: notele_ipc::Error) -> CoreError {
        CoreError::Ipc(e)
    }
}

/// The input and output of one run, so tests can inject their own.
pub struct CoreIo {
    pub input: Box<dyn VideoInput>,
    pub sink: Sink,
    /// The live input's source control (card M4-07), when the input has
    /// one: the control socket's `LIST_SOURCES` and `SELECT_SOURCE` go here.
    pub source: Option<Arc<dyn SourceControl>>,
    /// The input trace (D-069), when `[input] trace` is set.
    pub trace: Option<InputTrace>,
}

/// A run's input trace (D-069 a): the queue the input's probes and the
/// capture thread record into, and the running `notele-trace` writer.
/// The capture thread registers with it before it marks itself real-time,
/// so its records never allocate; [`VideoCore::wait`] finishes the file.
pub struct InputTrace {
    pub trace: Trace,
    pub writer: TraceWriter,
}

/// The input trace's clock: the core's own, so its rows line up with
/// `frames.csv`.
fn trace_clock() -> u64 {
    now().0
}

/// What the control side can do with a live input's source (SPEC §12.3):
/// list the senders discovery finds and select one by name or address.
/// Only the NDI input implements it; every other input answers
/// `NOT_AVAILABLE`.
pub trait SourceControl: Send + Sync {
    /// Discovery without waiting (it runs on the control thread, which also
    /// serves emergency clean): starts discovery if it is not running and
    /// returns the senders known now, as `(name, address)` (`host:port`, or
    /// empty), and how long discovery has been running.
    fn discover(&self) -> Result<(Vec<(String, String)>, Duration), IoError>;
    /// Selects `source` (a sender name or `ndi://host:port`); `None`
    /// closes the receiver and leaves the input on `NoSignal`.
    fn select(&self, source: Option<&str>) -> Result<(), IoError>;
    /// The selection as given and whether a receiver is running.
    fn selected(&self) -> (Option<String>, bool);
    /// Lines for the run report (what the input was, 8-bit or 10-bit, the
    /// last format seen).
    fn notes(&self) -> Vec<String>;
}

#[cfg(feature = "ndi")]
impl SourceControl for notele_io::ndi::live::SourceHandle {
    fn discover(&self) -> Result<(Vec<(String, String)>, Duration), IoError> {
        let (senders, had) = notele_io::ndi::live::SourceHandle::discover(self)?;
        Ok((
            senders.into_iter().map(|s| (s.name, s.address)).collect(),
            had,
        ))
    }

    fn select(&self, source: Option<&str>) -> Result<(), IoError> {
        let s = source.map(notele_io::ndi::SenderRef::parse).transpose()?;
        notele_io::ndi::live::SourceHandle::select(self, s)
    }

    fn selected(&self) -> (Option<String>, bool) {
        let s = self.status();
        (s.selected, s.receiving)
    }

    fn notes(&self) -> Vec<String> {
        notele_io::ndi::live::SourceHandle::notes(self)
    }
}

fn sim_spec(cfg: &Config) -> SimSpec {
    SimSpec {
        raster: cfg.input.raster,
        layout: cfg.input.layout,
        audio_channels: cfg.input.audio_channels,
        anc: cfg.input.anc,
        clock: now,
    }
}

/// Builds the input and sink the configuration names (a check sink with its
/// default `CHECK_COPIES` slots).
pub fn io_from_config(cfg: &Config) -> Result<CoreIo, CoreError> {
    io_with_check_copies(cfg, 0)
}

/// [`io_from_config`] with the check sink's copy slots set to `check_copies`
/// (`0` = the default). Tests size it to the whole run so a slow checker can
/// never leave a frame unchecked; the binary keeps the default.
pub fn io_with_check_copies(cfg: &Config, check_copies: usize) -> Result<CoreIo, CoreError> {
    cfg.validate("config")?;
    let mut source: Option<Arc<dyn SourceControl>> = None;
    // No `[input] trace`: no queue, probe or thread is made (D-069 a).
    let trace = cfg
        .input
        .trace
        .as_ref()
        .map(|_| Trace::new(notele_io::trace::DEFAULT_CAPACITY, trace_clock));
    let input: Box<dyn VideoInput> = match cfg.input.kind {
        InputKind::Sim => {
            let sim = SimInput::new(sim_spec(cfg))?;
            match &cfg.input.faults {
                Some(f) => Box::new(Scripted::new(sim, f.clone())),
                None => Box::new(sim),
            }
        }
        InputKind::File => file_input(cfg, trace.clone())?,
        InputKind::Ndi => {
            let (input, handle) = ndi_input(cfg, trace.clone())?;
            source = Some(handle);
            input
        }
    };
    let raster = input.format().raster;
    let layout = cfg.input.layout;
    let sink = match cfg.output.kind {
        OutputKind::Null => Sink::Null(NullSink::new(layout, raster, cfg.output.lead_frames)),
        OutputKind::Check => {
            if cfg.input.kind != InputKind::Sim {
                return Err(CoreError::Unsupported(
                    "output.kind = \"check\" needs input.kind = \"sim\" (the checker computes the expected frames)".into(),
                ));
            }
            Sink::Check(CheckSink::new(CheckSpec {
                sim: sim_spec(cfg),
                handoff_ticks: cfg.handoff_ticks(),
                mode: cfg.mode,
                faults: cfg.input.faults.clone(),
                test_render: cfg.layers.source == LayerSource::Test,
                lead_frames: cfg.output.lead_frames,
                hash_pictures: cfg.mode == Mode::Offline,
                copies: check_copies,
            })?)
        }
        OutputKind::File => file_sink(cfg, layout, raster)?,
        OutputKind::Ndi => ndi_sink(cfg, layout, raster)?,
    };
    let trace = match (trace, &cfg.input.trace) {
        (Some(t), Some(path)) => {
            t.note(format!(
                "video core channel {}, input {}, mode {:?}",
                cfg.channel.0,
                match cfg.input.kind {
                    InputKind::Sim => "sim",
                    InputKind::File => "file",
                    InputKind::Ndi => "ndi",
                },
                cfg.mode
            ));
            t.note("probe pull: the capture thread (notele-cap), one record per capture call");
            let writer = t.start_writer(path)?;
            Some(InputTrace { trace: t, writer })
        }
        _ => None,
    };
    Ok(CoreIo {
        input,
        sink,
        source,
        trace,
    })
}

/// A live input and its source control.
type LiveIo = (Box<dyn VideoInput>, Arc<dyn SourceControl>);

/// The live NDI input (card M4-07): `input.source` is the first selection,
/// or none. Without the NDI runtime the input starts all the same, reports
/// "NDI unavailable" and delivers `NoSignal` (SPEC §12.3).
#[cfg(feature = "ndi")]
fn ndi_input(cfg: &Config, trace: Option<Trace>) -> Result<LiveIo, CoreError> {
    use notele_io::ndi::live::{LiveInput, LiveOptions};
    let initial = cfg
        .input
        .source
        .as_deref()
        .map(notele_io::ndi::SenderRef::parse)
        .transpose()?;
    let opts = LiveOptions {
        receiver_name: format!("noTele video core ch{}", cfg.channel.0),
        audio_channels: cfg.input.audio_channels,
        trace,
        ..LiveOptions::default()
    };
    let (input, handle) = LiveInput::new(initial, opts);
    let input: Box<dyn VideoInput> = match &cfg.input.faults {
        Some(f) => Box::new(Scripted::new(input, f.clone())),
        None => Box::new(input),
    };
    Ok((input, Arc::new(handle)))
}

#[cfg(not(feature = "ndi"))]
fn ndi_input(_cfg: &Config, _trace: Option<Trace>) -> Result<LiveIo, CoreError> {
    Err(CoreError::Unsupported(
        "input.kind = \"ndi\": built without the `ndi` feature".into(),
    ))
}

#[cfg(feature = "ndi")]
fn ndi_sink(cfg: &Config, layout: PixelLayout, raster: ImageSize) -> Result<Sink, CoreError> {
    if layout != PixelLayout::Planar16 || raster != ImageSize::HD_1080 {
        return Err(CoreError::Unsupported(format!(
            "output.kind = \"ndi\" sends 1920x1080 frames from Planar16 (SPEC §6.3), the input is {}x{} {layout:?}",
            raster.width, raster.height
        )));
    }
    let opts = notele_io::ndi::output::OutputOptions {
        ndi_name: cfg.output.name.clone(),
        audio_channels: cfg.input.audio_channels,
        ..notele_io::ndi::output::OutputOptions::default()
    };
    Ok(Sink::Ndi(super::sink::NdiSink::create(
        opts,
        cfg.output.lead_frames,
    )?))
}

#[cfg(not(feature = "ndi"))]
fn ndi_sink(_cfg: &Config, _layout: PixelLayout, _raster: ImageSize) -> Result<Sink, CoreError> {
    Err(CoreError::Unsupported(
        "output.kind = \"ndi\": built without the `ndi` feature".into(),
    ))
}

#[cfg(feature = "file")]
fn file_input(cfg: &Config, trace: Option<Trace>) -> Result<Box<dyn VideoInput>, CoreError> {
    let path = cfg
        .input
        .path
        .as_deref()
        .ok_or_else(|| CoreError::Unsupported("input.path is required".into()))?;
    let file = notele_io::file::FileInput::open_traced(path, trace)?;
    Ok(match &cfg.input.faults {
        Some(f) => Box::new(Scripted::new(file, f.clone())),
        None => Box::new(file),
    })
}

#[cfg(not(feature = "file"))]
fn file_input(_cfg: &Config, _trace: Option<Trace>) -> Result<Box<dyn VideoInput>, CoreError> {
    Err(CoreError::Unsupported(
        "input.kind = \"file\": built without the `file` feature".into(),
    ))
}

#[cfg(feature = "file")]
fn file_sink(cfg: &Config, layout: PixelLayout, raster: ImageSize) -> Result<Sink, CoreError> {
    if layout != PixelLayout::Planar16 || raster != ImageSize::HD_1080 {
        return Err(CoreError::Unsupported(format!(
            "output.kind = \"file\" writes 1920x1080 Planar16 frames (SPEC §6.3), the input is {}x{} {layout:?}",
            raster.width, raster.height
        )));
    }
    let path = cfg
        .output
        .path
        .as_deref()
        .ok_or_else(|| CoreError::Unsupported("output.path is required".into()))?;
    let codec = notele_io::file::FileCodec::parse(&cfg.output.codec)?;
    Ok(Sink::File(super::sink::FileSink::create(
        path,
        codec,
        cfg.output.lead_frames,
        cfg.mode,
    )?))
}

#[cfg(not(feature = "file"))]
fn file_sink(_cfg: &Config, _layout: PixelLayout, _raster: ImageSize) -> Result<Sink, CoreError> {
    Err(CoreError::Unsupported(
        "output.kind = \"file\": built without the `file` feature".into(),
    ))
}

const KIND_NONE: u64 = 0;
const KIND_PICTURE: u64 = 1;
const KIND_BLACK: u64 = 2;

/// The claim word of one output buffer (`Shared::claim`): who may touch its
/// words right now. Both RT threads take it with a compare-exchange from
/// `FREE` and give it back with a store of `FREE`; a failed exchange is a
/// structural collision, logged and counted, never a wait.
mod claim {
    pub const FREE: u8 = 0;
    pub const MIX: u8 = 1;
    pub const OUT: u8 = 2;
}

/// One mixed frame on its way from the mix thread to the output thread.
struct OutBuf {
    kind: AtomicU64,
    picture: WordBuf,
    audio: WordBuf,
    audio_len: AtomicU64,
    anc: WordBuf,
    anc_len: AtomicU64,
    /// The source's bit depth before widening (`FrameMeta::source_bit_depth`).
    depth: AtomicU64,
}

impl OutBuf {
    fn new(picture_bytes: usize) -> OutBuf {
        OutBuf {
            kind: AtomicU64::new(KIND_NONE),
            picture: WordBuf::with_bytes(picture_bytes),
            audio: WordBuf::with_samples(AUDIO_SAMPLES_MAX),
            audio_len: AtomicU64::new(0),
            anc: WordBuf::with_bytes(HOUSE_ANC_CAPACITY as usize),
            anc_len: AtomicU64::new(0),
            depth: AtomicU64::new(10),
        }
    }
}

/// Everything the threads share: atomics and lock-free queues only.
pub(crate) struct Shared {
    pub run: RunId,
    pub latency_frames: u32,
    pub counters: [AtomicU64; STATUS_COUNTERS],
    pub state: AtomicU64,
    pub mix_enabled: AtomicBool,
    /// `CoreHandle::stop`: capture ends at the next frame, output drains.
    pub stop_requested: AtomicBool,
    /// A thread failed: every loop exits at once.
    pub abort: AtomicBool,
    /// Logger, control and test render stop.
    pub aux_stop: AtomicBool,
    pub captured_count: AtomicU64,
    pub capture_done: AtomicBool,
    pub end_frame: AtomicU64,
    /// The tick the output thread is at.
    pub out_tick: AtomicU64,
    pub last_frame_plus_1: AtomicU64,
    pub input_signal: AtomicU64,
    /// The live input's source control (card M4-07), control thread only;
    /// set once at start, never touched by an RT thread.
    pub source: Option<Arc<dyn SourceControl>>,
    /// The RT monitor's slots (D-075): the threads register in them, the
    /// control thread reads the report; `None` when nothing is requested.
    pub rt: Option<RtSlots>,
    pub mix_table: MixTable,
    pub frames: FrameQueue,
    /// One single-producer log queue per RT thread (`LOG_CAP`, `LOG_MIX`,
    /// `LOG_OUT`); the logger drains all three.
    pub logs: [LogQueue; 3],
    /// The mixer found its buffer claimed by the output and skipped the
    /// frame (`MIX_BUFFER_BUSY`). Structurally impossible; 0 in every
    /// healthy run.
    pub mix_buffer_busy: AtomicU64,
    /// The output found a ready buffer claimed by the mixer and presented
    /// clean (`OUT_BUFFER_CLAIMED`). Structurally impossible; 0 in every
    /// healthy run.
    pub out_buffer_claimed: AtomicU64,
    /// Ancillary packets dropped (D-041 a): refused by the capture pool,
    /// not held by the ring payload, or refused by the output's decode
    /// pool. Summary and status payload; 0 in every run of the test signal.
    pub anc_dropped: AtomicU64,
    /// `frame + 1` of the frame in each buffer, stored last by the mixer.
    ready: [AtomicU64; OUT_BUFFERS],
    /// Per-buffer [`claim`] word.
    claim: [AtomicU8; OUT_BUFFERS],
    out: [OutBuf; OUT_BUFFERS],
}

impl Shared {
    fn new(run: RunId, latency_frames: u32, picture_bytes: usize) -> Shared {
        Shared {
            run,
            latency_frames,
            counters: std::array::from_fn(|_| AtomicU64::new(0)),
            state: AtomicU64::new(state::STARTING),
            mix_enabled: AtomicBool::new(true),
            stop_requested: AtomicBool::new(false),
            abort: AtomicBool::new(false),
            aux_stop: AtomicBool::new(false),
            captured_count: AtomicU64::new(0),
            capture_done: AtomicBool::new(false),
            end_frame: AtomicU64::new(u64::MAX),
            out_tick: AtomicU64::new(0),
            last_frame_plus_1: AtomicU64::new(0),
            input_signal: AtomicU64::new(signal::VALID),
            mix_table: MixTable::new(),
            frames: FrameQueue::new(FRAME_QUEUE_LEN),
            logs: std::array::from_fn(|_| LogQueue::new(LOG_QUEUE_LEN)),
            mix_buffer_busy: AtomicU64::new(0),
            out_buffer_claimed: AtomicU64::new(0),
            anc_dropped: AtomicU64::new(0),
            ready: std::array::from_fn(|_| AtomicU64::new(0)),
            claim: std::array::from_fn(|_| AtomicU8::new(claim::FREE)),
            out: std::array::from_fn(|_| OutBuf::new(picture_bytes)),
            source: None,
            rt: None,
        }
    }

    pub fn bump(&self, i: usize) {
        self.counters[i].fetch_add(1, Ordering::Relaxed);
    }

    pub fn counters(&self) -> [u64; STATUS_COUNTERS] {
        let mut c = [0u64; STATUS_COUNTERS];
        for (d, s) in c.iter_mut().zip(&self.counters) {
            *d = s.load(Ordering::Relaxed);
        }
        c
    }

    /// A log line from an RT thread: a queue push, nothing else.
    pub fn log(&self, src: usize, code: u64, a: u64, b: u64, c: u64) {
        if let Some(q) = self.logs.get(src) {
            q.push([code, a, b, c]);
        }
    }

    fn fail(&self) {
        self.state.store(state::FAILED, Ordering::Release);
        self.abort.store(true, Ordering::Release);
    }

    fn should_abort(&self) -> bool {
        self.abort.load(Ordering::Acquire)
    }

    fn capture_ended(&self) -> Option<u64> {
        if self.capture_done.load(Ordering::Acquire) {
            Some(self.end_frame.load(Ordering::Acquire))
        } else {
            None
        }
    }

    fn finish_capture(&self, end_frame: u64) {
        self.end_frame.store(end_frame, Ordering::Release);
        self.capture_done.store(true, Ordering::Release);
    }
}

/// `Clone + Send`: what the control socket and tests can do to a running
/// core.
#[derive(Clone)]
pub struct CoreHandle {
    shared: Arc<Shared>,
}

impl CoreHandle {
    /// The RT monitor's newest report (D-075); `off` when nothing is
    /// requested. Control thread only (non-real-time).
    pub fn rt_report(&self) -> RtReport {
        self.shared
            .rt
            .as_ref()
            .map_or_else(RtReport::off, RtSlots::latest)
    }

    pub fn run(&self) -> RunId {
        self.shared.run
    }

    pub fn latency_frames(&self) -> u32 {
        self.shared.latency_frames
    }

    pub fn state(&self) -> u64 {
        self.shared.state.load(Ordering::Acquire)
    }

    pub fn counters(&self) -> [u64; STATUS_COUNTERS] {
        self.shared.counters()
    }

    pub fn mix_enabled(&self) -> bool {
        self.shared.mix_enabled.load(Ordering::Acquire)
    }

    /// Emergency clean (SPEC §13.4): with mixing off every frame goes out
    /// clean, `layer_result` 9.
    pub fn set_mix_enabled(&self, on: bool) {
        self.shared.mix_enabled.store(on, Ordering::Release);
    }

    /// Requests an early end: capture stops at the next frame, the output
    /// drains what was captured.
    pub fn stop(&self) {
        self.shared.stop_requested.store(true, Ordering::Release);
    }

    /// `FrameId + 1` of the last captured frame (0: none yet).
    pub fn last_frame_plus_1(&self) -> u64 {
        self.shared.last_frame_plus_1.load(Ordering::Acquire)
    }

    /// `signal` code of the last capture (`events::signal`).
    pub fn input_signal(&self) -> u64 {
        self.shared.input_signal.load(Ordering::Acquire)
    }

    /// The live input's source control (card M4-07); `None` for inputs
    /// without one (sim, file).
    pub fn source(&self) -> Option<&dyn SourceControl> {
        self.shared.source.as_deref()
    }

    pub fn bump(&self, i: usize) {
        self.shared.bump(i);
    }

    /// Logs through the capture thread's queue: only for callers that run
    /// while the capture thread does not (the control thread logs
    /// directly instead).
    pub fn log(&self, code: u64, a: u64, b: u64, c: u64) {
        self.shared.log(LOG_CAP, code, a, b, c);
    }

    pub fn aux_stopped(&self) -> bool {
        self.shared.aux_stop.load(Ordering::Acquire)
    }
}

fn signal_code(s: InputSignal) -> u64 {
    match s {
        InputSignal::Valid => signal::VALID,
        InputSignal::NoSignal => signal::NO_SIGNAL,
        InputSignal::WrongFormat => signal::WRONG_FORMAT,
    }
}

fn miss_code(m: ReadMiss) -> u64 {
    match m {
        ReadMiss::NotYet => layer_result::NOT_YET,
        ReadMiss::Busy => layer_result::BUSY,
        ReadMiss::Torn => layer_result::TORN,
        ReadMiss::Late => layer_result::LATE,
        ReadMiss::OtherRun => layer_result::OTHER_RUN,
        ReadMiss::Overwritten => layer_result::OVERWRITTEN,
        ReadMiss::Corrupt => layer_result::CORRUPT,
    }
}

fn io_error_kind(e: &IoError) -> u64 {
    match e {
        IoError::Timeout => 1,
        IoError::EndOfStream => 2,
        IoError::Disconnected => 3,
        IoError::UnsupportedFormat(_) => 4,
        IoError::Device(_) => 5,
    }
}

// ---- capture ----------------------------------------------------------------

struct Capturer {
    input: Box<dyn VideoInput>,
    writer: FrameRingWriter,
    layout: PixelLayout,
    picture: Vec<u8>,
    audio: Vec<i32>,
    audio_bytes: Vec<u8>,
    /// Fixed pool of `ANC_MAX_PACKETS` (D-041 a): nothing grows here.
    anc: AncBuf,
    anc_bytes: Vec<u8>,
    /// An `ANC_DROPPED` alarm is raised and not yet cleared by a frame
    /// without drops.
    anc_alarm: bool,
    channels: usize,
    prev_seq: Option<u64>,
    period_ns: u64,
    frames_limit: u64,
    /// The input trace, which the capturing thread registers with before
    /// its loop (its `pull` records are made inside the input).
    trace: Option<Trace>,
}

enum CaptureStep {
    Published,
    End,
}

impl Capturer {
    fn step(&mut self, n: u64, sh: &Shared) -> Result<CaptureStep, CoreError> {
        if sh.stop_requested.load(Ordering::Acquire)
            || (self.frames_limit > 0 && n >= self.frames_limit)
        {
            return Ok(CaptureStep::End);
        }
        let r = self.input.capture(
            FrameBufMut {
                layout: self.layout,
                video: &mut self.picture,
                audio: &mut self.audio,
                anc: &mut self.anc,
            },
            Duration::from_nanos(2 * self.period_ns),
        );
        let captured_at = now();
        let mut meta = FrameMeta {
            frame: FrameId(n),
            captured_at,
            device_sequence: n,
            timecode: None,
            signal: InputSignal::NoSignal,
            source_bit_depth: 10,
            audio_samples: 0,
        };
        let mut valid = false;
        match r {
            Ok(info) => {
                meta.device_sequence = info.device_sequence;
                meta.timecode = info.timecode;
                // 8 for an 8-bit source widened to 10 (SPEC §6.1, D-017):
                // every reader of the ring sees the label.
                meta.source_bit_depth = info.source_bit_depth;
                if let Some(p) = self.prev_seq
                    && info.device_sequence != p.wrapping_add(1)
                {
                    sh.bump(counter::INPUT_DROPPED);
                }
                self.prev_seq = Some(info.device_sequence);
                match info.signal {
                    SignalStatus::Valid => {
                        valid = true;
                        meta.signal = InputSignal::Valid;
                        meta.audio_samples = info.audio_samples;
                    }
                    SignalStatus::NoSignal => sh.bump(counter::INPUT_NO_SIGNAL),
                    SignalStatus::WrongFormat(_) => {
                        meta.signal = InputSignal::WrongFormat;
                        sh.bump(counter::INPUT_WRONG_FORMAT);
                    }
                }
            }
            Err(IoError::EndOfStream) => return Ok(CaptureStep::End),
            Err(IoError::Timeout) => {
                // Published as no-signal, counted once, as a timeout
                // (DESIGN §13 test 5: counters 3/4/13 = 10/5/2).
                sh.bump(counter::INPUT_TIMEOUTS);
                // No device sequence came with the timeout: the gap it
                // leaves is the timeout itself, not a dropped frame.
                self.prev_seq = None;
            }
            Err(e) => {
                // A capture fault is an input fault: published and counted
                // as no-signal, with the kind in the log line. Counter 15
                // (`output_errors`) is the sink's alone.
                sh.log(LOG_CAP, log_code::CAPTURE_ERROR, n, io_error_kind(&e), 0);
                sh.bump(counter::INPUT_NO_SIGNAL);
                self.prev_seq = None;
            }
        }
        let (audio_len, anc_len) = if valid {
            let samples = (meta.audio_samples as usize * self.channels).min(self.audio.len());
            let a = avcodec::encode_audio(&self.audio[..samples], &mut self.audio_bytes);
            let enc = avcodec::encode_anc(self.anc.packets(), &mut self.anc_bytes);
            self.count_anc_drops(n, sh, u64::from(self.anc.refused()), u64::from(enc.dropped));
            (a, enc.bytes)
        } else {
            (0, 0)
        };
        self.writer.publish(
            &meta,
            valid.then_some(&self.picture[..]),
            &self.audio_bytes[..audio_len],
            &self.anc_bytes[..anc_len],
        )?;
        sh.bump(counter::FRAMES_CAPTURED);
        sh.input_signal
            .store(signal_code(meta.signal), Ordering::Release);
        sh.last_frame_plus_1.store(n + 1, Ordering::Release);
        sh.captured_count.store(n + 1, Ordering::Release);
        Ok(CaptureStep::Published)
    }

    /// A12: every dropped ancillary packet is counted in `anc_dropped`; the
    /// first frame with drops after a clean frame raises the `ANC_DROPPED`
    /// alarm line (one line per episode, so a source that is always over
    /// cannot flood the log queue). Atomics and a queue push only.
    fn count_anc_drops(&mut self, n: u64, sh: &Shared, refused: u64, unencoded: u64) {
        anc_drop_alarm(&mut self.anc_alarm, n, sh, refused, unencoded);
    }
}

/// See [`Capturer::count_anc_drops`]; `raised` is the alarm state.
fn anc_drop_alarm(raised: &mut bool, n: u64, sh: &Shared, refused: u64, unencoded: u64) {
    let dropped = refused + unencoded;
    if dropped == 0 {
        *raised = false;
        return;
    }
    sh.anc_dropped.fetch_add(dropped, Ordering::Relaxed);
    if !*raised {
        *raised = true;
        sh.log(LOG_CAP, log_code::ANC_DROPPED, n, refused, unencoded);
    }
}

// ---- mix --------------------------------------------------------------------

struct Mixer {
    reader: FrameRingReader,
    ring: RingBuf,
    layout: PixelLayout,
    raster: ImageSize,
    picture: Vec<u8>,
    audio: Vec<i32>,
    layer: Option<LayerRingOwner>,
    tiles_x: u32,
    tiles_y: u32,
    tile_bytes: Vec<u8>,
    words: Vec<u32>,
}

/// What the mix thread produced for one frame (the samples are in the
/// mixer's buffers).
struct Mixed {
    signal: u64,
    layer_result: u64,
    captured_at: MonoNs,
    mix_start: MonoNs,
    mix_end: MonoNs,
    valid: bool,
    /// `FrameMeta::source_bit_depth` of the frame.
    depth: u8,
    audio_len: usize,
    anc_len: usize,
}

/// How long the mix waits for a layer.
enum LayerWait {
    /// Until the layer deadline (RealTime).
    Deadline,
    /// Until `until` with a deadline of never (Offline).
    Until(MonoNs),
}

impl Mixer {
    fn mix_frame(&mut self, n: u64, sh: &Shared, wait: LayerWait) -> Result<Mixed, CoreError> {
        let mix_start = now();
        let read = self.reader.read(FrameId(n), &mut self.ring);
        let mut m = Mixed {
            signal: signal::MISSING,
            layer_result: layer_result::INPUT_NOT_VALID,
            captured_at: MonoNs(0),
            mix_start,
            mix_end: mix_start,
            valid: false,
            depth: 10,
            audio_len: 0,
            anc_len: 0,
        };
        let info = match read {
            Ok(info) => info,
            Err(_) => {
                m.mix_end = now();
                return Ok(m);
            }
        };
        m.signal = signal_code(info.meta.signal);
        m.captured_at = info.meta.captured_at;
        if info.meta.signal != InputSignal::Valid {
            m.mix_end = now();
            return Ok(m);
        }
        m.valid = true;
        m.depth = info.meta.source_bit_depth;
        let pb = self.picture.len();
        self.picture.copy_from_slice(&self.ring.picture[..pb]);
        m.audio_len = avcodec::decode_audio(
            &self.ring.audio[..info.audio_bytes as usize],
            &mut self.audio,
        );
        m.anc_len = info.anc_bytes as usize;
        m.layer_result = if self.layer.is_none() {
            layer_result::NONE_CONFIGURED
        } else if !sh.mix_enabled.load(Ordering::Acquire) {
            layer_result::MIX_DISABLED
        } else {
            self.apply_layer(n, info.meta.captured_at, sh, wait)?
        };
        m.mix_end = now();
        Ok(m)
    }

    /// Waits for frame `n`'s layer and mixes it; returns the layer result.
    ///
    /// `NotYet`, `Busy` and `Torn` are transient and are retried while
    /// `now() < until`. A torn read (the slot's sequence changed while the
    /// tiles were being copied, for example because the render began a new
    /// frame on that slot while the stale one was still being read) is
    /// counted (`counter::LAYER_TORN`) and read again; the next read sees
    /// the committed frame or a definite miss. Only when `until` passes with
    /// one of the three as the last result does the wait end: in RealTime
    /// the frame goes out clean with that result; in Offline the run fails
    /// with [`CoreError::OfflineLayerTimeout`], so an Offline run is
    /// deterministic. `Late`, `OtherRun`, `Overwritten` and `Corrupt` are
    /// final at once.
    fn apply_layer(
        &mut self,
        n: u64,
        captured_at: MonoNs,
        sh: &Shared,
        wait: LayerWait,
    ) -> Result<u64, CoreError> {
        let Some(layer) = self.layer.as_mut() else {
            return Ok(layer_result::NONE_CONFIGURED);
        };
        let (deadline, until, poll) = match wait {
            LayerWait::Deadline => {
                let d = layer_deadline(captured_at);
                (d, d, POLL)
            }
            LayerWait::Until(u) => (MonoNs(u64::MAX), u, Duration::from_millis(1)),
        };
        let tb = TILE_BYTES as usize;
        let tile_bytes = &mut self.tile_bytes;
        let result = loop {
            let r = layer.read_with(FrameId(n), deadline, |v| {
                for t in v.info().mask.iter() {
                    let s = t as usize * tb;
                    if let Some(dst) = tile_bytes.get_mut(s..s + tb) {
                        v.read_tile(t, dst);
                    }
                }
            });
            if matches!(r, Err(ReadMiss::Torn)) {
                sh.bump(counter::LAYER_TORN);
            }
            match r {
                Ok((info, ())) => break Ok(info),
                Err(m @ (ReadMiss::NotYet | ReadMiss::Busy | ReadMiss::Torn)) => {
                    if now() >= until || sh.should_abort() {
                        break Err(m);
                    }
                    std::thread::sleep(poll);
                }
                Err(m) => break Err(m),
            }
        };
        let info = match result {
            Ok(info) => info,
            Err(m) => {
                if matches!(wait, LayerWait::Until(_))
                    && matches!(m, ReadMiss::NotYet | ReadMiss::Busy | ReadMiss::Torn)
                {
                    return Err(CoreError::OfflineLayerTimeout { frame: n });
                }
                sh.bump(counter::LAYER_MISSED);
                return Ok(miss_code(m));
            }
        };
        // Tile bytes to words, masked tiles only.
        for t in info.mask.iter() {
            let s = t as usize * TILE_WORDS;
            let b = t as usize * tb;
            if let (Some(words), Some(bytes)) = (
                self.words.get_mut(s..s + TILE_WORDS),
                self.tile_bytes.get(b..b + tb),
            ) {
                for (w, c) in words.iter_mut().zip(bytes.as_chunks::<4>().0) {
                    *w = u32::from_le_bytes(*c);
                }
            }
        }
        let tiles = TileSet {
            mask: MaskRef::Ipc(&info.mask),
            words: &self.words,
            tiles_x: self.tiles_x,
            tiles_y: self.tiles_y,
        };
        let (w, h) = (self.raster.width, self.raster.height);
        match self.layout {
            PixelLayout::Planar16 => mix_planar16(&mut self.picture, w, h, &tiles),
            PixelLayout::V210 => mix_v210(&mut self.picture, w, h, &tiles),
        };
        sh.bump(counter::LAYER_USED);
        Ok(layer_result::USED)
    }

    /// Publishes the mixed frame to output buffer `b`.
    fn store(&self, m: &Mixed, out: &OutBuf) {
        if m.valid {
            out.picture.store_bytes(&self.picture);
            let n = out.audio.store_samples(&self.audio[..m.audio_len]);
            out.audio_len.store(n as u64, Ordering::Relaxed);
            out.anc.store_bytes(&self.ring.anc[..m.anc_len]);
            out.anc_len.store(m.anc_len as u64, Ordering::Relaxed);
            out.depth.store(u64::from(m.depth), Ordering::Relaxed);
            out.kind.store(KIND_PICTURE, Ordering::Relaxed);
        } else {
            out.audio_len.store(0, Ordering::Relaxed);
            out.anc_len.store(0, Ordering::Relaxed);
            out.kind.store(KIND_BLACK, Ordering::Relaxed);
        }
    }
}

// ---- output -----------------------------------------------------------------

struct Presenter {
    sink: Sink,
    status: StatusWriter,
    layout: PixelLayout,
    picture: Vec<u8>,
    black: Vec<u8>,
    audio: Vec<i32>,
    audio_len: usize,
    anc_bytes: Vec<u8>,
    /// Fixed decode pool of `ANC_MAX_PACKETS` (D-041 a).
    anc: AncBuf,
    /// The extra counters as last written to the status payload.
    payload_last: Option<status_payload::Extra>,
    fallback: Option<(FrameRingReader, RingBuf)>,
    /// Signal and capture time of the last clean fallback read.
    fallback_signal: u64,
    fallback_captured_at: u64,
    /// Source bit depth of the loaded picture.
    depth: u8,
    period_ns: u64,
    /// RealTime: the output clock exists, so "mix late" and "present late"
    /// are judged and counted. Offline has no output clock (SPEC §3.5): the
    /// flags bits 0 and 4 are never set and counters `MIX_LATE` and
    /// `PRESENT_LATE` never move; `tick_actual` and `present_end` are
    /// recorded for information only.
    timing_verdicts: bool,
}

impl Presenter {
    /// Decodes a frame's ancillary bytes into the fixed pool. A malformed
    /// stream carries no packets; packets past the pool are counted in
    /// `anc_dropped` (the capture side already bounds them, so this stays
    /// 0 unless the ring was written by something else).
    fn decode_anc(anc: &mut AncBuf, bytes: &[u8], sh: &Shared) {
        if avcodec::decode_anc(bytes, anc).is_err() {
            anc.clear();
        }
        let refused = u64::from(anc.refused());
        if refused > 0 {
            sh.anc_dropped.fetch_add(refused, Ordering::Relaxed);
        }
    }

    /// Loads a mixed buffer; `true` if it holds a picture.
    fn load_out(&mut self, out: &OutBuf, sh: &Shared) -> bool {
        if out.kind.load(Ordering::Relaxed) != KIND_PICTURE {
            self.audio_len = 0;
            self.anc.clear();
            return false;
        }
        out.picture.load_bytes(&mut self.picture);
        self.depth = u8::try_from(out.depth.load(Ordering::Relaxed)).unwrap_or(10);
        self.audio_len = (out.audio_len.load(Ordering::Relaxed) as usize).min(self.audio.len());
        out.audio.load_samples(&mut self.audio[..self.audio_len]);
        let n = (out.anc_len.load(Ordering::Relaxed) as usize).min(self.anc_bytes.len());
        out.anc.load_bytes(&mut self.anc_bytes[..n]);
        Self::decode_anc(&mut self.anc, &self.anc_bytes[..n], sh);
        true
    }

    /// The clean fallback: frame `n` straight from the delay line. `Ok(true)`
    /// = a valid picture, `Ok(false)` = the input was not valid.
    fn load_fallback(&mut self, n: u64, sh: &Shared) -> Result<bool, ReadMiss> {
        let Some((reader, ring)) = self.fallback.as_mut() else {
            return Err(ReadMiss::NotYet);
        };
        let info = reader.read(FrameId(n), ring)?;
        self.fallback_signal = signal_code(info.meta.signal);
        self.fallback_captured_at = info.meta.captured_at.0;
        if info.meta.signal != InputSignal::Valid {
            self.audio_len = 0;
            self.anc.clear();
            return Ok(false);
        }
        let pb = self.picture.len();
        self.picture.copy_from_slice(&ring.picture[..pb]);
        self.depth = info.meta.source_bit_depth;
        self.audio_len =
            avcodec::decode_audio(&ring.audio[..info.audio_bytes as usize], &mut self.audio);
        Self::decode_anc(&mut self.anc, &ring.anc[..info.anc_bytes as usize], sh);
        Ok(true)
    }

    fn present(&mut self, tick: Tick, black: bool) -> Result<notele_io::PresentReport, IoError> {
        let frame = if black {
            IoFrame {
                layout: self.layout,
                video: &self.black,
                audio: &[],
                anc: &[],
            }
        } else {
            IoFrame {
                layout: self.layout,
                video: &self.picture,
                audio: &self.audio[..self.audio_len],
                anc: self.anc.packets(),
            }
        };
        self.sink
            .present(tick, frame, Duration::from_nanos(self.period_ns))
    }

    fn beat(&mut self, sh: &Shared, last_frame: Option<u64>) {
        let counters = sh.counters();
        let _ = self.status.beat(
            sh.run,
            sh.state.load(Ordering::Relaxed) as u32,
            last_frame.map(FrameId),
            &counters,
        );
        // The 16 heartbeat counters are all taken (DESIGN §8): the counts
        // that do not fit go to the payload, written when they change
        // (D-041 c). A fixed-size stack encode and a shared-memory copy.
        let extra = status_payload::Extra {
            anc_dropped: sh.anc_dropped.load(Ordering::Relaxed),
            mix_buffer_busy: sh.mix_buffer_busy.load(Ordering::Relaxed),
            out_buffer_claimed: sh.out_buffer_claimed.load(Ordering::Relaxed),
        };
        if self.payload_last != Some(extra) {
            let bytes = status_payload::encode(&extra);
            if self.status.set_payload(&bytes).is_ok() {
                self.payload_last = Some(extra);
            }
        }
    }
}

/// One presented tick, from loading the frame to the record.
fn present_tick(
    p: &mut Presenter,
    sh: &Shared,
    k: u64,
    n: u64,
    tick_ideal: MonoNs,
    tick_actual: MonoNs,
    source: Option<&OutBuf>,
) {
    let mut rec = FrameRecord {
        frame: n,
        tick: k,
        tick_ideal: tick_ideal.0,
        tick_actual: tick_actual.0,
        ..FrameRecord::default()
    };
    let mut black = true;
    match source {
        Some(out) => {
            if p.load_out(out, sh) {
                black = false;
            }
            match sh.mix_table.load(n) {
                Some(note) => {
                    rec.captured_at = note.captured_at;
                    rec.layer_deadline = layer_deadline(MonoNs(note.captured_at)).0;
                    rec.layer_result = note.layer_result;
                    rec.mix_start = note.mix_start;
                    rec.mix_end = note.mix_end;
                    rec.signal = note.signal;
                }
                // The buffer was ready but its note is gone (overwritten by
                // a frame `MIX_TABLE_SLOTS` later; structurally excluded):
                // never report "used" for a frame nobody noted.
                None => rec.layer_result = layer_result::NOT_MIXED,
            }
        }
        None => {
            if p.timing_verdicts {
                rec.flags |= flags::MIX_LATE;
                sh.bump(counter::MIX_LATE);
            }
            match p.load_fallback(n, sh) {
                Ok(true) => black = false,
                Ok(false) => {}
                Err(m) => {
                    rec.flags |= flags::RING_MISS;
                    rec.signal = signal::MISSING;
                    sh.bump(counter::RING_MISS);
                    sh.log(LOG_OUT, log_code::RING_MISS, k, n, miss_code(m));
                }
            }
            // What went out is the clean frame from the delay line, so no
            // layer was applied to it: `NOT_MIXED` whatever the mixer did or
            // does later (D-035 c: a mix that finishes after its tick is
            // discarded). A note that did arrive still gives the timing.
            rec.layer_result = layer_result::NOT_MIXED;
            if let Some(note) = sh.mix_table.load(n) {
                rec.captured_at = note.captured_at;
                rec.layer_deadline = layer_deadline(MonoNs(note.captured_at)).0;
                rec.mix_start = note.mix_start;
                rec.mix_end = note.mix_end;
                rec.signal = note.signal;
            } else if rec.signal != signal::MISSING {
                // The mix thread left no note: the ring told us the signal.
                rec.signal = p.fallback_signal;
                rec.captured_at = p.fallback_captured_at;
            }
        }
    }
    if black && rec.flags & flags::RING_MISS == 0 {
        rec.flags |= flags::INPUT_BLACK;
    }
    if !black && p.depth == 8 {
        rec.flags |= flags::SOURCE_8BIT;
    }
    let tick = Tick {
        index: k,
        at: tick_ideal,
    };
    match p.present(tick, black) {
        Ok(r) => {
            if r.device_slipped {
                sh.bump(counter::DEVICE_SLIPPED);
            }
        }
        Err(_) => {
            rec.flags |= flags::OUTPUT_ERROR;
            sh.bump(counter::OUTPUT_ERRORS);
            sh.log(LOG_OUT, log_code::PRESENT_ERROR, k, n, 0);
        }
    }
    let present_end = now();
    rec.present_end = present_end.0;
    if p.timing_verdicts && present_end.0 > tick_ideal.0.saturating_add(p.period_ns) {
        rec.flags |= flags::PRESENT_LATE;
        sh.bump(counter::PRESENT_LATE);
    }
    sh.bump(counter::FRAMES_OUTPUT);
    p.beat(sh, Some(n));
    sh.frames.push(rec.to_words());
}

// ---- threads ----------------------------------------------------------------

/// What one real-time thread gets from the start: its RT monitor slot and,
/// in a qualification build, its injected fault (D-075).
struct RtLink {
    slots: Option<RtSlots>,
    index: usize,
    fault: Option<Arc<FaultCell>>,
}

impl RtLink {
    /// The thread ends its run on purpose: its exit is not a lost
    /// protected thread to the RT monitor.
    fn ended(&self) {
        if let Some(s) = &self.slots {
            s.ended(self.index);
        }
    }
}

/// Applies `[rt]` to the calling thread and registers the outcome with the
/// RT monitor, which logs it at once and keeps checking it (D-075). A
/// refusal stops the core only for `fifo` (and a pin or memory lock
/// without a policy) with `rt.require` (D-035): with `rtkit` a refusal is
/// a session or rate-limit state a restart does not fix, so the core runs
/// on and its RT report says `incomplete`.
fn rt_start(cfg: &Config, thread: &'static str, link: &RtLink) -> Result<RtSetup, CoreError> {
    let setup = match &link.slots {
        Some(s) => rt::apply_rt(&cfg.rt, &**s.sys()),
        None => rt::apply_rt(&cfg.rt, &notele_ipc::rtmon::OsRt),
    };
    if let Some(s) = &link.slots {
        s.register(
            link.index,
            setup.fifo.is_satisfied(),
            setup.others_satisfied(),
            setup.to_string(),
        );
    }
    if cfg.rt.require && !setup.all_satisfied() && cfg.rt.policy != RtPolicy::Rtkit {
        return Err(CoreError::RtRefused {
            thread,
            setup: setup.to_string(),
        });
    }
    Ok(setup)
}

fn capture_thread(
    mut cap: Capturer,
    sh: Arc<Shared>,
    clock: HostClock,
    rt_cfg: Config,
    link: RtLink,
) -> Result<RtSetup, CoreError> {
    let setup = rt_start(&rt_cfg, "notele-cap", &link).inspect_err(|_| sh.fail())?;
    // Registering reads the thread's id and allocates: before the RT mark.
    if let Some(t) = &cap.trace {
        t.register_current_thread("notele-cap");
    }
    rt::mark_current_thread_rt();
    let mut n = 0u64;
    let r = loop {
        if sh.should_abort() {
            break Ok(());
        }
        if let Some(f) = &link.fault {
            f.poll();
        }
        // Frame n is complete at the end of its period: tick n + 1.
        sleep_until(clock.tick_time(n + 1), SPIN_NS);
        match cap.step(n, &sh) {
            Ok(CaptureStep::Published) => n += 1,
            Ok(CaptureStep::End) => break Ok(()),
            Err(e) => break Err(e),
        }
    };
    rt::unmark_current_thread_rt();
    sh.finish_capture(n);
    if r.is_err() {
        sh.fail();
    } else {
        link.ended();
    }
    r.map(|()| setup)
}

fn mix_thread(
    mut mixer: Mixer,
    sh: Arc<Shared>,
    handoff: u64,
    rt_cfg: Config,
    link: RtLink,
) -> Result<RtSetup, CoreError> {
    let setup = rt_start(&rt_cfg, "notele-mix", &link).inspect_err(|_| sh.fail())?;
    rt::mark_current_thread_rt();
    let r = mix_loop(&mut mixer, &sh, handoff, link.fault.as_deref());
    rt::unmark_current_thread_rt();
    if r.is_err() {
        sh.fail();
    } else {
        link.ended();
    }
    r.map(|()| setup)
}

/// The mix thread's steady loop; returns when capture has ended or on a
/// fatal error.
fn mix_loop(
    mixer: &mut Mixer,
    sh: &Shared,
    handoff: u64,
    fault: Option<&FaultCell>,
) -> Result<(), CoreError> {
    let mut next = 0u64;
    loop {
        if let Some(f) = fault {
            f.poll();
        }
        // Wait for frame `next` to be captured.
        let captured = loop {
            if sh.should_abort() {
                return Ok(());
            }
            let c = sh.captured_count.load(Ordering::Acquire);
            if c > next {
                break c;
            }
            if let Some(end) = sh.capture_ended()
                && next >= end
            {
                return Ok(());
            }
            std::thread::sleep(POLL);
        };
        // A frame whose tick has passed goes out clean from the delay line
        // (the output counts it); skip to one that can still make it.
        let tick = sh.out_tick.load(Ordering::Acquire);
        if next + handoff <= tick {
            let first = next;
            while next + handoff <= tick && next + 1 < captured {
                next += 1;
            }
            sh.log(LOG_MIX, log_code::MIX_SKIPPED_LATE, first, next, tick);
        }
        let n = next;
        let b = (n % OUT_BUFFERS as u64) as usize;
        // Claim the buffer. The output holds it only while presenting frame
        // `n - k * OUT_BUFFERS`, which the capacity rule on `OUT_BUFFERS`
        // excludes; a failure is a structural collision, logged and
        // counted, and the frame goes out clean from the delay line.
        if sh.claim[b]
            .compare_exchange(claim::FREE, claim::MIX, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            sh.log(LOG_MIX, log_code::MIX_BUFFER_BUSY, n, b as u64, 0);
            sh.mix_buffer_busy.fetch_add(1, Ordering::Relaxed);
            next += 1;
            continue;
        }
        let m = mixer.mix_frame(n, sh, LayerWait::Deadline)?;
        mixer.store(&m, &sh.out[b]);
        sh.mix_table.store(&MixNoteValues {
            frame: n,
            captured_at: m.captured_at.0,
            layer_result: m.layer_result,
            mix_start: m.mix_start.0,
            mix_end: m.mix_end.0,
            signal: m.signal,
        });
        // Give the buffer back before announcing it, so an output that sees
        // `ready == n + 1` always finds it FREE (unless the mixer is back on
        // this buffer at frame `n + OUT_BUFFERS`, excluded above).
        sh.claim[b].store(claim::FREE, Ordering::Release);
        sh.ready[b].store(n + 1, Ordering::Release);
        next += 1;
    }
}

fn output_thread(
    mut p: Presenter,
    sh: Arc<Shared>,
    clock: HostClock,
    handoff: u64,
    rt_cfg: Config,
    link: RtLink,
) -> Result<(Sink, RtSetup), CoreError> {
    let setup = match rt_start(&rt_cfg, "notele-out", &link) {
        Ok(s) => s,
        Err(e) => {
            sh.fail();
            return Err(e);
        }
    };
    rt::mark_current_thread_rt();
    sh.state.store(state::RUNNING, Ordering::Release);
    let mut k = 0u64;
    loop {
        if sh.should_abort() {
            break;
        }
        if let Some(f) = &link.fault {
            f.poll();
        }
        let tick_ideal = clock.tick_time(k);
        sleep_until(tick_ideal, SPIN_NS);
        let tick_actual = now();
        sh.out_tick.store(k, Ordering::Release);
        let Some(n) = k.checked_sub(handoff) else {
            // Lead-in: black, no input frame yet.
            let tick = Tick {
                index: k,
                at: tick_ideal,
            };
            if p.present(tick, true).is_err() {
                sh.bump(counter::OUTPUT_ERRORS);
            }
            p.beat(&sh, None);
            k += 1;
            continue;
        };
        if let Some(end) = sh.capture_ended()
            && n >= end
        {
            break;
        }
        let b = (n % OUT_BUFFERS as u64) as usize;
        if sh.ready[b].load(Ordering::Acquire) == n + 1 {
            // The mixer stored FREE before `ready`, so this succeeds unless
            // the mixer is back on this buffer (frame `n + OUT_BUFFERS`),
            // which the capacity rule excludes. On a collision the clean
            // frame goes out and the event is logged and counted.
            if sh.claim[b]
                .compare_exchange(claim::FREE, claim::OUT, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                present_tick(&mut p, &sh, k, n, tick_ideal, tick_actual, Some(&sh.out[b]));
                sh.claim[b].store(claim::FREE, Ordering::Release);
            } else {
                sh.log(LOG_OUT, log_code::OUT_BUFFER_CLAIMED, k, n, 0);
                sh.out_buffer_claimed.fetch_add(1, Ordering::Relaxed);
                present_tick(&mut p, &sh, k, n, tick_ideal, tick_actual, None);
            }
        } else {
            present_tick(&mut p, &sh, k, n, tick_ideal, tick_actual, None);
        }
        if let Some(end) = sh.capture_ended()
            && n + 1 >= end
        {
            break;
        }
        k += 1;
    }
    rt::unmark_current_thread_rt();
    if sh.state.load(Ordering::Acquire) != state::FAILED {
        sh.state.store(state::DRAINING, Ordering::Release);
        p.beat(&sh, None);
        sh.state.store(state::STOPPED, Ordering::Release);
    }
    p.beat(&sh, None);
    link.ended();
    Ok((p.sink, setup))
}

fn logger_thread(sh: Arc<Shared>) -> Vec<FrameRecord> {
    let mut records = Vec::new();
    loop {
        let mut drained = false;
        while let Some(w) = sh.frames.pop() {
            records.push(FrameRecord::from_words(&w));
            drained = true;
        }
        for q in &sh.logs {
            while let Some(l) = q.pop() {
                eprintln!("notele-video: {}", log_code::format(l));
                drained = true;
            }
        }
        let dropped: u64 = sh.logs.iter().map(LogQueue::dropped).sum::<u64>() + sh.frames.dropped();
        sh.counters[counter::LOG_DROPPED].store(dropped, Ordering::Relaxed);
        if !drained && sh.aux_stop.load(Ordering::Acquire) {
            break;
        }
        if !drained {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    records
}

type RtResult = Result<RtSetup, CoreError>;
type OutResult = Result<(Sink, RtSetup), CoreError>;

struct RtThreads {
    capture: JoinHandle<RtResult>,
    mix: JoinHandle<RtResult>,
    output: JoinHandle<OutResult>,
}

struct Offline {
    cap: Capturer,
    mixer: Mixer,
    presenter: Presenter,
    wait_ns: u64,
}

/// Static facts about the run for the summary.
#[derive(Clone, Debug)]
pub struct RunInfo {
    pub mode: Mode,
    pub latency_frames: u32,
    pub lead_frames: u32,
    pub handoff_ticks: u64,
    pub raster: ImageSize,
    pub layout: PixelLayout,
    pub input_kind: &'static str,
    pub output_kind: &'static str,
    pub layer_source: &'static str,
}

/// One running video core.
pub struct VideoCore {
    shared: Arc<Shared>,
    info: RunInfo,
    threads: Option<RtThreads>,
    offline: Option<Offline>,
    logger: Option<JoinHandle<Vec<FrameRecord>>>,
    testrender: Option<JoinHandle<Result<(), String>>>,
    /// The control-socket thread (`video::control`), when configured.
    control: Option<JoinHandle<Result<(), CoreError>>>,
    control_socket: Option<std::path::PathBuf>,
    /// The input trace's writer, finished after the input is gone.
    trace: Option<InputTrace>,
    /// The RT monitor (D-075): the threads' grants, `[rt] input_threads`,
    /// the report `RT_STATUS` serves; stopped at finish.
    rt_monitor: Option<RtMonitor>,
}

/// Each own real-time thread's injected fault, in [`RT_THREADS`] order.
type RtFaults = [Option<Arc<FaultCell>>; 3];

/// Starts the RT monitor when `[rt]` asks for anything on a real-time run
/// (D-075), with the `SIGXCPU` handler installed first; returns it and each
/// own thread's injected fault (`[fault]`, qualification builds only).
fn start_rt_monitor(
    cfg: &Config,
    sys: Arc<dyn RtSys>,
) -> Result<(Option<RtMonitor>, RtFaults), CoreError> {
    let r = &cfg.rt;
    let requested = r.policy != RtPolicy::None || !r.cpus.is_empty() || r.lock_memory;
    let mut faults: RtFaults = [None, None, None];
    if cfg.mode != Mode::RealTime || !requested {
        return Ok((None, faults));
    }
    if r.policy != RtPolicy::None {
        notele_ipc::sys::install_xcpu_handler(XCPU_LINE)
            .map_err(|e| CoreError::Thread(format!("installing the SIGXCPU handler: {e}")))?;
    }
    let policy = match r.policy {
        RtPolicy::None => Policy::None,
        RtPolicy::Fifo => Policy::Fifo,
        RtPolicy::Rtkit => Policy::Rtkit,
    };
    let want = if r.policy == RtPolicy::None {
        0
    } else {
        u32::try_from(r.priority).unwrap_or(0)
    };
    let fault = match (&cfg.fault.rt, &cfg.fault.trigger) {
        (Some((thread, spec)), Some(trigger)) => {
            let cell = FaultCell::new(*spec);
            if let Some(i) = RT_THREADS.iter().position(|t| t == thread) {
                faults[i] = Some(Arc::clone(&cell));
            }
            Some(Fault {
                cell,
                thread: (*thread).to_owned(),
                trigger: trigger.clone(),
            })
        }
        _ => None,
    };
    let mcfg = MonitorConfig {
        prefix: "notele-video",
        thread_name: "notele-rtw".to_owned(),
        policy,
        required: r.require,
        own: RT_THREADS
            .iter()
            .map(|n| OwnSpec {
                name: (*n).to_owned(),
                want,
            })
            .collect(),
        external: r.input_threads.clone(),
        // Below the core's own threads; config validation keeps it >= 1.
        external_want: want.saturating_sub(1).max(1),
        fault,
    };
    let m = RtMonitor::start(mcfg, sys, None)
        .map_err(|e| CoreError::Thread(format!("spawning notele-rtw: {e}")))?;
    Ok((Some(m), faults))
}

fn spawn<T: Send + 'static>(
    name: &str,
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<JoinHandle<T>, CoreError> {
    std::thread::Builder::new()
        .name(name.to_owned())
        .spawn(f)
        .map_err(|e| CoreError::Thread(format!("spawning {name}: {e}")))
}

impl VideoCore {
    /// Creates the rings and the status block, preallocates every buffer
    /// and starts the threads.
    pub fn start(cfg: &Config, io: CoreIo) -> Result<VideoCore, CoreError> {
        Self::start_with(cfg, io, Arc::new(notele_ipc::rtmon::OsRt))
    }

    /// [`VideoCore::start`] with the RT monitor's host side given: the
    /// tests' seam for a fake `rtkit` and `/proc` (D-075).
    fn start_with(
        cfg: &Config,
        io: CoreIo,
        rt_sys: Arc<dyn RtSys>,
    ) -> Result<VideoCore, CoreError> {
        cfg.validate("config")?;
        let CoreIo {
            input,
            sink,
            source,
            trace,
        } = io;
        let run = RunId(now().0);
        let names = ShmNames::new(&cfg.shm_prefix)?;
        let ch = cfg.channel;
        let raster = input.format().raster;
        let layout = cfg.input.layout;
        let channels = usize::from(input.audio_format().map_or(0, |a| a.channels));
        let picture_bytes =
            notele_ipc::frame_ring::picture_bytes(layout, raster).ok_or_else(|| {
                CoreError::Unsupported(format!(
                    "raster {}x{} has no picture size",
                    raster.width, raster.height
                ))
            })?;
        let rate = FrameRate::P59_94;
        let (num, den) = rate.period_ns_ratio();
        let period_ns = num / den.max(1);

        // 1-4: shared memory.
        let spec = FrameRingSpec {
            channel: ch,
            layout,
            raster,
            slots: FRAME_RING_SLOTS,
            audio_capacity: (801 * channels as u32 * 4).max(4),
            anc_capacity: HOUSE_ANC_CAPACITY,
        };
        let fr_name = names.frame_ring(ch);
        let mut writer = FrameRingWriter::create(&fr_name, spec, run)?;
        writer.set_unlink_on_drop(true);
        let (layer, tiles_x, tiles_y) = if cfg.layers.source == LayerSource::None {
            (None, 0, 0)
        } else {
            let (tx, ty) = layer::tiles_for(raster).ok_or_else(|| {
                CoreError::Unsupported(format!(
                    "raster {}x{} is not whole layer tiles (SPEC §11.3)",
                    raster.width, raster.height
                ))
            })?;
            let lspec = LayerRingSpec {
                tile_count: tx * ty,
                tile_bytes: TILE_BYTES,
                ..LayerRingSpec::house(ch, TILE_BYTES)
            };
            let mut owner = LayerRingOwner::create(&names.layer_ring(ch), lspec, run)?;
            owner.set_unlink_on_drop(true);
            (Some(owner), tx, ty)
        };
        let (mut status, _attach) = StatusWriter::open_or_create(
            &names.status(ProcessRole::VideoCore, Some(ch)),
            ProcessRole::VideoCore,
            Some(ch),
        )?;
        status.set_unlink_on_drop(true);
        let mix_reader = FrameRingReader::open(&fr_name)?;
        let out_reader = FrameRingReader::open(&fr_name)?;

        // 5: buffers.
        let tile_count = (tiles_x * tiles_y) as usize;
        let mut black = vec![0u8; picture_bytes];
        match layout {
            PixelLayout::Planar16 => {
                notele_io::v210::fill_black_planar16(&mut black, raster.width, raster.height)
            }
            PixelLayout::V210 => {
                notele_io::v210::fill_black_v210(&mut black, raster.width, raster.height)
            }
        }
        let cap = Capturer {
            input,
            writer,
            layout,
            picture: vec![0u8; picture_bytes],
            audio: vec![0i32; AUDIO_SAMPLES_MAX],
            audio_bytes: vec![0u8; spec.audio_capacity as usize],
            // A fixed pool of ANC_MAX_PACKETS with 255-byte payloads for
            // every input (D-041 a): inputs push into it and it never
            // grows or frees on the capture thread (SPEC §3.4); packets
            // past it are refused and counted (`anc_dropped`).
            anc: avcodec::anc_pool(),
            anc_bytes: vec![0u8; HOUSE_ANC_CAPACITY as usize],
            anc_alarm: false,
            channels,
            prev_seq: None,
            period_ns,
            frames_limit: cfg.frames,
            trace: trace.as_ref().map(|t| t.trace.clone()),
        };
        let mixer = Mixer {
            reader: mix_reader,
            ring: RingBuf::new(&spec)?,
            layout,
            raster,
            picture: vec![0u8; picture_bytes],
            audio: vec![0i32; AUDIO_SAMPLES_MAX],
            layer,
            tiles_x,
            tiles_y,
            tile_bytes: vec![0u8; tile_count * TILE_BYTES as usize],
            words: vec![0u32; tile_count * TILE_WORDS],
        };
        let presenter = Presenter {
            sink,
            status,
            layout,
            picture: vec![0u8; picture_bytes],
            black,
            audio: vec![0i32; AUDIO_SAMPLES_MAX],
            audio_len: 0,
            anc_bytes: vec![0u8; HOUSE_ANC_CAPACITY as usize],
            anc: avcodec::anc_pool(),
            payload_last: None,
            fallback: Some((out_reader, RingBuf::new(&spec)?)),
            fallback_signal: signal::VALID,
            fallback_captured_at: 0,
            depth: 10,
            period_ns,
            timing_verdicts: cfg.mode == Mode::RealTime,
        };
        let mut shared = Shared::new(run, cfg.latency.frames(), picture_bytes);
        shared.source = source;
        // 6: the RT monitor, before any thread asks (D-075).
        let (rt_monitor, faults) = start_rt_monitor(cfg, rt_sys)?;
        shared.rt = rt_monitor.as_ref().map(RtMonitor::slots);
        let shared = Arc::new(shared);
        let handoff = cfg.handoff_ticks();
        let info = RunInfo {
            mode: cfg.mode,
            latency_frames: cfg.latency.frames(),
            lead_frames: cfg.output.lead_frames,
            handoff_ticks: handoff,
            raster,
            layout,
            input_kind: match cfg.input.kind {
                InputKind::Sim => "sim",
                InputKind::File => "file",
                InputKind::Ndi => "ndi",
            },
            output_kind: presenter.sink.kind_name(),
            layer_source: match cfg.layers.source {
                LayerSource::None => "none",
                LayerSource::Ring => "ring",
                LayerSource::Test => "test",
            },
        };

        // 7: threads.
        let logger = spawn("notele-log", {
            let sh = Arc::clone(&shared);
            move || logger_thread(sh)
        })?;
        let testrender = if cfg.layers.source == LayerSource::Test {
            let args = testrender::RenderArgs {
                frame_ring: fr_name.clone(),
                layer_ring: names.layer_ring(ch),
                spec: LayerRingSpec {
                    tile_count: tiles_x * tiles_y,
                    tile_bytes: TILE_BYTES,
                    ..LayerRingSpec::house(ch, TILE_BYTES)
                },
                raster,
                faults: cfg.test_render.clone(),
            };
            let sh = Arc::clone(&shared);
            Some(spawn("notele-testrender", move || {
                testrender::run_test_render(&args, &sh.aux_stop)
            })?)
        } else {
            None
        };
        let mut core = VideoCore {
            shared: Arc::clone(&shared),
            info,
            threads: None,
            offline: None,
            logger: Some(logger),
            testrender,
            control: None,
            control_socket: cfg.control.socket.clone(),
            trace,
            rt_monitor,
        };
        let link = |i: usize| RtLink {
            slots: shared.rt.clone(),
            index: i,
            fault: faults[i].clone(),
        };
        match cfg.mode {
            Mode::RealTime => {
                let clock = HostClock::new(MonoNs(now().0 + START_DELAY_NS), rate);
                let c = {
                    let sh = Arc::clone(&shared);
                    let cfg = cfg.clone();
                    let l = link(0);
                    spawn("notele-cap", move || capture_thread(cap, sh, clock, cfg, l))?
                };
                let m = {
                    let sh = Arc::clone(&shared);
                    let cfg = cfg.clone();
                    let l = link(1);
                    spawn("notele-mix", move || mix_thread(mixer, sh, handoff, cfg, l))?
                };
                let o = {
                    let sh = Arc::clone(&shared);
                    let cfg = cfg.clone();
                    let l = link(2);
                    spawn("notele-out", move || {
                        output_thread(presenter, sh, clock, handoff, cfg, l)
                    })?
                };
                core.threads = Some(RtThreads {
                    capture: c,
                    mix: m,
                    output: o,
                });
            }
            Mode::Offline => {
                core.offline = Some(Offline {
                    cap,
                    mixer,
                    presenter,
                    wait_ns: cfg.layers.offline_wait_ms.saturating_mul(1_000_000),
                });
            }
        }
        if let Some(path) = &cfg.control.socket {
            let h = super::control::spawn_control(path, core.control())?;
            core.set_control_thread(h);
        }
        Ok(core)
    }

    pub fn control(&self) -> CoreHandle {
        CoreHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    pub fn info(&self) -> &RunInfo {
        &self.info
    }

    /// The configured control socket path (the control thread binds it).
    pub fn control_socket(&self) -> Option<&std::path::Path> {
        self.control_socket.as_deref()
    }

    /// Installs the control-socket thread (`video::control`).
    pub fn set_control_thread(&mut self, h: JoinHandle<Result<(), CoreError>>) {
        self.control = Some(h);
    }

    /// Offline mode: one frame after another on this thread.
    fn run_offline(off: &mut Offline, sh: &Shared) -> Result<(), CoreError> {
        sh.state.store(state::RUNNING, Ordering::Release);
        if let Some(t) = &off.cap.trace {
            t.register_current_thread("notele-offline");
        }
        let mut n = 0u64;
        let r = loop {
            if sh.should_abort() {
                break Ok(());
            }
            match off.cap.step(n, sh) {
                Ok(CaptureStep::End) => break Ok(()),
                Ok(CaptureStep::Published) => {}
                Err(e) => break Err(e),
            }
            let until = MonoNs(now().0.saturating_add(off.wait_ns));
            let m = match off.mixer.mix_frame(n, sh, LayerWait::Until(until)) {
                Ok(m) => m,
                Err(e) => break Err(e),
            };
            off.mixer.store(&m, &sh.out[0]);
            sh.mix_table.store(&MixNoteValues {
                frame: n,
                captured_at: m.captured_at.0,
                layer_result: m.layer_result,
                mix_start: m.mix_start.0,
                mix_end: m.mix_end.0,
                signal: m.signal,
            });
            let t = now();
            present_tick(&mut off.presenter, sh, n, n, t, t, Some(&sh.out[0]));
            n += 1;
        };
        sh.finish_capture(n);
        match r {
            Ok(()) => {
                sh.state.store(state::STOPPED, Ordering::Release);
                off.presenter.beat(sh, None);
                Ok(())
            }
            Err(e) => {
                sh.fail();
                off.presenter.beat(sh, None);
                Err(e)
            }
        }
    }

    fn join<T>(h: JoinHandle<Result<T, CoreError>>, name: &str) -> Result<T, CoreError> {
        h.join()
            .map_err(|_| CoreError::Thread(format!("{name} panicked")))?
    }

    /// Joins the threads, finishes the output and builds the summary. The
    /// first error wins; the other threads are still stopped and joined.
    pub fn wait(mut self) -> Result<RunSummary, CoreError> {
        let sh = Arc::clone(&self.shared);
        let mut first_err: Option<CoreError> = None;
        let mut rt_setups: Vec<(String, String)> = Vec::new();
        let mut sink: Option<Sink> = None;
        if let Some(t) = self.threads.take() {
            match Self::join(t.capture, "notele-cap") {
                Ok(s) => rt_setups.push(("notele-cap".into(), s.to_string())),
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            };
            match Self::join(t.mix, "notele-mix") {
                Ok(s) => rt_setups.push(("notele-mix".into(), s.to_string())),
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            };
            match Self::join(t.output, "notele-out") {
                Ok((s, setup)) => {
                    rt_setups.push(("notele-out".into(), setup.to_string()));
                    sink = Some(s);
                }
                Err(e) => {
                    first_err.get_or_insert(e);
                }
            };
        } else if let Some(mut off) = self.offline.take() {
            if let Err(e) = Self::run_offline(&mut off, &sh) {
                first_err.get_or_insert(e);
            }
            sink = Some(off.presenter.sink);
        }
        sh.aux_stop.store(true, Ordering::Release);
        let rt_final = self.rt_monitor.take().map(|m| {
            let r = m.slots().latest();
            m.stop();
            r
        });
        let records = match self.logger.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            _ => Vec::new(),
        };
        let mut notes = Vec::new();
        if let Some(r) = rt_final {
            notes.push(format!(
                "rt: state {} at the end: {}",
                r.state.as_str(),
                r.summary()
            ));
        }
        if let Some(h) = self.testrender.take() {
            match h.join() {
                Ok(Ok(())) => {}
                Ok(Err(e)) => notes.push(format!("test render: {e}")),
                Err(_) => notes.push("test render thread panicked".into()),
            }
        }
        if let Some(h) = self.control.take()
            && let Err(e) = Self::join(h, "notele-ctl")
        {
            first_err.get_or_insert(e);
        }
        let report: SinkReport = match sink.map(|s| s.finish(FINISH_TIMEOUT)) {
            Some(Ok(r)) => r,
            Some(Err(e)) => {
                first_err.get_or_insert(CoreError::Io(e));
                SinkReport::default()
            }
            None => SinkReport::default(),
        };
        notes.extend(report.notes);
        if let Some(src) = &sh.source {
            notes.extend(src.notes());
        }
        // The capture thread has ended and dropped the input: the last
        // records are in the queue. Finished last, so the file has them.
        if let Some(t) = self.trace.take() {
            let path = t.writer.path().display().to_string();
            match t.writer.finish() {
                Ok(s) => notes.push(format!("input trace {path}: {s}")),
                Err(e) => notes.push(format!("input trace {path}: not finished cleanly: {e}")),
            }
        }
        if let Some(e) = first_err {
            return Err(e);
        }
        let end = sh.end_frame.load(Ordering::Acquire);
        Ok(super::report::summarize(SummaryInputs {
            info: self.info.clone(),
            run: sh.run,
            frames_in: if end == u64::MAX { 0 } else { end },
            counters: sh.counters(),
            mix_buffer_busy: sh.mix_buffer_busy.load(Ordering::Relaxed),
            out_buffer_claimed: sh.out_buffer_claimed.load(Ordering::Relaxed),
            anc_dropped: sh.anc_dropped.load(Ordering::Relaxed),
            records,
            check: report.check,
            rt_setups,
            notes,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::time::{MIN_LATENCY_FRAMES, OutputLatency};

    /// The capacity rule behind `OUT_BUFFERS`, checked for every legal
    /// `(latency_frames, lead_frames)` pair: the buffer of any frame the
    /// mixer can be on differs from the buffer the output presents. With
    /// `OUT_BUFFERS = 4` (the value before review round 4) this test fails
    /// at `latency_frames = 5, lead_frames = 0` (handoff 5), and so would the
    /// `const` assertion next to the constant.
    #[test]
    fn out_buffers_exceed_every_legal_handoff() {
        assert_eq!(MAX_HANDOFF_TICKS, 5);
        assert!(OUT_BUFFERS >= MAX_HANDOFF_TICKS as usize + 2);
        let mut pairs = 0;
        for l in MIN_LATENCY_FRAMES..=MAX_LATENCY_FRAMES {
            for lead in (0..l).filter(|lead| lead + 1 < l) {
                let mut cfg = Config {
                    latency: OutputLatency::new(l).expect("legal latency"),
                    ..Config::default()
                };
                cfg.output.lead_frames = lead;
                let handoff = cfg.handoff_ticks();
                assert!(handoff <= MAX_HANDOFF_TICKS, "L{l}/lead{lead}");
                // Output at tick n presents frame n - handoff; the mixer is
                // on some m in (n - handoff, n + 1].
                for n in handoff..handoff + 4 * OUT_BUFFERS as u64 {
                    let presenting = (n - handoff) % OUT_BUFFERS as u64;
                    for m in (n - handoff + 1)..=(n + 1) {
                        assert_ne!(
                            m % OUT_BUFFERS as u64,
                            presenting,
                            "L{l}/lead{lead}: tick {n} presents frame {} while the mixer is on {m}",
                            n - handoff
                        );
                    }
                }
                pairs += 1;
            }
        }
        assert_eq!(pairs, 9, "3/0 3/1 4/0 4/1 4/2 5/0 5/1 5/2 5/3");
    }

    #[test]
    fn log_lines_name_the_capture_kind_and_the_claimed_buffer() {
        // The capture `Err` arm of `Capturer::step` bumps `INPUT_NO_SIGNAL`
        // only and leaves the kind in this line (the sim input cannot fail
        // `capture`, so the arm itself has no end-to-end test here).
        assert_eq!(
            log_code::format([log_code::CAPTURE_ERROR, 7, 3, 0]),
            "capture error on frame 7 (kind 3); published no-signal"
        );
        assert_eq!(counter::NAMES[counter::OUTPUT_ERRORS], "output_errors");
        assert_eq!(counter::NAMES[counter::INPUT_NO_SIGNAL], "input_no_signal");
        assert_eq!(
            log_code::format([log_code::OUT_BUFFER_CLAIMED, 9, 4, 0]),
            "tick 9: frame 4 buffer claimed by the mixer, clean frame"
        );
    }

    /// A12: every dropped packet is counted; the alarm line is raised on
    /// the first frame of an episode and re-armed by a frame without drops.
    #[test]
    fn anc_drops_are_counted_and_alarmed_once_per_episode() {
        let sh = Shared::new(RunId(1), 3, 16);
        let mut raised = false;
        let logs = |sh: &Shared| {
            let mut v = Vec::new();
            while let Some(l) = sh.logs[LOG_CAP].pop() {
                v.push(l);
            }
            v
        };
        anc_drop_alarm(&mut raised, 10, &sh, 0, 0);
        assert!(logs(&sh).is_empty());
        anc_drop_alarm(&mut raised, 11, &sh, 6, 2);
        anc_drop_alarm(&mut raised, 12, &sh, 6, 0);
        assert_eq!(logs(&sh), vec![[log_code::ANC_DROPPED, 11, 6, 2]]);
        anc_drop_alarm(&mut raised, 13, &sh, 0, 0);
        anc_drop_alarm(&mut raised, 14, &sh, 0, 1);
        assert_eq!(logs(&sh), vec![[log_code::ANC_DROPPED, 14, 0, 1]]);
        assert_eq!(sh.anc_dropped.load(Ordering::Relaxed), 6 + 2 + 6 + 1);
        let line = log_code::format([log_code::ANC_DROPPED, 11, 6, 2]);
        assert!(
            line.starts_with("ALARM ancillary data dropped on frame 11"),
            "{line}"
        );
        assert!(line.contains("6 packets past the 64-packet pool, 2 past the ring payload"));
    }

    #[test]
    fn status_payload_round_trips_and_rejects_other_layouts() {
        let e = status_payload::Extra {
            anc_dropped: 7,
            mix_buffer_busy: 1,
            out_buffer_claimed: u64::MAX,
        };
        let b = status_payload::encode(&e);
        assert_eq!(b.len(), status_payload::LEN);
        assert_eq!(&b[..4], b"NVX1");
        assert_eq!(status_payload::decode(&b), Some(e));
        assert_eq!(status_payload::decode(&b[..b.len() - 1]), None);
        let mut other = b;
        other[0] = b'X';
        assert_eq!(status_payload::decode(&other), None);
    }

    /// R1 through the real start path (review round 1 of D-075): with a
    /// fake rtkit and `/proc`, the core's three grants hold and the input's
    /// `ndir:video` is refused. In both `require` modes the core starts,
    /// keeps running and answers `RT_STATUS` with `incomplete`; only
    /// `required` differs. With rtkit refusing the core's own threads as
    /// well, `require = true` still does not stop it (D-075's go-live
    /// posture; D-035's start-up refusal is kept for `fifo`).
    #[test]
    fn a_refused_input_grant_keeps_the_core_running_and_reports_incomplete() {
        use super::super::control::{command, request_once, result};
        use notele_ipc::rtmon::{Outcome, State, fake::FakeRt};
        // (require, rtkit refuses the core's own threads too)
        for (required, own_refused) in [(true, false), (false, false), (true, true)] {
            let fake = FakeRt::new(u64::from(std::process::id()));
            fake.with(|s| {
                s.now = None;
                s.refuse_current = own_refused;
            });
            fake.spawn(9001, "ndir:video");
            fake.with(|s| {
                s.refuse.insert(9001);
            });
            let tag = format!("rtseam{}{}", u8::from(required), u8::from(own_refused));
            let sock = std::env::temp_dir().join(format!("ntl-{tag}-{}.sock", std::process::id()));
            let mut cfg = Config {
                shm_prefix: format!(
                    "r{}{}{:03}",
                    u8::from(required),
                    u8::from(own_refused),
                    std::process::id() % 1000
                ),
                ..Config::default()
            };
            cfg.input.raster = notele_core::geometry::ImageSize {
                width: 96,
                height: 72,
            };
            cfg.output.kind = super::super::config::OutputKind::Null;
            cfg.control.socket = Some(sock.clone());
            cfg.rt.policy = RtPolicy::Rtkit;
            cfg.rt.priority = 20;
            cfg.rt.require = required;
            cfg.rt.input_threads = vec!["ndir:video".into()];
            let io = io_from_config(&cfg).unwrap();
            let sys: Arc<dyn RtSys> = fake.clone();
            let core = VideoCore::start_with(&cfg, io, sys).unwrap();
            let handle = core.control();
            let t0 = std::time::Instant::now();
            let report = loop {
                let r = request_once(&sock, command::RT_STATUS, None, Duration::from_secs(2));
                if let Ok(r) = r
                    && r.result == result::OK
                    && let Some(rt) = r.rt
                    && rt.state != State::Starting
                    && rt.threads.iter().all(|t| t.outcome != Outcome::Pending)
                {
                    break rt;
                }
                assert!(t0.elapsed() < Duration::from_secs(10), "no RT report");
                std::thread::sleep(Duration::from_millis(50));
            };
            assert_eq!(report.state, State::Incomplete, "{report:?}");
            assert_eq!(report.required, required);
            for n in RT_THREADS {
                let t = report.threads.iter().find(|t| t.name == n).unwrap();
                let want = if own_refused {
                    Outcome::Refused
                } else {
                    Outcome::Granted
                };
                assert_eq!(t.outcome, want, "{t:?}");
                assert_eq!(t.want, 20);
            }
            let input = report
                .threads
                .iter()
                .find(|t| t.name == "ndir:video")
                .unwrap();
            assert_eq!(
                (input.tid, input.want, input.outcome),
                (9001, 19, Outcome::Refused)
            );
            // Still running, not stopped by the refusal.
            std::thread::sleep(Duration::from_millis(200));
            assert_eq!(handle.state(), state::RUNNING);
            let lines = fake.take_lines();
            assert!(
                lines.iter().any(
                    |l| l.starts_with("notele-video: rt: thread notele-cap tid ")
                        && l.contains(if own_refused {
                            " refused - rtkit rr denied: rtkit: refused"
                        } else {
                            " granted - rtkit rr ok"
                        })
                ),
                "{lines:?}"
            );
            assert!(
                lines
                    .iter()
                    .any(|l| l.starts_with("notele-video: rt: state incomplete")),
                "{lines:?}"
            );
            handle.stop();
            let summary = core.wait().unwrap();
            assert!(
                summary
                    .notes
                    .iter()
                    .any(|n| n.starts_with("rt: state incomplete at the end")),
                "{:?}",
                summary.notes
            );
        }
    }
}
