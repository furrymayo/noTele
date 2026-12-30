//! The video core's live NDI input (card M4-07; docs/SPEC.md §5.1, §6.1,
//! §6.4, §12.3, §15 V2 and V3; D-017, D-019, D-039).
//!
//! [`LiveInput`] is the `VideoInput` behind `input.kind = "ndi"`;
//! [`SourceHandle`] is its control side (selection, discovery, status), held
//! by the video core for its control socket (SPEC §13.4) and by the binary
//! for its report. The two are made together by [`LiveInput::new`].
//!
//! **Pacing (SPEC §5.1): a frame synchroniser.** NDI has no house
//! reference. The video core calls `capture` once per host tick; the input
//! keeps the frames the receiver has delivered in a short queue and hands
//! out the oldest. Delivery starts once [`PRIME_FRAMES`] are queued and the
//! queue is capped at [`QUEUE_CAP`], so with the sender and the host at the
//! same nominal rate two or three frames are queued at tick time, a frame
//! leaves two to three periods after it arrived (33-50 ms of input delay,
//! constant, reported) and arrival jitter of up to a period moves nothing.
//! The depth is also what lets each frame carry its own audio: a live
//! sender's audio for a frame's time span is complete only at the end of
//! that span. A sender a little faster than the host fills the queue past
//! the cap and the oldest frame is discarded (a gap in `device_sequence`,
//! counted); a little slower empties it, the last picture is repeated
//! (counted) and the queue primes again. A sender that stops is repeated for
//! [`LiveOptions::hold_frames`] ticks, then `NoSignal` (§15 V2), and comes
//! back by itself when frames resume. `capture` never waits: it takes what
//! the receiver has queued and returns, so the mix window of §5.3 holds and
//! no timed wait runs on the capture thread.
//!
//! **Selection (§12.3).** The sender is chosen at run time, by name or
//! address, before or during the run. Receivers are opened and closed on a
//! worker thread (`notele-ndi`), never on the capture thread; the capture
//! thread only ever takes a lock the worker holds for a pointer swap.
//! Between two receivers frames are `NoSignal`. A receiver that fails
//! (connect timeout, the plugin's error) is reopened after
//! [`RECONNECT_AFTER`] until another source is selected.
//!
//! **Format (§6.1, §15 V3).** Every frame is judged ([`judge`]); 8-bit UYVY
//! is widened and labelled `source_bit_depth = 8`, 10-bit passes; anything
//! else is `WrongFormat` with no picture, and recovers on its own.
//!
//! **Audio (§6.4).** The sender's F32 interleaved audio at 48 kHz is
//! converted to 24-bit left-justified `i32`, mapped onto the channel count
//! the core was started with (extra sender channels dropped, missing ones
//! silent) and kept on a 48 kHz sample grid anchored at the first audio
//! timestamp. Each delivered frame takes the samples whose time falls in
//! its own presentation window, which is the 800/801 cadence by
//! construction; samples older than the frame are skipped and counted, a
//! window the sender has not filled yet is an underrun (fewer samples,
//! counted). Audio at another rate or format is counted and refused, not
//! resampled. NDI carries no SMPTE ancillary data: `anc` is always empty.
//!
//! **Runtime optional.** Without the plugin or the runtime the input is
//! made, every frame is `NoSignal`, `select` fails with "NDI unavailable" and
//! the notes say so; the video core runs (§12.3). A GStreamer test pipeline
//! can stand in for a sender ([`SourceHandle::select_test`]) so the whole
//! capture path is provable on a host without NDI; it is labelled "not NDI".

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use notele_core::time::MonoNs;
use notele_core::video::{AudioFormat, PixelLayout, VideoFormat};

use super::{
    Availability, Facts, NdiSender, OpenOptions, Samples, SenderRef, availability, check,
    copy_picture, described, judge, senders_of, start_finder,
};
use crate::file::{FORMAT, FRAME_BYTES, StreamFormat, frame_index_at, frame_pts_ns};
use crate::trace::{Trace, TraceStage, pull};
use crate::{CaptureInfo, FrameBufMut, IoError, SignalStatus, VideoInput};

/// A failed receiver is reopened this long after the failure.
pub const RECONNECT_AFTER: Duration = Duration::from_secs(1);
/// Frames queued before delivery starts (the synchroniser's fill; see the
/// module documentation).
pub const PRIME_FRAMES: usize = 2;
/// Frames kept at tick time before the oldest is discarded.
pub const QUEUE_CAP: usize = 3;
/// How often the worker looks at the receiver's bus.
const WORKER_POLL: Duration = Duration::from_millis(100);
/// Frames the video appsink holds before dropping the oldest.
const VIDEO_QUEUE: u32 = 4;
/// Audio buffers the audio appsink holds before dropping the oldest.
const AUDIO_QUEUE: u32 = 32;
/// The audio FIFO holds at most this many frames' worth of samples.
const AUDIO_FIFO_FRAMES: usize = 8;
/// Samples per channel per frame, at most.
const MAX_SAMPLES_PER_FRAME: usize = 801;
/// The sample rate the house audio runs at (SPEC §6.4).
const HOUSE_RATE: u64 = 48_000;
/// Audio timestamp slack treated as contiguous (1 ms).
const AUDIO_SLACK_SAMPLES: u64 = 48;
const NS_PER_S: u64 = 1_000_000_000;

/// Options of [`LiveInput::new`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveOptions {
    /// The name this receiver shows on the network.
    pub receiver_name: String,
    /// Ticks the last picture is repeated before `NoSignal`.
    pub hold_frames: u32,
    /// Audio channels delivered per frame (0 = no audio).
    pub audio_channels: u16,
    /// How long the first frame of a receiver may take.
    pub connect_timeout: Duration,
    /// The input trace (D-069 b): probes on every receiver this input
    /// opens (`recv`, `demux`, `sink`) and a `pull` record per capture.
    /// `None` adds nothing.
    pub trace: Option<Trace>,
}

impl Default for LiveOptions {
    fn default() -> Self {
        LiveOptions {
            receiver_name: "noTele video core".into(),
            hold_frames: 2,
            audio_channels: 2,
            connect_timeout: Duration::from_secs(10),
            trace: None,
        }
    }
}

/// Counters of the live input, all monotonic from `new`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LiveCounts {
    /// Valid frames delivered (new pictures).
    pub frames: u64,
    pub frames_8bit: u64,
    pub frames_10bit: u64,
    /// Ticks that repeated the last picture.
    pub repeats: u64,
    /// Ticks reported `NoSignal`.
    pub no_signal: u64,
    /// Ticks reported `WrongFormat`.
    pub wrong_format: u64,
    /// Queued frames discarded because the queue was over its depth.
    pub discarded: u64,
    /// Jumps of more than one frame in the sender's own timestamps, counted
    /// as frames arrive, before the synchroniser's discards (`discarded`):
    /// the sender's own gaps, or frames the receiver's sink dropped while
    /// the capture thread was away for more than four frames (D-070).
    pub sender_gaps: u64,
    /// Audio buffers received.
    pub audio_buffers: u64,
    /// Frames delivered with fewer samples than their window (not arrived).
    pub audio_underruns: u64,
    /// Samples (per channel) older than the delivered frame, skipped.
    pub audio_skipped: u64,
    /// Samples (per channel) dropped because the FIFO was full.
    pub audio_overrun_samples: u64,
    /// Gaps in the sender's audio timestamps, filled with silence.
    pub audio_gaps: u64,
    /// Audio timestamps that went backwards (FIFO reset).
    pub audio_resets: u64,
    /// Audio buffers refused (not F32 interleaved at 48 kHz).
    pub audio_refused: u64,
    /// `select` calls that reached the worker.
    pub selects: u64,
    /// Receiver errors seen on the bus or at open.
    pub receiver_errors: u64,
    /// Receivers reopened after an error.
    pub reconnects: u64,
    /// Ticks that found the receiver being swapped (reported `NoSignal`).
    pub swap_busy: u64,
}

macro_rules! counters {
    ($($f:ident),* $(,)?) => {
        #[derive(Default)]
        struct Counters { $($f: AtomicU64,)* }
        impl Counters {
            fn snapshot(&self) -> LiveCounts {
                LiveCounts { $($f: self.$f.load(Ordering::Relaxed),)* }
            }
        }
    };
}
counters!(
    frames,
    frames_8bit,
    frames_10bit,
    repeats,
    no_signal,
    wrong_format,
    discarded,
    sender_gaps,
    audio_buffers,
    audio_underruns,
    audio_skipped,
    audio_overrun_samples,
    audio_gaps,
    audio_resets,
    audio_refused,
    selects,
    receiver_errors,
    reconnects,
    swap_busy,
);

fn add(c: &AtomicU64, n: u64) {
    c.fetch_add(n, Ordering::Relaxed);
}

/// What the control side can see of the input.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LiveStatus {
    /// The selected sender, as given.
    pub selected: Option<String>,
    /// A receiver for the selection is running.
    pub receiving: bool,
    /// The last format the sender delivered, GStreamer's caps string.
    pub last_format: Option<String>,
    /// Every way the last format differs from the house format; empty when
    /// it is accepted.
    pub last_problems: Vec<String>,
    /// The last receiver error, if any.
    pub last_error: Option<String>,
}

/// The sinks of the running receiver, as the capture thread sees them.
#[derive(Clone)]
struct Sinks {
    /// Changes with every receiver, so the capture side can drop what it
    /// still holds from the old one.
    id: u64,
    video: gst_app::AppSink,
    audio: gst_app::AppSink,
}

/// One running receiver, owned by the worker.
struct Receiver {
    pipeline: gst::Pipeline,
    sinks: Sinks,
}

fn make_sinks(id: u64) -> Sinks {
    let video = gst_app::AppSink::builder()
        .name("video")
        .sync(false)
        .async_(false)
        .max_buffers(VIDEO_QUEUE)
        .drop(true)
        .enable_last_sample(false)
        .build();
    let audio = gst_app::AppSink::builder()
        .name("audio")
        .sync(false)
        .async_(false)
        .max_buffers(AUDIO_QUEUE)
        .drop(true)
        .enable_last_sample(false)
        .build();
    Sinks { id, video, audio }
}

impl Receiver {
    fn open(source: &Feed, opts: &LiveOptions, id: u64) -> Result<Receiver, IoError> {
        match source {
            Feed::Ndi(sender) => Receiver::open_ndi(sender, opts, id),
            Feed::Test(desc) => Receiver::open_test(desc, id, opts.trace.as_ref()),
        }
    }

    fn open_ndi(sender: &SenderRef, opts: &LiveOptions, id: u64) -> Result<Receiver, IoError> {
        let sinks = make_sinks(id);
        let open = OpenOptions {
            connect_timeout: opts.connect_timeout,
            // Never end the stream on a silent sender: it may come back.
            frame_timeout: Duration::ZERO,
            receiver_name: opts.receiver_name.clone(),
            ..OpenOptions::default()
        };
        let pipeline = super::open_receiver(
            sender,
            &open,
            &sinks.video,
            super::AudioTap::Deliver(sinks.audio.clone()),
            opts.trace.as_ref(),
        )?;
        Ok(Receiver { pipeline, sinks })
    }

    /// A GStreamer test pipeline standing in for a sender, **not NDI**:
    /// `desc` is a gst-launch description with its raw video ending in
    /// `! appsink name=notele_video` and, optionally, raw audio ending in
    /// `! appsink name=notele_audio` ([`TEST_SINK_VIDEO`],
    /// [`TEST_SINK_AUDIO`] are the sink settings to use).
    fn open_test(desc: &str, id: u64, trace: Option<&Trace>) -> Result<Receiver, IoError> {
        crate::file::init()?;
        let bad = |e: &dyn std::fmt::Display| IoError::Device(format!("test source '{desc}': {e}"));
        let pipeline = gst::parse::launch(desc)
            .map_err(|e| bad(&e))?
            .downcast::<gst::Pipeline>()
            .map_err(|_| bad(&"not a pipeline"))?;
        let sink = |name: &str| {
            pipeline
                .by_name(name)
                .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
        };
        let video = sink("notele_video").ok_or_else(|| bad(&"no appsink named notele_video"))?;
        // Without an audio sink in the description an idle one stands in, so
        // the capture path is the same.
        let audio = sink("notele_audio").unwrap_or_else(|| make_sinks(id).audio);
        // A test source has no ndisrc: only the appsink's arrival is traced.
        if let Some(t) = trace
            && let Some(p) = video.static_pad("sink")
        {
            crate::file::add_trace_probe(
                &p,
                t,
                TraceStage::Sink,
                crate::file::ProbeA::Pts,
                None,
                "test source (not NDI): the video appsink's arrival",
            );
        }
        if pipeline.set_state(gst::State::Playing).is_err() {
            let e = pipeline
                .bus()
                .and_then(|b| crate::file::pending_error(&b))
                .unwrap_or_else(|| bad(&"refused to start"));
            let _ = pipeline.set_state(gst::State::Null);
            return Err(e);
        }
        Ok(Receiver {
            pipeline,
            sinks: Sinks { id, video, audio },
        })
    }

    /// The first error the receiver posted, if any.
    fn error(&self) -> Option<IoError> {
        self.pipeline
            .bus()
            .and_then(|b| crate::file::pending_error(&b))
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

enum Cmd {
    Select(Option<Feed>),
    Stop,
}

/// What a receiver is opened on.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Feed {
    Ndi(SenderRef),
    /// A GStreamer test pipeline (see [`Receiver::open_test`]); never NDI.
    Test(String),
}

impl Feed {
    fn describe(&self) -> String {
        match self {
            Feed::Ndi(s) => s.describe(),
            Feed::Test(d) => format!("test source (not NDI): {d}"),
        }
    }
}

/// The appsink settings a test description must use for its video
/// ([`SourceHandle::select_test`]).
pub const TEST_SINK_VIDEO: &str = "appsink name=notele_video sync=false async=false max-buffers=4 drop=true enable-last-sample=false";
/// The appsink settings a test description must use for its audio.
pub const TEST_SINK_AUDIO: &str = "appsink name=notele_audio sync=false async=false max-buffers=32 drop=true enable-last-sample=false";

struct Shared {
    availability: Availability,
    opts: LiveOptions,
    /// The running receiver's sinks; the worker swaps them (a pointer
    /// swap under the lock), `capture` reads them with `try_lock`.
    sinks: Mutex<Option<Sinks>>,
    status: Mutex<LiveStatus>,
    /// The caps of the last judged frame, handed over by the capture thread
    /// (`try_lock`, a refcount); [`SourceHandle::status`] turns them into
    /// words on its own thread.
    last_caps: Mutex<Option<gst::Caps>>,
    /// The persistent discovery (SPEC §12.3), started by the first list and
    /// kept running so a later list answers at once.
    finder: Mutex<Option<Finder>>,
    counts: Counters,
    cmd: Mutex<Option<mpsc::Sender<Cmd>>>,
}

/// A running NDI device provider and when it started.
struct Finder {
    provider: gst::DeviceProvider,
    started: Instant,
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Ok(mut f) = self.finder.lock()
            && let Some(f) = f.take()
        {
            f.provider.stop();
        }
    }
}

impl Shared {
    fn with_status(&self, f: impl FnOnce(&mut LiveStatus)) {
        if let Ok(mut s) = self.status.lock() {
            f(&mut s);
        }
    }

    fn unavailable(&self) -> Result<(), IoError> {
        match &self.availability {
            Availability::Unavailable(why) => {
                Err(IoError::Device(format!("NDI unavailable: {why}")))
            }
            Availability::Available { .. } => Ok(()),
        }
    }
}

/// The control side of a [`LiveInput`]: cheap to clone, usable from any
/// thread. Everything here may wait and allocate (nothing is for an RT
/// thread).
#[derive(Clone)]
pub struct SourceHandle {
    shared: Arc<Shared>,
}

impl SourceHandle {
    pub fn availability(&self) -> &Availability {
        &self.shared.availability
    }

    /// Selects `source` (`None` = no sender: `NoSignal` from now on). The
    /// switch happens on the worker thread; this returns at once. Fails when
    /// NDI is unavailable or the input is gone.
    pub fn select(&self, source: Option<SenderRef>) -> Result<(), IoError> {
        self.shared.unavailable()?;
        self.send(Cmd::Select(source.map(Feed::Ndi)))
    }

    /// Selects a GStreamer test pipeline in place of a sender (**not NDI**;
    /// see [`TEST_SINK_VIDEO`]). Works without the NDI runtime: it proves
    /// the capture path, re-selection and the output timing on any host.
    pub fn select_test(&self, description: &str) -> Result<(), IoError> {
        self.send(Cmd::Select(Some(Feed::Test(description.to_owned()))))
    }

    fn send(&self, cmd: Cmd) -> Result<(), IoError> {
        let tx = self
            .shared
            .cmd
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .ok_or(IoError::Disconnected)?;
        tx.send(cmd).map_err(|_| IoError::Disconnected)
    }

    /// Discovery (SPEC §12.3) without waiting: starts the finder on the
    /// first call (it keeps running for the life of the input) and returns
    /// the senders it knows now and how long it has been looking. Safe on
    /// the control thread: it never sleeps (D-039 d).
    pub fn discover(&self) -> Result<(Vec<NdiSender>, Duration), IoError> {
        self.shared.unavailable()?;
        let mut g = self
            .shared
            .finder
            .lock()
            .map_err(|_| IoError::Device("NDI finder lock poisoned".into()))?;
        if g.is_none() {
            *g = Some(Finder {
                provider: start_finder()?,
                started: Instant::now(),
            });
        }
        let Some(f) = g.as_ref() else {
            return Err(IoError::Device("NDI finder not running".into()));
        };
        Ok((senders_of(&f.provider), f.started.elapsed()))
    }

    /// Discovery that waits until the finder has had `wait` (a blocking
    /// convenience for tools and tests; the control socket uses
    /// [`SourceHandle::discover`] and answers later instead).
    pub fn list(&self, wait: Duration) -> Result<Vec<NdiSender>, IoError> {
        let (senders, had) = self.discover()?;
        if had >= wait {
            return Ok(senders);
        }
        std::thread::sleep(wait - had);
        Ok(self.discover()?.0)
    }

    /// What the control side can see; the words about the last format are
    /// made here, on the caller's thread, from the caps the capture thread
    /// handed over.
    pub fn status(&self) -> LiveStatus {
        let mut s = self
            .shared
            .status
            .lock()
            .map(|s| s.clone())
            .unwrap_or_default();
        let caps = self.shared.last_caps.lock().ok().and_then(|g| g.clone());
        if let Some(caps) = caps {
            s.last_format = Some(caps.to_string());
            s.last_problems = match StreamFormat::from_caps(&caps) {
                Ok(f) => judge(&f).err().unwrap_or_default(),
                Err(e) => vec![e.to_string()],
            };
        }
        s
    }

    pub fn counts(&self) -> LiveCounts {
        self.shared.counts.snapshot()
    }

    /// Lines for a run report: what the input was, in the words SPEC §12.3
    /// and D-017 ask for.
    pub fn notes(&self) -> Vec<String> {
        let c = self.counts();
        let s = self.status();
        let mut out = Vec::new();
        let depth = match (c.frames_8bit, c.frames_10bit) {
            (0, 0) => "no picture received".to_owned(),
            (_, 0) => "8-bit source (widened c10 = c8 * 4, D-017)".to_owned(),
            (0, _) => "10-bit source".to_owned(),
            (a, b) => format!("mixed depth: {a} frames 8-bit, {b} frames 10-bit"),
        };
        match &self.shared.availability {
            Availability::Unavailable(why) => {
                out.push(format!(
                    "input: NDI unavailable ({why}); source {}; {depth}",
                    s.selected.as_deref().unwrap_or("none selected")
                ));
            }
            Availability::Available { plugin_version } => {
                out.push(format!(
                    "input: NDI, {depth} (plugin {plugin_version}); source {}; last format {}",
                    s.selected.as_deref().unwrap_or("none selected"),
                    s.last_format.as_deref().unwrap_or("none")
                ));
            }
        }
        out.push(format!(
            "ndi input: {} frames ({} 8-bit, {} 10-bit), {} repeats, {} no-signal, {} wrong-format, {} discarded, {} sender gaps, {} selects, {} receiver errors, {} reconnects, {} swap-busy; synchroniser fill {PRIME_FRAMES}, cap {QUEUE_CAP} (2-3 frames of input delay)",
            c.frames,
            c.frames_8bit,
            c.frames_10bit,
            c.repeats,
            c.no_signal,
            c.wrong_format,
            c.discarded,
            c.sender_gaps,
            c.selects,
            c.receiver_errors,
            c.reconnects,
            c.swap_busy
        ));
        out.push(format!(
            "ndi audio: {} buffers, {} underruns, {} skipped samples, {} overrun samples, {} gaps, {} resets, {} refused; no ancillary data over NDI (SPEC §6.4)",
            c.audio_buffers,
            c.audio_underruns,
            c.audio_skipped,
            c.audio_overrun_samples,
            c.audio_gaps,
            c.audio_resets,
            c.audio_refused
        ));
        if !s.last_problems.is_empty() {
            out.push(format!(
                "ndi last format refused: {}",
                s.last_problems.join("; ")
            ));
        }
        if let Some(e) = &s.last_error {
            out.push(format!("ndi last receiver error: {e}"));
        }
        out
    }
}

/// The last judgement, kept while the caps do not change so a steady stream
/// does nothing per frame. Holds no Rust heap data: it is made on the
/// capture thread (D-039 g).
struct Judged {
    /// A reference to the caps (GStreamer refcount, no copy).
    caps: gst::Caps,
    /// The parsed caps the picture is mapped with.
    vinfo: gst_video::VideoInfo,
    /// How the samples are taken; `None` = refused.
    samples: Option<Samples>,
    /// What [`SignalStatus::WrongFormat`] carries when refused.
    wrong: VideoFormat,
}

/// Sender audio on a 48 kHz grid.
struct AudioGrid {
    channels: usize,
    /// Interleaved 24-bit samples; the head is sample `head` of the grid.
    fifo: VecDeque<i32>,
    max_samples: usize,
    /// Timestamp of grid sample 0.
    origin_ns: Option<u64>,
    /// Grid index of the FIFO's first sample.
    head: u64,
}

impl AudioGrid {
    fn new(channels: usize) -> AudioGrid {
        let max_samples = AUDIO_FIFO_FRAMES * MAX_SAMPLES_PER_FRAME;
        AudioGrid {
            channels,
            fifo: VecDeque::with_capacity(max_samples * channels),
            max_samples,
            origin_ns: None,
            head: 0,
        }
    }

    fn clear(&mut self) {
        self.fifo.clear();
        self.origin_ns = None;
        self.head = 0;
    }

    fn len(&self) -> u64 {
        (self.fifo.len() / self.channels) as u64
    }

    /// The first grid sample at or after `t_ns`.
    fn index_ceil(&self, t_ns: u64) -> u64 {
        let origin = self.origin_ns.unwrap_or(t_ns);
        let rel = u128::from(t_ns.saturating_sub(origin));
        ((rel * u128::from(HOUSE_RATE)).div_ceil(u128::from(NS_PER_S))) as u64
    }

    fn index_round(&self, t_ns: u64) -> u64 {
        let origin = self.origin_ns.unwrap_or(t_ns);
        let rel = u128::from(t_ns.saturating_sub(origin));
        ((rel * u128::from(HOUSE_RATE) + u128::from(NS_PER_S / 2)) / u128::from(NS_PER_S)) as u64
    }

    fn pop_samples(&mut self, n: u64) {
        let n = n.min(self.len());
        self.fifo.drain(..(n as usize) * self.channels);
        self.head += n;
    }

    /// Appends F32 interleaved `data` of `src_channels` stamped `pts_ns`.
    fn push(&mut self, pts_ns: Option<u64>, data: &[u8], src_channels: usize, c: &Counters) {
        let frames = data.len() / (4 * src_channels);
        if frames == 0 {
            return;
        }
        let end = self.head + self.len();
        let at = match (pts_ns, self.origin_ns) {
            (Some(p), None) => {
                self.origin_ns = Some(p);
                self.head = 0;
                0
            }
            (Some(p), Some(origin)) if p < origin => {
                // Backwards past the origin: start over on this buffer.
                add(&c.audio_resets, 1);
                self.clear();
                self.origin_ns = Some(p);
                0
            }
            (Some(p), Some(_)) => self.index_round(p),
            // Unstamped audio is taken as contiguous.
            (None, _) => end,
        };
        if at > end + AUDIO_SLACK_SAMPLES {
            add(&c.audio_gaps, 1);
            let gap = at - end;
            if gap + frames as u64 > self.max_samples as u64 {
                // Longer than the FIFO holds: none of what is queued can
                // sit next to the new buffer, and silence of the full gap
                // would not fit. Re-anchor: the FIFO starts at the new
                // buffer's own grid index, so the audio that follows stays
                // on its timestamps (review F4).
                self.fifo.clear();
                self.head = at;
            } else {
                // A short gap: silence up to the new buffer. Room is made
                // first (oldest out), so the FIFO never grows past its
                // capacity on the capture thread.
                let have = self.len();
                let over = (have + gap).saturating_sub(self.max_samples as u64);
                if over > 0 {
                    self.pop_samples(over);
                    add(&c.audio_overrun_samples, over);
                }
                for _ in 0..gap * self.channels as u64 {
                    self.fifo.push_back(0);
                }
            }
        } else if at + AUDIO_SLACK_SAMPLES < end {
            // Backwards: the sender restarted its clock. Start over.
            add(&c.audio_resets, 1);
            self.fifo.clear();
            self.head = at;
        }
        let take = frames.min(self.max_samples);
        if take < frames {
            // One buffer longer than the FIFO: only its newest part is kept,
            // at that part's own index.
            self.fifo.clear();
            self.head = self.head.max(at + (frames - take) as u64);
        }
        // Make room, dropping the oldest: the newest audio goes with the
        // newest picture.
        let have = self.len() as usize;
        if have + take > self.max_samples {
            let drop = (have + take - self.max_samples).min(have);
            self.pop_samples(drop as u64);
            add(&c.audio_overrun_samples, drop as u64);
        }
        for f in frames - take..frames {
            for ch in 0..self.channels {
                let v = if ch < src_channels {
                    let o = (f * src_channels + ch) * 4;
                    f32_to_i24(f32::from_le_bytes([
                        data[o],
                        data[o + 1],
                        data[o + 2],
                        data[o + 3],
                    ]))
                } else {
                    0
                };
                self.fifo.push_back(v);
            }
        }
    }

    /// Hands out the samples of window `[from_ns, to_ns)` into `into`;
    /// returns samples per channel written.
    fn take(&mut self, from_ns: u64, to_ns: u64, into: &mut [i32], c: &Counters) -> u32 {
        if self.origin_ns.is_none() || to_ns <= from_ns {
            return 0;
        }
        let start = self.index_ceil(from_ns);
        let stop = self.index_ceil(to_ns);
        if start > self.head {
            // Older than the window: skipped. The head only ever moves over
            // samples that arrived, so audio still on its way is not
            // mistaken for a clock jump.
            let skip = (start - self.head).min(self.len());
            add(&c.audio_skipped, skip);
            self.pop_samples(skip);
        }
        let first = self.head.max(start);
        let want = stop.saturating_sub(first).min(MAX_SAMPLES_PER_FRAME as u64);
        let room = (into.len() / self.channels) as u64;
        let have = self.len();
        let n = want.min(have).min(room);
        if n < want.min(room) {
            add(&c.audio_underruns, 1);
        }
        for v in into.iter_mut().take((n as usize) * self.channels) {
            *v = self.fifo.pop_front().unwrap_or(0);
        }
        self.head += n;
        n as u32
    }
}

/// The live NDI input of the video core; see the module documentation.
pub struct LiveInput {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
    /// The sinks `pending` and `audio` belong to.
    sinks_id: Option<u64>,
    /// Frames taken from the receiver, oldest first (the synchroniser).
    pending: VecDeque<gst::Sample>,
    /// `pending` reached [`PRIME_FRAMES`] and frames are being taken.
    primed: bool,
    /// Host-paced count of frames delivered (`device_sequence`).
    seq: u64,
    /// Ticks the current picture has been repeated.
    held: u32,
    /// Address and length of the buffer the last valid picture went to.
    last_buffer: Option<(usize, usize)>,
    last_valid: bool,
    last_depth: u8,
    /// Presentation window of the last delivered frame, sender time.
    last_window: Option<(u64, u64)>,
    first_pts: Option<u64>,
    last_index: Option<u64>,
    judged: Option<Judged>,
    /// The last judged caps are not yet handed to `Shared::last_caps`.
    caps_unreported: bool,
    audio: Option<AudioGrid>,
    /// The last capture, for its `pull` record: samples taken from the
    /// appsink, and whether the picture was a repeat.
    pulled: u64,
    repeated: bool,
}

impl LiveInput {
    /// Makes the input and its control handle; `initial` is opened at once
    /// (on the worker). Never fails for want of NDI: without the plugin or
    /// the runtime the input reports `NoSignal` and the handle says why.
    pub fn new(initial: Option<SenderRef>, opts: LiveOptions) -> (LiveInput, SourceHandle) {
        let availability = availability();
        let selected = initial.as_ref().map(SenderRef::describe);
        // `pull` is the capture call itself, recorded whenever the input has
        // a trace: declared with the receiver's probes (D-069 sixth
        // amendment b).
        if let Some(t) = &opts.trace {
            t.declare_probe(TraceStage::Pull, true);
        }
        // Without NDI the selection is remembered and reported, not opened.
        let feed = match availability {
            Availability::Available { .. } => initial.map(Feed::Ndi),
            Availability::Unavailable(_) => None,
        };
        let shared = Arc::new(Shared {
            availability,
            opts,
            sinks: Mutex::new(None),
            status: Mutex::new(LiveStatus {
                selected,
                ..LiveStatus::default()
            }),
            last_caps: Mutex::new(None),
            finder: Mutex::new(None),
            counts: Counters::default(),
            cmd: Mutex::new(None),
        });
        // Take each lock the capture thread uses once here: a platform mutex
        // may be set up on first use, and that must not happen on the RT
        // thread.
        drop(shared.sinks.lock());
        drop(shared.last_caps.lock());
        let (tx, rx) = mpsc::channel();
        if let Ok(mut g) = shared.cmd.lock() {
            *g = Some(tx.clone());
        }
        if feed.is_some() {
            let _ = tx.send(Cmd::Select(feed));
        }
        let sh = Arc::clone(&shared);
        let worker = std::thread::Builder::new()
            .name("notele-ndi".into())
            .spawn(move || worker(&sh, &rx))
            .ok();
        let channels = usize::from(shared.opts.audio_channels);
        let input = LiveInput {
            shared: Arc::clone(&shared),
            worker,
            sinks_id: None,
            pending: VecDeque::with_capacity(VIDEO_QUEUE as usize + QUEUE_CAP),
            primed: false,
            seq: 0,
            held: 0,
            last_buffer: None,
            last_valid: false,
            last_depth: 10,
            last_window: None,
            first_pts: None,
            last_index: None,
            judged: None,
            caps_unreported: false,
            audio: (channels > 0).then(|| AudioGrid::new(channels)),
            pulled: 0,
            repeated: false,
        };
        (input, SourceHandle { shared })
    }

    pub fn handle(&self) -> SourceHandle {
        SourceHandle {
            shared: Arc::clone(&self.shared),
        }
    }

    /// Judges `caps`, reusing the last judgement when they are the same.
    /// Allocates nothing from the Rust heap (the capture thread is RT,
    /// SPEC §3.4): the rule is [`check`] on GStreamer's own parse, and the
    /// words for the status are made by [`SourceHandle::status`] on the
    /// caller's thread from the caps handed over here.
    fn judge_caps(&mut self, caps: &gst::CapsRef) -> Result<&Judged, IoError> {
        let same = self
            .judged
            .as_ref()
            .is_some_and(|j| j.caps.as_ref() == caps);
        if !same {
            let vinfo = gst_video::VideoInfo::from_caps(caps)
                .map_err(|e| IoError::Device(format!("unreadable video caps {caps}: {e}")))?;
            let facts = Facts::of_info(&vinfo);
            let (samples, missed) = check(&facts);
            let wrong = described(&facts);
            self.judged = Some(Judged {
                caps: caps.to_owned(),
                vinfo,
                samples: samples.filter(|_| missed == 0),
                wrong,
            });
            self.caps_unreported = true;
        }
        if self.caps_unreported
            && let Some(j) = self.judged.as_ref()
            && let Ok(mut g) = self.shared.last_caps.try_lock()
        {
            // A refcount, no copy; a busy lock (a status reader) is retried
            // next frame.
            *g = Some(j.caps.clone());
            self.caps_unreported = false;
        }
        self.judged
            .as_ref()
            .ok_or_else(|| IoError::Device("no format judgement".into()))
    }

    /// Moves every queued audio buffer onto the grid.
    fn drain_audio(&mut self, sink: &gst_app::AppSink) {
        let c = &self.shared.counts;
        while let Some(sample) = sink.try_pull_sample(gst::ClockTime::ZERO) {
            add(&c.audio_buffers, 1);
            let Some(grid) = self.audio.as_mut() else {
                continue;
            };
            let Some(src_channels) = sample.caps().and_then(audio_channels_of) else {
                add(&c.audio_refused, 1);
                continue;
            };
            let Some(buffer) = sample.buffer() else {
                continue;
            };
            let Ok(map) = buffer.map_readable() else {
                continue;
            };
            grid.push(
                buffer.pts().map(|p| p.nseconds()),
                map.as_slice(),
                src_channels,
                c,
            );
        }
    }

    fn take_audio(&mut self, window: Option<(u64, u64)>, into: &mut [i32]) -> u32 {
        match (self.audio.as_mut(), window) {
            (Some(grid), Some((from, to))) => grid.take(from, to, into, &self.shared.counts),
            _ => 0,
        }
    }

    fn no_signal(&mut self, received_at: MonoNs) -> CaptureInfo {
        add(&self.shared.counts.no_signal, 1);
        self.last_valid = false;
        self.held = 0;
        self.seq += 1;
        CaptureInfo {
            device_sequence: self.seq - 1,
            received_at,
            timecode: None,
            audio_samples: 0,
            signal: SignalStatus::NoSignal,
            source_bit_depth: 10,
        }
    }

    /// Counts a jump in the sender's timestamps as a frame arrives, before
    /// the synchroniser may discard it (D-070). `sender_gaps` so describes
    /// the stream as the receiver's sink delivered it: the sender's own
    /// jumps, and frames the sink dropped while the capture thread was away
    /// for more than [`VIDEO_QUEUE`] frames. The synchroniser's own discards
    /// are `discarded` and never a sender gap (they were, when the check ran
    /// on the frame taken: a discard skipped one timestamp).
    fn note_arrival(&mut self, s: &gst::Sample, c: &Counters) {
        let Some(pts) = s.buffer().and_then(|b| b.pts()).map(|p| p.nseconds()) else {
            return;
        };
        let first = *self.first_pts.get_or_insert(pts);
        if let Some(rel) = pts.checked_sub(first) {
            let idx = frame_index_at(rel, FORMAT.rate);
            if let Some(last) = self.last_index
                && idx > last + 1
            {
                add(&c.sender_gaps, 1);
            }
            self.last_index = Some(idx);
        } else {
            // The sender's clock went back past its first frame (a
            // restart): count from here, so later gaps still count.
            add(&c.sender_gaps, 1);
            self.first_pts = Some(pts);
            self.last_index = Some(0);
        }
    }

    /// Forgets everything held from the previous receiver.
    fn reset_for(&mut self, id: u64) {
        self.sinks_id = Some(id);
        self.pending.clear();
        self.primed = false;
        if let Some(a) = self.audio.as_mut() {
            a.clear();
        }
        self.first_pts = None;
        self.last_index = None;
        self.last_window = None;
        self.judged = None;
    }
}

impl Drop for LiveInput {
    fn drop(&mut self) {
        if let Ok(mut g) = self.shared.cmd.lock()
            && let Some(tx) = g.take()
        {
            let _ = tx.send(Cmd::Stop);
        }
        if let Some(w) = self.worker.take() {
            let _ = w.join();
        }
    }
}

impl VideoInput for LiveInput {
    fn format(&self) -> VideoFormat {
        FORMAT
    }

    fn audio_format(&self) -> Option<AudioFormat> {
        (self.shared.opts.audio_channels > 0).then_some(AudioFormat {
            sample_rate_hz: 48_000,
            channels: self.shared.opts.audio_channels,
            bits_per_sample: 24,
        })
    }

    /// One host tick's frame; see the module documentation for the pacing
    /// rules. `timeout` is unused: the call never waits. A repeat
    /// needs the same `video` buffer as the last call (the video core's
    /// capture buffer is one allocation); a different buffer gets
    /// `NoSignal` instead of a stale picture.
    fn capture(
        &mut self,
        into: FrameBufMut<'_>,
        _timeout: Duration,
    ) -> Result<CaptureInfo, IoError> {
        self.pulled = 0;
        self.repeated = false;
        let r = self.take_frame(into);
        if let Some(t) = &self.shared.opts.trace {
            let outcome = match &r {
                Ok(i) => match i.signal {
                    SignalStatus::Valid if self.repeated => pull::REPEATED,
                    SignalStatus::Valid => pull::TAKEN,
                    SignalStatus::NoSignal => pull::NO_SIGNAL,
                    SignalStatus::WrongFormat(_) => pull::WRONG_FORMAT,
                },
                Err(_) => pull::ERROR,
            };
            let depth = self.pending.len() as u64;
            t.record(TraceStage::Pull, depth | self.pulled << 32, outcome);
        }
        r
    }
}

impl LiveInput {
    /// The body of [`VideoInput::capture`] (the trace's `pull` record is
    /// made around it).
    fn take_frame(&mut self, into: FrameBufMut<'_>) -> Result<CaptureInfo, IoError> {
        if into.layout != PixelLayout::Planar16 || into.video.len() < FRAME_BYTES {
            return Err(IoError::Device(format!(
                "NDI input writes Planar16 frames of {FRAME_BYTES} bytes (SPEC §6.3), got a {:?} buffer of {}",
                into.layout,
                into.video.len()
            )));
        }
        into.anc.clear();
        let received_at = crate::file::mono_now();
        let this_buffer = (into.video.as_ptr() as usize, into.video.len());
        let c = Arc::clone(&self.shared);
        let c = &c.counts;

        // The receiver's sinks, without waiting on the worker's swap.
        let shared = Arc::clone(&self.shared);
        let sinks = match shared.sinks.try_lock() {
            Ok(g) => Ok(g.clone()),
            Err(std::sync::TryLockError::WouldBlock) => Err(true),
            Err(std::sync::TryLockError::Poisoned(_)) => Err(false),
        };
        let sinks = match sinks {
            Ok(s) => s,
            Err(true) => {
                add(&c.swap_busy, 1);
                return Ok(self.no_signal(received_at));
            }
            Err(false) => {
                return Err(IoError::Device("NDI receiver lock poisoned".into()));
            }
        };
        let Some(sinks) = sinks else {
            self.sinks_id = None;
            self.pending.clear();
            return Ok(self.no_signal(received_at));
        };
        if self.sinks_id != Some(sinks.id) {
            self.reset_for(sinks.id);
        }

        // The synchroniser: queue what arrived, discard above the cap, take
        // the oldest once primed (module documentation).
        // Never more than QUEUE_CAP held, so the queue never grows on the
        // capture thread: the oldest goes as a newer one comes in.
        let mut discarded = 0u64;
        while let Some(s) = sinks.video.try_pull_sample(gst::ClockTime::ZERO) {
            self.pulled += 1;
            self.note_arrival(&s, c);
            if self.pending.len() >= QUEUE_CAP {
                self.pending.pop_front();
                discarded += 1;
            }
            self.pending.push_back(s);
        }
        if self.pending.len() >= PRIME_FRAMES {
            self.primed = true;
        }
        let sample = if self.primed {
            self.pending.pop_front()
        } else {
            None
        };
        if self.pending.is_empty() {
            // Ran dry (or took the last one): fill back up before taking.
            self.primed = false;
        }
        self.drain_audio(&sinks.audio);
        add(&c.discarded, discarded);

        let Some(sample) = sample else {
            // Nothing to take: repeat the last picture for a while, then black.
            if self.last_valid
                && self.held < self.shared.opts.hold_frames
                && self.last_buffer == Some(this_buffer)
            {
                self.held += 1;
                self.repeated = true;
                add(&c.repeats, 1);
                // The repeat takes the audio of the window that would have
                // followed, so audio stays continuous through a slip.
                let window = self.last_window.map(|(_, end)| {
                    let d = frame_pts_ns(1, FORMAT.rate);
                    (end, end + d)
                });
                self.last_window = window;
                let audio_samples = self.take_audio(window, into.audio);
                // A discard always leaves a full queue to take from, so
                // `discarded` is 0 here; counted anyway so `device_sequence`
                // could never hide one (review round 1 m3).
                self.seq += 1 + discarded;
                return Ok(CaptureInfo {
                    device_sequence: self.seq - 1,
                    received_at,
                    timecode: None,
                    audio_samples,
                    signal: SignalStatus::Valid,
                    source_bit_depth: self.last_depth,
                });
            }
            self.seq += discarded;
            return Ok(self.no_signal(received_at));
        };

        let caps = sample
            .caps()
            .ok_or_else(|| IoError::Device("received sample without caps".into()))?;
        let buffer = sample
            .buffer()
            .ok_or_else(|| IoError::Device("received sample without a buffer".into()))?;
        let pts = buffer.pts().map(|p| p.nseconds());
        let window = pts.map(|p| {
            let d = buffer
                .duration()
                .map(|d| d.nseconds())
                .filter(|&d| d > 0)
                .unwrap_or_else(|| frame_pts_ns(1, FORMAT.rate));
            (p, p + d)
        });
        let judged = self.judge_caps(caps)?;
        match judged.samples {
            None => {
                let v = judged.wrong;
                add(&c.wrong_format, 1);
                self.last_valid = false;
                self.held = 0;
                self.last_window = window;
                self.seq += 1 + discarded;
                Ok(CaptureInfo {
                    device_sequence: self.seq - 1,
                    received_at,
                    timecode: None,
                    audio_samples: 0,
                    signal: SignalStatus::WrongFormat(v),
                    source_bit_depth: 10,
                })
            }
            Some(samples) => {
                copy_picture(&judged.vinfo, buffer, samples, into.video)?;
                let depth = samples.bit_depth();
                add(&c.frames, 1);
                add(
                    match samples {
                        Samples::Uyvy8 => &c.frames_8bit,
                        Samples::Planar10 => &c.frames_10bit,
                    },
                    1,
                );
                self.last_valid = true;
                self.held = 0;
                self.last_buffer = Some(this_buffer);
                self.last_depth = depth;
                self.last_window = window;
                let audio_samples = self.take_audio(window, into.audio);
                self.seq += 1 + discarded;
                Ok(CaptureInfo {
                    device_sequence: self.seq - 1,
                    received_at,
                    timecode: None,
                    audio_samples,
                    signal: SignalStatus::Valid,
                    source_bit_depth: depth,
                })
            }
        }
    }
}

/// The worker: opens and closes receivers, watches the running one's bus.
fn worker(sh: &Shared, rx: &mpsc::Receiver<Cmd>) {
    let mut selected: Option<Feed> = None;
    let mut current: Option<Receiver> = None;
    let mut retry_at: Option<Instant> = None;
    let mut next_id = 1u64;
    loop {
        match rx.recv_timeout(WORKER_POLL) {
            Ok(Cmd::Stop) => break,
            Ok(Cmd::Select(s)) => {
                add(&sh.counts.selects, 1);
                selected = s;
                sh.with_status(|st| {
                    st.selected = selected.as_ref().map(Feed::describe);
                    st.receiving = false;
                    st.last_error = None;
                });
                retry_at = apply(sh, selected.as_ref(), &mut current, &mut next_id, false);
            }
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        // A receiver that failed is closed now and reopened after a pause.
        if let Some(e) = current.as_ref().and_then(Receiver::error) {
            add(&sh.counts.receiver_errors, 1);
            sh.with_status(|st| {
                st.receiving = false;
                st.last_error = Some(e.to_string());
            });
            swap(sh, &mut current, None);
            retry_at = Some(Instant::now() + RECONNECT_AFTER);
        }
        if let Some(t) = retry_at
            && Instant::now() >= t
        {
            add(&sh.counts.reconnects, 1);
            retry_at = apply(sh, selected.as_ref(), &mut current, &mut next_id, true);
        }
    }
    swap(sh, &mut current, None);
}

/// Opens `source` (or nothing) and makes it the running receiver. Returns
/// when to retry if the open failed.
fn apply(
    sh: &Shared,
    source: Option<&Feed>,
    current: &mut Option<Receiver>,
    next_id: &mut u64,
    is_retry: bool,
) -> Option<Instant> {
    let new = match source {
        None => None,
        Some(s) => {
            let id = *next_id;
            *next_id += 1;
            match Receiver::open(s, &sh.opts, id) {
                Ok(r) => Some(r),
                Err(e) => {
                    if !is_retry {
                        add(&sh.counts.receiver_errors, 1);
                    }
                    sh.with_status(|st| {
                        st.receiving = false;
                        st.last_error = Some(e.to_string());
                    });
                    swap(sh, current, None);
                    return Some(Instant::now() + RECONNECT_AFTER);
                }
            }
        }
    };
    sh.with_status(|st| st.receiving = new.is_some());
    swap(sh, current, new);
    None
}

/// Puts `new` in place of the running receiver. Only the sink pointers
/// change under the lock; the old pipeline stops after it is released, so
/// the capture thread is never kept waiting.
fn swap(sh: &Shared, current: &mut Option<Receiver>, new: Option<Receiver>) {
    if let Ok(mut g) = sh.sinks.lock() {
        *g = new.as_ref().map(|r| r.sinks.clone());
    }
    let old = std::mem::replace(current, new);
    drop(old);
}

/// The channel count of F32 interleaved 48 kHz audio caps, else `None`.
fn audio_channels_of(caps: &gst::CapsRef) -> Option<usize> {
    let s = caps.structure(0)?;
    if s.name() != "audio/x-raw"
        || s.get::<&str>("format").ok()? != "F32LE"
        || s.get::<&str>("layout").ok()? != "interleaved"
        || u64::try_from(s.get::<i32>("rate").ok()?).ok()? != HOUSE_RATE
    {
        return None;
    }
    usize::try_from(s.get::<i32>("channels").ok()?)
        .ok()
        .filter(|&c| c > 0)
}

/// A float sample to 24-bit left-justified in `i32` (SPEC §6.4): full scale
/// 2^23, clipped to the 24-bit range.
pub fn f32_to_i24(x: f32) -> i32 {
    let v = (f64::from(x) * 8_388_608.0)
        .round()
        .clamp(-8_388_608.0, 8_388_607.0) as i32;
    v << 8
}

/// Samples per channel in frame `n` of the 59.94 Hz cadence: 800 or 801,
/// 4004 per five frames (SPEC §6.4).
pub fn audio_cadence(n: u64) -> u32 {
    let before = |k: u64| k * 4004 / 5;
    (before(n + 1) - before(n)) as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cadence_is_800_801_and_sums_to_4004() {
        let five: u32 = (0..5).map(audio_cadence).sum();
        assert_eq!(five, 4004);
        assert!((0..100).all(|n| matches!(audio_cadence(n), 800 | 801)));
    }

    #[test]
    fn float_to_i24_is_left_justified_and_clipped() {
        assert_eq!(f32_to_i24(0.0), 0);
        assert_eq!(f32_to_i24(1.0), 8_388_607 << 8);
        assert_eq!(f32_to_i24(-1.0), -8_388_608 << 8);
        assert_eq!(f32_to_i24(2.0), 8_388_607 << 8);
        assert_eq!(f32_to_i24(0.5), 4_194_304 << 8);
        assert_eq!(f32_to_i24(0.3) & 0xFF, 0);
    }

    #[test]
    fn audio_caps_must_be_f32_interleaved_48k() {
        crate::file::init().unwrap();
        let ok = gst::Caps::builder("audio/x-raw")
            .field("format", "F32LE")
            .field("layout", "interleaved")
            .field("rate", 48_000i32)
            .field("channels", 2i32)
            .build();
        assert_eq!(audio_channels_of(&ok), Some(2));
        let wrong_rate = gst::Caps::builder("audio/x-raw")
            .field("format", "F32LE")
            .field("layout", "interleaved")
            .field("rate", 44_100i32)
            .field("channels", 2i32)
            .build();
        assert_eq!(audio_channels_of(&wrong_rate), None);
        let s16 = gst::Caps::builder("audio/x-raw")
            .field("format", "S16LE")
            .field("layout", "interleaved")
            .field("rate", 48_000i32)
            .field("channels", 2i32)
            .build();
        assert_eq!(audio_channels_of(&s16), None);
    }

    /// Without a sender (and on this CI, without the runtime) the input is
    /// made, reports `NoSignal` every tick, never blocks
    /// and labels itself in its notes (SPEC §12.3 "runtime optional").
    #[test]
    fn no_sender_is_no_signal_at_once() {
        let opts = LiveOptions {
            ..LiveOptions::default()
        };
        let (mut input, handle) = LiveInput::new(None, opts);
        assert_eq!(input.audio_format().map(|a| a.channels), Some(2));
        let mut buf = vec![0u8; FRAME_BYTES];
        let mut audio = vec![0i32; 801 * 2];
        let mut anc = crate::AncBuf::default();
        let t = Instant::now();
        for n in 0..20u64 {
            let info = input
                .capture(
                    FrameBufMut {
                        layout: PixelLayout::Planar16,
                        video: &mut buf,
                        audio: &mut audio,
                        anc: &mut anc,
                    },
                    Duration::from_millis(33),
                )
                .unwrap();
            assert_eq!(info.signal, SignalStatus::NoSignal);
            assert_eq!(info.device_sequence, n);
            assert_eq!(info.audio_samples, 0);
        }
        // 20 ticks with nothing queued and no receiver: no time is spent.
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "{:?}",
            t.elapsed()
        );
        let c = handle.counts();
        assert_eq!(c.no_signal, 20);
        assert_eq!(c.frames, 0);
        let notes = handle.notes();
        assert!(notes[0].starts_with("input: NDI"), "{notes:?}");
        match handle.availability() {
            Availability::Unavailable(why) => {
                assert!(notes[0].contains("unavailable"), "{notes:?}");
                let e = handle
                    .select(Some(SenderRef::Name("NOBODY (nothing)".into())))
                    .unwrap_err();
                assert!(e.to_string().contains("NDI unavailable"), "{e} / {why}");
                assert!(handle.list(Duration::from_millis(10)).is_err());
            }
            Availability::Available { .. } => {
                // A name nobody sends: the receiver opens, fails to connect
                // and the input stays NoSignal.
                handle
                    .select(Some(SenderRef::Name("NOBODY (nothing)".into())))
                    .unwrap();
                std::thread::sleep(Duration::from_millis(300));
                let info = input
                    .capture(
                        FrameBufMut {
                            layout: PixelLayout::Planar16,
                            video: &mut buf,
                            audio: &mut audio,
                            anc: &mut anc,
                        },
                        Duration::from_millis(33),
                    )
                    .unwrap();
                assert_eq!(info.signal, SignalStatus::NoSignal);
                assert_eq!(
                    handle.status().selected.as_deref(),
                    Some("NOBODY (nothing)")
                );
            }
        }
    }

    #[test]
    fn wrong_buffer_is_refused() {
        let (mut input, _h) = LiveInput::new(None, LiveOptions::default());
        let mut small = vec![0u8; 16];
        let e = input
            .capture(
                FrameBufMut {
                    layout: PixelLayout::Planar16,
                    video: &mut small,
                    audio: &mut [],
                    anc: &mut crate::AncBuf::default(),
                },
                Duration::from_millis(1),
            )
            .unwrap_err();
        assert!(e.to_string().contains("Planar16"), "{e}");
    }

    // ---- test-source cases (no NDI needed): the capture path at output
    // timing, SPEC §12.3, §15 V2 and V3 ------------------------------------

    const P: Duration = Duration::from_nanos(16_683_350);

    /// Timing assertions hold on Linux release builds only: a debug build
    /// widens a 1080p frame in tens of milliseconds, and on macOS both
    /// `videotestsrc`'s clock waits and `thread::sleep` overshoot by up to
    /// 70 ms (measured by M4-02; the engine chunk-sleeps for that reason), so
    /// the test source itself arrives in bursts there. The functional
    /// assertions run everywhere.
    fn strict() -> bool {
        cfg!(all(not(debug_assertions), target_os = "linux"))
    }

    /// Sleeps to `t` in 250 µs chunks and spins the last 0.5 ms, like the
    /// engine's `sleep_until`, so the test's ticks are tight on macOS too.
    fn sleep_to(t: Instant) {
        loop {
            let now = Instant::now();
            if now + Duration::from_micros(500) >= t {
                break;
            }
            std::thread::sleep(
                (t - now - Duration::from_micros(500)).min(Duration::from_micros(250)),
            );
        }
        while Instant::now() < t {
            std::hint::spin_loop();
        }
    }

    fn live_uyvy(extra: &str) -> String {
        format!(
            "videotestsrc is-live=true pattern=smpte {extra} ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001,interlace-mode=progressive ! {TEST_SINK_VIDEO}"
        )
    }

    fn live_audio(channels: u32) -> String {
        format!(
            "audiotestsrc is-live=true wave=sine samplesperbuffer=800 ! audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels={channels} ! {TEST_SINK_AUDIO}"
        )
    }

    struct Bufs {
        video: Vec<u8>,
        audio: Vec<i32>,
        anc: crate::AncBuf,
    }

    impl Bufs {
        fn new(channels: usize) -> Bufs {
            Bufs {
                video: vec![0u8; FRAME_BYTES],
                audio: vec![0i32; 801 * channels.max(1)],
                anc: crate::AncBuf::default(),
            }
        }
    }

    /// A tick already this far past its deadline when the ticker goes to
    /// sleep counts as overdue on entry (D-070 (d) revised): the first tick
    /// of a loop always starts a few microseconds late.
    const OVERDUE_SLACK: Duration = Duration::from_millis(1);

    /// How long this thread has waited, runnable, for a CPU since it
    /// started (run-queue wait, `/proc/thread-self/schedstat`); zero where
    /// there is none (macOS).
    fn runq_wait() -> Duration {
        std::fs::read_to_string("/proc/thread-self/schedstat")
            .ok()
            .and_then(|s| s.split_whitespace().nth(1)?.parse::<u64>().ok())
            .map(Duration::from_nanos)
            .unwrap_or_default()
    }

    /// One judged tick's timing, for the real-time tests' diagnosis
    /// (D-070 (d)).
    #[derive(Clone, Copy, Debug, Default)]
    struct TickTime {
        /// How far past its deadline the tick already was when the ticker
        /// went to sleep: the previous capture overran (or the backlog
        /// from an earlier overrun).
        overdue: Duration,
        /// How far past its deadline the tick woke (includes `overdue`).
        late: Duration,
        /// How long the capture call took.
        call: Duration,
        /// How long the ticker waited for a CPU over the whole tick.
        waited: Duration,
        /// How long it waited for a CPU inside the capture call.
        call_waited: Duration,
    }

    impl TickTime {
        /// Sleeps to `next`, runs `capture` and measures the tick.
        fn run<T>(next: Instant, capture: impl FnOnce() -> T) -> (T, TickTime) {
            let r0 = runq_wait();
            let overdue = Instant::now().saturating_duration_since(next);
            sleep_to(next);
            let late = next.elapsed();
            let r1 = runq_wait();
            let t0 = Instant::now();
            let out = capture();
            let call = t0.elapsed();
            let r2 = runq_wait();
            let tt = TickTime {
                overdue,
                late,
                call,
                waited: r2.saturating_sub(r0),
                call_waited: r2.saturating_sub(r1),
            };
            (out, tt)
        }

        fn is_overdue(&self) -> bool {
            self.overdue > OVERDUE_SLACK
        }

        /// The host's own scheduling: how much later than it went to sleep
        /// the tick woke past its deadline.
        fn wake_delay(&self) -> Duration {
            self.late.saturating_sub(self.overdue)
        }

        /// The capture call's time less its wait for a CPU: what the
        /// receive path itself took (computing, sleeping or blocking).
        fn own_call(&self) -> Duration {
            self.call.saturating_sub(self.call_waited)
        }
    }

    /// One host tick: sleeps to `next`, captures, returns the info and the
    /// tick's timing (for the real-time tests' diagnosis).
    fn tick_timed(
        input: &mut LiveInput,
        b: &mut Bufs,
        next: &mut Instant,
    ) -> (CaptureInfo, TickTime) {
        let at = *next;
        *next += P;
        let (info, tt) = TickTime::run(at, || {
            input.capture(
                FrameBufMut {
                    layout: PixelLayout::Planar16,
                    video: &mut b.video,
                    audio: &mut b.audio,
                    anc: &mut b.anc,
                },
                2 * P,
            )
        });
        (info.unwrap(), tt)
    }

    fn tick(input: &mut LiveInput, b: &mut Bufs, next: &mut Instant) -> CaptureInfo {
        tick_timed(input, b, next).0
    }

    /// What the sender did, read from the input trace's sink-pad records,
    /// which see every frame before the `appsink` can drop one.
    #[derive(Clone, Copy, Debug, Default)]
    struct SenderTrace {
        /// How late a frame reached the sink against the sender's own
        /// clock, at worst, relative to the earliest frame of the window
        /// (the spread of arrival minus PTS).
        late: Duration,
        /// Jumps in the sender's PTS at the sink pad: the sender's own
        /// gaps, never the receive side's.
        gaps: u64,
    }

    /// Which side of a real-time test fell behind (D-070 (d)).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Verdict {
        /// Capture overran by itself while the host kept time.
        ReceivePath,
        /// Capture overran by itself, and the host fell behind too.
        ReceivePathAndScheduling,
        /// Only the host fell behind (or gaps at the pull, unexplained).
        HostLoad,
        HostKeptTime,
    }

    /// The host's timekeeping during a real-time test, for its messages
    /// (D-070 (c), (d) revised). Pure: `pull_gaps` is
    /// `LiveCounts::sender_gaps` (gaps at the pull, which include the
    /// `appsink`'s own drops while capture was away for more than four
    /// frames), `period` the ticks' period.
    /// - The host fell behind when the sender was more than half a frame
    ///   late or had a gap at the sink pad, a tick woke more than half a
    ///   frame after it went to sleep past its deadline, or the ticker
    ///   waited more than half a frame in total for a CPU.
    /// - Capture overran by itself when a call, less its wait for a CPU,
    ///   took longer than `period`, or when ticks were overdue on entry
    ///   while the host kept time. A call that ran long only while it
    ///   waited for a CPU is the host's.
    ///
    /// Only reports; judges nothing.
    fn timekeeping(
        pull_gaps: u64,
        sender: SenderTrace,
        ticks: &[TickTime],
        period: Duration,
    ) -> (Verdict, String) {
        let overdue = ticks.iter().filter(|t| t.is_overdue()).count();
        let late_wakes = ticks.iter().filter(|t| t.wake_delay() > P / 2).count();
        let worst_wake = ticks
            .iter()
            .map(TickTime::wake_delay)
            .max()
            .unwrap_or_default();
        let longest = ticks.iter().map(|t| t.call).max().unwrap_or_default();
        let longest_own = ticks
            .iter()
            .map(TickTime::own_call)
            .max()
            .unwrap_or_default();
        let waited: Duration = ticks.iter().map(|t| t.waited).sum();
        let sender_kept = sender.late <= P / 2 && sender.gaps == 0;
        let host_behind = !sender_kept || late_wakes > 0 || waited > P / 2;
        let overran_alone = longest_own > period || (overdue > 0 && !host_behind);
        let v = match (overran_alone, host_behind) {
            (true, false) => Verdict::ReceivePath,
            (true, true) => Verdict::ReceivePathAndScheduling,
            (false, true) => Verdict::HostLoad,
            (false, false) if pull_gaps > 0 => Verdict::HostLoad,
            (false, false) => Verdict::HostKeptTime,
        };
        let text = match v {
            Verdict::ReceivePath => {
                "RECEIVE PATH: capture overran by itself while the sender kept time, every tick woke on time and the ticker got its CPU; gaps at the pull with none at the sink pad are the appsink dropping behind the overrun, not the sender"
            }
            Verdict::ReceivePathAndScheduling => {
                "RECEIVE PATH AND HOST SCHEDULING: capture overran by itself (beyond its wait for a CPU), and the host fell behind too; look at the receive path first, then rerun on a quiet Linux host"
            }
            Verdict::HostLoad if longest > period || overdue > 0 => {
                "HOST LOAD OR SCHEDULING: the test's sender or ticker fell behind, and capture ran long only while the host held it back, so this run says nothing of the receive path; run the serial step on a quiet Linux host"
            }
            Verdict::HostLoad => {
                "HOST LOAD OR SCHEDULING: the test's sender or ticker fell behind, so this run says nothing of the receive path; run the serial step on a quiet Linux host"
            }
            Verdict::HostKeptTime => {
                "host kept time: the sender delivered whole and on its clock, every tick woke on time and no capture overran, so look at the receive path first"
            }
        };
        (
            v,
            format!(
                "{text} (gaps at the pull {pull_gaps}, at the sink pad {}; sender late by up to {:?}; ticks overdue on entry {overdue}, woke late {late_wakes}, latest wake {worst_wake:?}; ticker waited for a CPU {waited:?}; longest call {longest:?}, {longest_own:?} by itself)",
                sender.gaps, sender.late
            ),
        )
    }

    /// [`timekeeping`]'s message for a tick at `period`, reading the
    /// sender's side from `t` (drains it).
    fn host_timekeeping(
        c: &LiveCounts,
        t: &crate::trace::Trace,
        ticks: &[TickTime],
        period: Duration,
    ) -> String {
        timekeeping(c.sender_gaps, sender_trace(t), ticks, period).1
    }

    /// A trace for a real-time test's diagnosis (D-070): it records the
    /// video appsink's arrival time and PTS of every frame.
    fn diag_trace() -> crate::trace::Trace {
        static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        fn mono() -> u64 {
            T0.get_or_init(Instant::now).elapsed().as_nanos() as u64
        }
        crate::trace::Trace::new(8192, mono)
    }

    /// The sender's side since the last call, from the sink-pad records
    /// (drains the trace). A sender that keeps time stays within a
    /// fraction of a millisecond of its clock; one that fell behind
    /// delivers late and then in a burst, which no stream gap and no late
    /// tick shows.
    fn sender_trace(t: &crate::trace::Trace) -> SenderTrace {
        let mut recs = Vec::new();
        t.drain(&mut recs);
        let sink: Vec<_> = recs
            .iter()
            .filter(|r| r.stage == crate::trace::TraceStage::Sink)
            .collect();
        let (lo, hi) = sink
            .iter()
            .map(|r| i128::from(r.mono_ns) - i128::from(r.a))
            .fold((i128::MAX, i128::MIN), |(lo, hi), o| (lo.min(o), hi.max(o)));
        let late = if lo > hi {
            Duration::ZERO
        } else {
            Duration::from_nanos(u64::try_from(hi - lo).unwrap_or(u64::MAX))
        };
        let gaps = sink
            .windows(2)
            .filter(|w| {
                let idx = |pts: u64| frame_index_at(pts, FORMAT.rate);
                w[1].a < w[0].a || idx(w[1].a) > idx(w[0].a) + 1
            })
            .count() as u64;
        SenderTrace { late, gaps }
    }

    /// The verdict's rules on pure inputs (D-070 (d) revised), so a
    /// receive-path fault never reads as host load (rayleigh's r1 probe:
    /// capture sleeping 90 ms in every 15th call, sender 22-44 µs late)
    /// and a starved ticker never reads as the receive path (the first
    /// heavy-load series at 5e68d47).
    #[test]
    fn timekeeping_verdict_names_the_side_that_fell_behind() {
        let ms = Duration::from_millis;
        let us = Duration::from_micros;
        let on_time = TickTime {
            overdue: Duration::ZERO,
            late: us(40),
            call: ms(4),
            waited: us(20),
            call_waited: us(5),
        };
        let clean = SenderTrace {
            late: us(30),
            gaps: 0,
        };
        // r1's probe: a 95 ms capture that waited for no CPU, then the
        // backlog: four ticks already overdue on entry, each waking at once.
        let mut overrun = vec![on_time; 14];
        overrun.push(TickTime {
            call: ms(95),
            ..on_time
        });
        for d in [78, 62, 45, 28] {
            overrun.push(TickTime {
                overdue: ms(d),
                late: ms(d) + us(5),
                ..on_time
            });
        }
        overrun.extend([on_time; 10]);
        let (v, text) = timekeeping(8, clean, &overrun, P);
        assert_eq!(v, Verdict::ReceivePath, "{text}");
        assert!(text.starts_with("RECEIVE PATH:"), "{text}");
        assert!(
            text.contains("longest call 95ms, 94.995ms by itself"),
            "{text}"
        );
        assert!(text.contains("overdue on entry 4, woke late 0"), "{text}");
        // The overrun is the receive path's even if the sender was late too.
        let late_sender = SenderTrace {
            late: ms(25),
            gaps: 0,
        };
        assert_eq!(
            timekeeping(8, late_sender, &overrun, P).0,
            Verdict::ReceivePathAndScheduling
        );
        // Heavy load at 5e68d47: every tick overdue, 30 ms calls of which
        // 24 ms waiting for a CPU, the sender 7 ms late (under half a
        // frame), no late wake. The host's, not the receive path's.
        let starved = TickTime {
            overdue: ms(10),
            late: ms(10) + us(5),
            call: ms(30),
            waited: ms(24),
            call_waited: ms(24),
        };
        let slowish = SenderTrace {
            late: ms(7),
            gaps: 0,
        };
        let (v, text) = timekeeping(0, slowish, &[starved; 120], P);
        assert_eq!(v, Verdict::HostLoad, "{text}");
        assert!(text.contains("only while the host held it back"), "{text}");
        assert!(text.contains("overdue on entry 120, woke late 0"), "{text}");
        // The first tick of a loop starts microseconds past its deadline:
        // within the slack, not overdue.
        let mut first = vec![on_time; 30];
        first[0].overdue = us(3);
        first[0].late = us(45);
        assert_eq!(
            timekeeping(0, clean, &first, 2 * P).0,
            Verdict::HostKeptTime
        );
        // Overdue ticks with no host signal are the receive path's (time
        // went somewhere on the ticking thread), short calls or not.
        let mut backlog = vec![on_time; 30];
        for t in &mut backlog[10..14] {
            t.overdue = ms(5);
            t.late = ms(5);
        }
        assert_eq!(timekeeping(0, clean, &backlog, P).0, Verdict::ReceivePath);
        // A long call alone; the half-rate test's 2P period absorbs a short
        // one. Without schedstat (macOS) the CPU wait reads zero and the
        // wall-clock call decides.
        let mut long_call = vec![on_time; 10];
        long_call[3].call = ms(25);
        assert_eq!(
            timekeeping(0, clean, &long_call, 2 * P).0,
            Verdict::HostKeptTime
        );
        assert_eq!(timekeeping(0, clean, &long_call, P).0, Verdict::ReceivePath);
        long_call[3].call = ms(70);
        assert_eq!(
            timekeeping(0, clean, &long_call, 2 * P).0,
            Verdict::ReceivePath
        );
        // Late wakes with no overrun: the host's scheduling.
        let mut late = vec![on_time; 30];
        for t in late.iter_mut().step_by(7) {
            t.late = ms(20);
        }
        let (v, text) = timekeeping(0, clean, &late, P);
        assert_eq!(v, Verdict::HostLoad, "{text}");
        assert!(text.starts_with("HOST LOAD OR SCHEDULING:"), "{text}");
        assert!(text.contains("woke late 5"), "{text}");
        // An overrun with late wakes as well names both.
        let mut both = overrun.clone();
        both[2].late = ms(20);
        assert_eq!(
            timekeeping(8, clean, &both, P).0,
            Verdict::ReceivePathAndScheduling
        );
        // The ticker starved of a CPU, calls short: the host's.
        let mut waiting = vec![on_time; 30];
        waiting[5].waited = ms(9);
        assert_eq!(timekeeping(0, clean, &waiting, P).0, Verdict::HostLoad);
        // The sender fell behind (late, or its own gaps at the sink pad)
        // with captures on time: host load.
        for sender in [
            late_sender,
            SenderTrace {
                late: us(30),
                gaps: 2,
            },
        ] {
            let (v, text) = timekeeping(0, sender, &[on_time; 30], P);
            assert_eq!(v, Verdict::HostLoad, "{text}");
        }
        // Gaps at the pull with nothing else wrong still never read as clean.
        assert_eq!(
            timekeeping(1, clean, &[on_time; 30], P).0,
            Verdict::HostLoad
        );
        // All clean.
        let (v, text) = timekeeping(0, clean, &[on_time; 120], P);
        assert_eq!(v, Verdict::HostKeptTime, "{text}");
        assert!(text.starts_with("host kept time"), "{text}");
    }

    fn wait_receiving(h: &SourceHandle) {
        let t = Instant::now();
        while !h.status().receiving && t.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Diagnostic, not a gate: how steadily this host's `videotestsrc`
    /// delivers live 1080p59.94 UYVY (inter-arrival histogram). Run with
    /// `--ignored --nocapture` when a pacing test misbehaves.
    #[test]
    #[ignore]
    fn test_source_arrival_jitter() {
        crate::file::init().unwrap();
        for pattern in ["smpte", "black"] {
            let desc = format!(
                "videotestsrc is-live=true pattern={pattern} ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001 ! {TEST_SINK_VIDEO}"
            );
            let rx = Receiver::open_test(&desc, 1, None).unwrap();
            let mut last = None;
            let mut deltas = Vec::new();
            for _ in 0..300 {
                let _s = rx.sinks.video.pull_sample().unwrap();
                let now = Instant::now();
                if let Some(l) = last {
                    deltas.push(now - l);
                }
                last = Some(now);
            }
            deltas.sort();
            let n = deltas.len();
            println!(
                "{pattern}: min {:?} p10 {:?} p50 {:?} p90 {:?} p99 {:?} max {:?}; >25ms: {}, <8ms: {}",
                deltas[0],
                deltas[n / 10],
                deltas[n / 2],
                deltas[n * 9 / 10],
                deltas[n * 99 / 100],
                deltas[n - 1],
                deltas
                    .iter()
                    .filter(|d| **d > Duration::from_millis(25))
                    .count(),
                deltas
                    .iter()
                    .filter(|d| **d < Duration::from_millis(8))
                    .count(),
            );
        }
    }

    /// A live 59.94 test source captured at host ticks: nearly every tick is
    /// a new frame, no tick blocks, the picture is the
    /// widened UYVY and the audio comes on the 800/801 cadence.
    /// The input trace on the live path (D-069 b), on a test source (not
    /// NDI: no `ndisrc`, so only the appsink's arrival and the capture are
    /// traced): a `sink` record per frame from the source's streaming
    /// thread, one `pull` per tick from the ticking thread with what the
    /// synchroniser held and did.
    #[test]
    fn traced_live_input_records_sink_and_pull() {
        use crate::trace::{Trace, TraceStage, pull};
        static T0: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        fn mono() -> u64 {
            T0.get_or_init(Instant::now).elapsed().as_nanos() as u64
        }
        let trace = Trace::new(4096, mono);
        let me = trace.register_current_thread("ticker");
        let opts = LiveOptions {
            audio_channels: 0,
            trace: Some(trace.clone()),
            ..LiveOptions::default()
        };
        let (mut input, h) = LiveInput::new(None, opts);
        h.select_test(&live_uyvy("")).unwrap();
        let mut b = Bufs::new(0);
        let mut next = Instant::now();
        let mut ticks = 0u64;
        let mut valid = 0u64;
        let t = Instant::now();
        while valid < 30 {
            if tick(&mut input, &mut b, &mut next).signal == SignalStatus::Valid {
                valid += 1;
            }
            ticks += 1;
            assert!(t.elapsed() < Duration::from_secs(20), "no frames");
        }
        drop(input);
        let mut recs = Vec::new();
        trace.drain(&mut recs);
        let of = |s: TraceStage| recs.iter().filter(move |r| r.stage == s);
        let pulls: Vec<_> = of(TraceStage::Pull).collect();
        assert_eq!(pulls.len() as u64, ticks);
        assert!(pulls.iter().all(|r| r.tid == me));
        let taken = pulls.iter().filter(|r| r.b == pull::TAKEN).count() as u64;
        let held = pulls.iter().filter(|r| r.b == pull::REPEATED).count() as u64;
        assert_eq!(taken + held, valid);
        assert!(
            pulls.iter().any(|r| r.b == pull::NO_SIGNAL),
            "the queue primes"
        );
        assert!(
            pulls
                .iter()
                .all(|r| (r.a & 0xFFFF_FFFF) <= QUEUE_CAP as u64)
        );
        let pulled: u64 = pulls.iter().map(|r| r.a >> 32).sum();
        let sinks: Vec<_> = of(TraceStage::Sink).collect();
        assert!(
            pulled >= taken && sinks.len() as u64 >= pulled,
            "{pulled} {}",
            sinks.len()
        );
        assert!(sinks.iter().all(|r| r.tid != me && r.tid == sinks[0].tid));
        assert!(sinks.windows(2).all(|w| w[1].a > w[0].a), "PTS advance");
        assert_eq!(of(TraceStage::Recv).count(), 0, "not NDI: no ndisrc");
        // Sixth amendment (b): the capture's pull is declared with the
        // probes, as on the file path.
        let declared = trace.declared_probes_for_test();
        assert!(
            declared.contains(&(TraceStage::Pull, true))
                && declared.contains(&(TraceStage::Sink, true)),
            "{declared:?}"
        );
    }

    /// Real-time (D-070): judged on how many host ticks got a new frame, so
    /// it runs alone in ci-local's serial step, never beside the parallel
    /// suite that starves its sender and ticker.
    #[test]
    #[ignore = "real-time: run serially, see ci-local step"]
    fn live_source_paced_at_host_ticks_delivers_pictures_and_audio() {
        let trace = diag_trace();
        let opts = LiveOptions {
            audio_channels: 2,
            trace: Some(trace.clone()),
            ..LiveOptions::default()
        };
        let (mut input, h) = LiveInput::new(None, opts);
        h.select_test(&format!("{} {}", live_uyvy(""), live_audio(2)))
            .unwrap();
        let mut b = Bufs::new(2);
        let mut next = Instant::now();
        // The first frames arrive while the receiver starts.
        let t = Instant::now();
        loop {
            let info = tick(&mut input, &mut b, &mut next);
            if info.signal == SignalStatus::Valid {
                break;
            }
            assert!(t.elapsed() < Duration::from_secs(10), "no frame in 10 s");
        }
        assert!(h.status().receiving);
        // Ticks before the first picture are `NoSignal` by design (the
        // queue primes); only the steady state is judged below.
        let primed = h.counts();
        // The sender's timekeeping is judged over the same window.
        let _ = sender_trace(&trace);
        let mut valid = 0;
        let mut ticks: Vec<TickTime> = Vec::with_capacity(120);
        let mut audio_total = 0u64;
        let mut seqs = Vec::new();
        for _ in 0..120 {
            let (info, tt) = tick_timed(&mut input, &mut b, &mut next);
            ticks.push(tt);
            if info.signal == SignalStatus::Valid {
                valid += 1;
                assert_eq!(info.source_bit_depth, 8);
            }
            audio_total += u64::from(info.audio_samples);
            seqs.push(info.device_sequence);
        }
        let c = h.counts();
        let mut calls: Vec<Duration> = ticks.iter().map(|t| t.call).collect();
        calls.sort();
        let (median_call, max_call) = (calls[calls.len() / 2], calls[calls.len() - 1]);
        let host = host_timekeeping(&c, &trace, &ticks, P);
        println!(
            "120 ticks: {valid} valid, counts {c:?}, call median {median_call:?} longest {max_call:?}; {host}"
        );
        // D-070: a gap at the pull means the sender fell behind, or capture
        // was away for more than four frames (the ticker late, or capture
        // overran: D-070 (d)). Checked first so such a run fails under the
        // verdict's name, never passes or fails as a count result.
        if strict() {
            assert_eq!(c.sender_gaps, 0, "gaps at the pull: {host}: {c:?}");
        }
        assert!(valid >= 110, "{valid} valid of 120: {c:?}; {host}");
        assert!(c.frames_8bit >= 1 && c.frames_10bit == 0, "{c:?}");
        assert!(seqs.windows(2).all(|w| w[1] > w[0]), "{seqs:?}");
        // The picture is the widened test pattern: every sample a multiple of 4.
        assert!(
            b.video
                .as_chunks::<2>()
                .0
                .iter()
                .all(|&s| u16::from_le_bytes(s) % 4 == 0)
        );
        // Timing is only meaningful in a release build: a debug build widens
        // a frame in tens of milliseconds and every tick runs late.
        if strict() {
            // Equal rates: the synchroniser absorbs the jitter; a few slips
            // from the host's own scheduling are allowed, a flapping edge is not.
            assert!(c.repeats + c.discarded <= 12, "{c:?}; {host}");
            assert_eq!(c.no_signal, primed.no_signal, "{c:?}; {host}");
            // Audio arrives in 800-sample buffers: one window per tick,
            // 4004 per five frames.
            assert!(
                (118 * 800..=121 * 801).contains(&audio_total),
                "{audio_total} {c:?}; {host}"
            );
            assert!(c.audio_underruns <= 4, "{c:?}; {host}");
            // The call never waits (structural: no timed wait in `capture`);
            // what it costs is widening plus bookkeeping. The median is the
            // gate; the longest call is host scheduling, reported above.
            assert!(
                median_call < Duration::from_millis(8),
                "median call {median_call:?}; {host}"
            );
        }
    }

    /// The sender stops (V2): the last picture is held for `hold_frames`
    /// ticks, then `NoSignal`, no error, no crash; a new selection brings
    /// pictures back. Real-time (D-070): the serial step runs it.
    #[test]
    #[ignore = "real-time: run serially, see ci-local step"]
    fn sender_stopping_holds_then_no_signal_and_reselect_recovers() {
        let trace = diag_trace();
        let opts = LiveOptions {
            hold_frames: 2,
            audio_channels: 0,
            trace: Some(trace.clone()),
            ..LiveOptions::default()
        };
        let (mut input, h) = LiveInput::new(None, opts);
        assert_eq!(input.audio_format(), None);
        h.select_test(&live_uyvy("num-buffers=30")).unwrap();
        let mut b = Bufs::new(0);
        let mut next = Instant::now();
        let mut seen: Vec<SignalStatus> = Vec::new();
        let mut ticks: Vec<TickTime> = Vec::with_capacity(120);
        for _ in 0..120 {
            let (info, tt) = tick_timed(&mut input, &mut b, &mut next);
            seen.push(info.signal);
            ticks.push(tt);
        }
        let valid = seen.iter().filter(|s| **s == SignalStatus::Valid).count();
        let first_valid = seen.iter().position(|s| *s == SignalStatus::Valid).unwrap();
        let last_valid = seen
            .iter()
            .rposition(|s| *s == SignalStatus::Valid)
            .unwrap();
        let c = h.counts();
        let host = host_timekeeping(&c, &trace, &ticks, P);
        println!("stop: {valid} valid, {c:?}; {host}");
        // 30 frames (fewer ticks in a slow debug build, where several arrive
        // per tick) plus two held ticks, then black to the end.
        assert!((3..=40).contains(&valid), "{valid}: {seen:?}; {host}");
        if strict() {
            assert!(valid >= 30, "{valid}: {seen:?} {c:?}; {host}");
        }
        if strict() {
            // A steady sender: no black in the middle of the run.
            assert!(
                seen[first_valid..=last_valid]
                    .iter()
                    .all(|s| *s == SignalStatus::Valid),
                "{seen:?}; {host}"
            );
        }
        assert!(
            seen[last_valid + 1..]
                .iter()
                .all(|s| *s == SignalStatus::NoSignal),
            "{seen:?}; {host}"
        );
        assert!(c.repeats >= 2, "{c:?}; {host}");
        assert!(c.no_signal > 50, "{c:?}; {host}");
        // Re-select: pictures return.
        h.select_test(&live_uyvy("")).unwrap();
        let t = Instant::now();
        let mut back = false;
        while t.elapsed() < Duration::from_secs(10) {
            if tick(&mut input, &mut b, &mut next).signal == SignalStatus::Valid {
                back = true;
                break;
            }
        }
        assert!(back);
        assert_eq!(h.counts().selects, 2);
    }

    /// A 720p sender (V3): `WrongFormat` with no picture, every tick, with
    /// the format named; the house format returning recovers.
    #[test]
    fn other_format_is_wrong_format_then_recovers() {
        let opts = LiveOptions {
            audio_channels: 0,
            ..LiveOptions::default()
        };
        let (mut input, h) = LiveInput::new(None, opts);
        h.select_test(&format!(
            "videotestsrc is-live=true ! video/x-raw,format=UYVY,width=1280,height=720,framerate=60000/1001 ! {TEST_SINK_VIDEO}"
        ))
        .unwrap();
        let mut b = Bufs::new(0);
        b.video.fill(0xAB);
        let mut next = Instant::now();
        let mut wrong = 0;
        let t = Instant::now();
        while wrong < 20 && t.elapsed() < Duration::from_secs(10) {
            let info = tick(&mut input, &mut b, &mut next);
            if let SignalStatus::WrongFormat(v) = info.signal {
                wrong += 1;
                assert_eq!((v.raster.width, v.raster.height), (1280, 720));
                assert_eq!(info.audio_samples, 0);
            } else {
                assert_eq!(info.signal, SignalStatus::NoSignal, "{info:?}");
            }
        }
        assert_eq!(wrong, 20);
        // No picture was written.
        assert!(b.video.iter().all(|&x| x == 0xAB));
        let s = h.status();
        assert!(s.last_problems.iter().any(|p| p.contains("1280")), "{s:?}");
        assert!(
            s.last_format
                .as_deref()
                .unwrap_or("")
                .contains("width=(int)1280"),
            "{s:?}"
        );
        h.select_test(&live_uyvy("")).unwrap();
        let t = Instant::now();
        let mut back = false;
        while t.elapsed() < Duration::from_secs(10) {
            if tick(&mut input, &mut b, &mut next).signal == SignalStatus::Valid {
                back = true;
                break;
            }
        }
        assert!(back);
        assert!(h.status().last_problems.is_empty());
    }

    /// A sender faster than the host: the newest frame wins, the older ones
    /// are discarded and show as a gap in `device_sequence`, never as a
    /// sender gap (D-070: the stream itself arrived whole). Real-time: the
    /// serial step runs it.
    #[test]
    #[ignore = "real-time: run serially, see ci-local step"]
    fn faster_sender_is_discarded_down_to_depth_with_gaps() {
        let trace = diag_trace();
        let opts = LiveOptions {
            audio_channels: 0,
            trace: Some(trace.clone()),
            ..LiveOptions::default()
        };
        let (mut input, h) = LiveInput::new(None, opts);
        h.select_test(&format!(
            "videotestsrc is-live=true ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001 ! {TEST_SINK_VIDEO}"
        ))
        .unwrap();
        let mut b = Bufs::new(0);
        wait_receiving(&h);
        std::thread::sleep(Duration::from_millis(200));
        let _ = sender_trace(&trace);
        // Ticks at half rate: every capture finds about two frames queued.
        let mut seqs = Vec::new();
        let mut valid = 0;
        let mut ticks = Vec::with_capacity(30);
        let mut next = Instant::now();
        for _ in 0..30 {
            let at = next;
            next += 2 * P;
            let (info, tt) = TickTime::run(at, || {
                input.capture(
                    FrameBufMut {
                        layout: PixelLayout::Planar16,
                        video: &mut b.video,
                        audio: &mut b.audio,
                        anc: &mut b.anc,
                    },
                    P,
                )
            });
            let info = info.unwrap();
            ticks.push(tt);
            if info.signal == SignalStatus::Valid {
                valid += 1;
            }
            seqs.push(info.device_sequence);
        }
        let c = h.counts();
        let s = h.status();
        let host = host_timekeeping(&c, &trace, &ticks, 2 * P);
        println!("half-rate ticks: {valid} valid, {seqs:?} {c:?} {s:?}; {host}");
        if strict() {
            // The synchroniser's discards are not sender gaps (D-070).
            assert_eq!(c.sender_gaps, 0, "gaps at the pull: {host}: {c:?}");
        }
        // One frame in two is discarded and shows as a sequence gap.
        assert!(c.discarded >= 15, "{c:?}; {host}");
        assert!(
            seqs.windows(2).filter(|w| w[1] > w[0] + 1).count() >= 15,
            "{seqs:?}; {host}"
        );
        assert!(valid >= 25, "{valid} {c:?}; {host}");
        if strict() {
            assert_eq!(valid, 30, "{c:?}; {host}");
            assert!(c.discarded >= 25, "{c:?}; {host}");
        }
    }

    /// Frames lost before the receiver's sink are sender gaps, counted as
    /// they arrive (D-070): a test source that drops about half its frames
    /// upstream. Only needs one gap, so it is not real-time and runs in the
    /// parallel suite.
    #[test]
    fn upstream_drops_count_as_sender_gaps() {
        let opts = LiveOptions {
            audio_channels: 0,
            ..LiveOptions::default()
        };
        let (mut input, h) = LiveInput::new(None, opts);
        h.select_test(&format!(
            "videotestsrc is-live=true ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001 ! identity drop-probability=0.5 ! {TEST_SINK_VIDEO}"
        ))
        .unwrap();
        let mut b = Bufs::new(0);
        let mut next = Instant::now();
        let t = Instant::now();
        while h.counts().sender_gaps == 0 && t.elapsed() < Duration::from_secs(10) {
            tick(&mut input, &mut b, &mut next);
        }
        let c = h.counts();
        println!("upstream drops: {c:?}");
        assert!(c.sender_gaps >= 1 && c.frames >= 1, "{c:?}");
    }

    /// Feeds `frames` host frames of mono audio stamped from grid index
    /// `base` (the sample values encode their own index), pushed two frames
    /// ahead of the window taken, as a sender does; returns the frames whose
    /// audio was wrong or short. Asserts the FIFO never outgrows its
    /// capacity (a reallocation would be an allocation on the capture
    /// thread).
    fn feed_grid(g: &mut AudioGrid, c: &Counters, base: u64, frames: u64) -> u64 {
        let ns = |idx: u64| idx * NS_PER_S / HOUSE_RATE;
        let code = |idx: u64| (idx % 4096) as i32;
        let mk = |start: u64, n: usize| -> Vec<u8> {
            (0..n)
                .flat_map(|i| (code(start + i as u64) as f32 / 8_388_608.0).to_le_bytes())
                .collect()
        };
        let cap = g.fifo.capacity();
        let mut out = vec![0i32; MAX_SAMPLES_PER_FRAME];
        let mut pushed = base;
        let mut bad = 0;
        for k in 0..frames {
            let from = base + k * 4004 / 5;
            let to = base + (k + 1) * 4004 / 5;
            while pushed < to + 1602 {
                g.push(Some(ns(pushed)), &mk(pushed, 800), 1, c);
                pushed += 800;
                assert!(g.fifo.len() <= g.max_samples * g.channels);
                assert_eq!(g.fifo.capacity(), cap, "the FIFO reallocated");
            }
            let n = u64::from(g.take(ns(from), ns(to), &mut out, c));
            let ok =
                n == to - from && (0..n as usize).all(|i| out[i] >> 8 == code(from + i as u64));
            if !ok {
                bad += 1;
            }
        }
        bad
    }

    /// Review F4: after a sender pause longer than the FIFO (8 frames), the
    /// grid re-anchors on the new audio's timestamps; every window after the
    /// pause is whole and in place. A short pause is filled with silence
    /// and stays in place as well.
    #[test]
    fn audio_grid_stays_aligned_after_long_and_short_gaps() {
        let c = Counters::default();
        let mut g = AudioGrid::new(1);
        assert_eq!(feed_grid(&mut g, &c, 0, 60), 0, "steady state");
        // The sender pauses 10 s (picture and sound), then resumes.
        let resume = 10 * HOUSE_RATE;
        assert_eq!(
            feed_grid(&mut g, &c, resume, 120),
            0,
            "after a 10 s pause: {:?}",
            c.snapshot()
        );
        // A short pause (2400 samples after the last window, well inside the
        // FIFO): silence, in place.
        let resume2 = resume + 120 * 4004 / 5 + 1602 + 2400;
        let short = feed_grid(&mut g, &c, resume2, 60);
        assert_eq!(short, 0, "after a short pause: {:?}", c.snapshot());
        assert!(c.snapshot().audio_gaps >= 2, "{:?}", c.snapshot());
    }
}
