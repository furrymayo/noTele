//! [`FileInput`]: a file decoded through GStreamer into `Planar16` frames.

use super::{
    FORMAT, FRAME_BYTES, ProbeA, StreamFormat, add_trace_probe, clock, frame_index_at, init,
    is_hardware, klass, make, mono_now, pad_owner, pending_error, plane_rows, wait_state,
};
use crate::trace::{STREAM_DECODEBIN_OUT, Selected, StreamIdFn, Trace, TraceStage, pull};
use crate::{CaptureInfo, FrameBufMut, IoError, SignalStatus, VideoInput};
use gstreamer as gst;
use gstreamer::glib;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use notele_core::video::{AudioFormat, PixelLayout, VideoFormat};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// How long opening a file may take to decode its first frame.
const PREROLL_TIMEOUT: Duration = Duration::from_secs(30);

/// `GstAutoplugSelectResult` values of decodebin's `autoplug-select`.
const AUTOPLUG_TRY: i32 = 0;
const AUTOPLUG_SKIP: i32 = 2;

/// What [`FileInput::open`] found in the file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileInputInfo {
    pub path: PathBuf,
    /// The decoder element that runs (factory name, e.g. `avdec_prores`).
    pub decoder: String,
    /// The decoder's output, checked against the house format before any
    /// layout conversion.
    pub decoded: StreamFormat,
    /// Frames the container announces (its duration at 60000/1001), the
    /// count checked at end of stream. `None` if the container gives no
    /// duration; then the end-of-stream count is not checked and the input
    /// says so in [`FileInputInfo::notes`].
    pub expected_frames: Option<u64>,
    /// Audio streams in the file. Phase 1 file input carries no audio
    /// (SPEC §6.4): they are counted and reported, not delivered.
    pub audio_streams: u32,
    /// Hardware decoders skipped in favour of software ones.
    pub skipped_hardware: Vec<String>,
    pub notes: Vec<String>,
}

/// A file read frame by frame (SPEC §12.1, `file:` backend).
pub struct FileInput {
    pipeline: gst::Pipeline,
    sink: gst_app::AppSink,
    info: FileInputInfo,
    delivered: u64,
    first_pts: Option<u64>,
    finished: bool,
    /// The input trace (D-069), when configured: `pull` records here.
    trace: Option<Trace>,
}

impl FileInput {
    /// Opens `path`, decodes its first frame and checks the decoder's output
    /// against the house format (SPEC §6.1). Anything else is refused with
    /// [`IoError::UnsupportedFormat`] or a [`IoError::Device`] naming every
    /// difference; nothing is converted except the memory layout (for
    /// example v210 to `Planar16`, which is lossless).
    pub fn open(path: &Path) -> Result<FileInput, IoError> {
        FileInput::open_traced(path, None)
    }

    /// [`FileInput::open`] with the input trace of D-069 (b): read-only
    /// probes on `filesrc` (`read`), the demuxer's video pad (`demux`), the
    /// decoder's pads (`dec_in`, `dec_out`; for raw video, which has no
    /// decoder, `dec_out` is `decodebin`'s output) and `videoconvert`'s
    /// output (`conv`), and a `pull` record per [`VideoInput::capture`].
    /// `None` attaches nothing and allocates nothing for a trace.
    pub fn open_traced(path: &Path, trace: Option<Trace>) -> Result<FileInput, IoError> {
        init()?;
        if !path.is_file() {
            return Err(IoError::Device(format!("no such file: {}", path.display())));
        }
        let location = path
            .to_str()
            .ok_or_else(|| IoError::Device(format!("path is not UTF-8: {}", path.display())))?;
        let pipeline = gst::Pipeline::with_name("notele-file-in");
        let src = make("filesrc", "src")?;
        src.set_property("location", location);
        let decode = make("decodebin", "decode")?;
        let convert = make("videoconvert", "convert")?;
        // Only layout changes happen here (the decoder's output is checked
        // to be 10-bit 4:2:2 first); dithering would only apply to a depth
        // reduction, which never happens, but it is off on principle.
        convert.set_property_from_str("dither", "none");
        let sink = gst_app::AppSink::builder()
            .name("sink")
            .caps(
                &gst_video::VideoCapsBuilder::new()
                    .format(gst_video::VideoFormat::I42210le)
                    .build(),
            )
            .sync(false)
            .max_buffers(4)
            .drop(false)
            .enable_last_sample(false)
            .build();
        pipeline
            .add_many([&src, &decode, &convert, sink.upcast_ref()])
            .map_err(|e| IoError::Device(format!("building decode pipeline: {e}")))?;
        src.link(&decode)
            .map_err(|e| IoError::Device(format!("linking filesrc: {e}")))?;
        convert
            .link(&sink)
            .map_err(|e| IoError::Device(format!("linking videoconvert: {e}")))?;
        let selection = match &trace {
            Some(t) => Some((t.clone(), attach_file_probes(t, &src, &decode, &convert)?)),
            None => None,
        };

        // Software decoders only: skip any factory whose class says
        // Hardware, so a file decodes to the same samples on every host.
        let skipped = Arc::new(Mutex::new(Vec::<String>::new()));
        let select_type = glib::Type::from_name("GstAutoplugSelectResult").ok_or_else(|| {
            IoError::Device("decodebin's GstAutoplugSelectResult type is not registered".into())
        })?;
        let enum_class = glib::EnumClass::with_type(select_type)
            .ok_or_else(|| IoError::Device("GstAutoplugSelectResult is not an enum".into()))?;
        if enum_class.to_value(AUTOPLUG_TRY).is_none()
            || enum_class.to_value(AUTOPLUG_SKIP).is_none()
        {
            return Err(IoError::Device(
                "GstAutoplugSelectResult lacks try/skip".into(),
            ));
        }
        let skipped_cb = Arc::clone(&skipped);
        decode.connect("autoplug-select", false, move |args| {
            let hw = args
                .get(3)
                .and_then(|v| v.get::<gst::ElementFactory>().ok())
                .filter(is_hardware);
            let code = match hw {
                Some(f) => {
                    if let Ok(mut s) = skipped_cb.lock() {
                        let n = f.name().to_string();
                        if !s.contains(&n) {
                            s.push(n);
                        }
                    }
                    AUTOPLUG_SKIP
                }
                None => AUTOPLUG_TRY,
            };
            glib::EnumClass::with_type(select_type).and_then(|c| c.to_value(code))
        });

        // D-012 workaround: gst-libav video decoders run with slice
        // threading, never frame threading. With frame threading
        // (`thread-type=auto` picks it), `avdec_prores` of gst-libav 1.24.1
        // over FFmpeg 6.1 (Ubuntu 24.04) drops the last frame when it drains
        // at end of stream: 119 of 120 frames, 599 of 600 (the spike's run
        // E), on every run; slice threading delivers every frame.
        // gst-libav 1.26.6 and 1.28.8 do not drop it. Threading never
        // changes the decoded samples.
        let slice_set = Arc::new(Mutex::new(Vec::<String>::new()));
        let slice_cb = Arc::clone(&slice_set);
        decode
            .downcast_ref::<gst::Bin>()
            .ok_or_else(|| IoError::Device("decodebin is not a bin".into()))?
            .connect_deep_element_added(move |_, _, element| {
                let is_libav_decoder = element.factory().is_some_and(|f| {
                    f.name().starts_with("avdec_") && klass(&f).contains("Decoder")
                });
                if is_libav_decoder && element.find_property("thread-type").is_some() {
                    element.set_property_from_str("thread-type", "slice");
                    if let (Some(f), Ok(mut s)) = (element.factory(), slice_cb.lock()) {
                        s.push(f.name().to_string());
                    }
                }
            });

        // The first video stream goes to the converter; every other stream
        // (audio, a second video track) ends in a fakesink so the demuxer
        // never stalls on an unlinked pad. Audio streams are counted.
        let audio_streams = Arc::new(AtomicU32::new(0));
        let audio_cb = Arc::clone(&audio_streams);
        let pipeline_weak = pipeline.downgrade();
        let convert_weak = convert.downgrade();
        decode.connect_pad_added(move |_, pad| {
            let (Some(pipeline), Some(convert)) = (pipeline_weak.upgrade(), convert_weak.upgrade())
            else {
                return;
            };
            let caps = pad.current_caps().unwrap_or_else(|| pad.query_caps(None));
            let media = caps
                .structure(0)
                .map(|s| s.name().to_string())
                .unwrap_or_default();
            if media.starts_with("audio/") {
                audio_cb.fetch_add(1, Ordering::Relaxed);
            }
            if media == "video/x-raw"
                && let Some(sinkpad) = convert.static_pad("sink")
                && !sinkpad.is_linked()
            {
                // The trace's probes follow this stream only (review S3),
                // decided before the first of its buffers reaches
                // videoconvert.
                if let Some((t, pads)) = &selection {
                    select_stream(t, pad, pads);
                }
                // A failed link surfaces as a not-linked error on the bus.
                let _ = pad.link(&sinkpad);
                return;
            }
            if let Ok(fake) = gst::ElementFactory::make("fakesink")
                .property("sync", false)
                .property("async", false)
                .build()
                && pipeline.add(&fake).is_ok()
            {
                let _ = fake.sync_state_with_parent();
                if let Some(fp) = fake.static_pad("sink") {
                    let _ = pad.link(&fp);
                }
            }
        });

        wait_state(&pipeline, gst::State::Paused, PREROLL_TIMEOUT).inspect_err(|_| {
            let _ = pipeline.set_state(gst::State::Null);
        })?;

        let decoded_caps = convert
            .static_pad("sink")
            .and_then(|p| p.current_caps())
            .ok_or_else(|| {
                let _ = pipeline.set_state(gst::State::Null);
                IoError::Device(format!("{location}: no video stream was decoded"))
            })?;
        let mut decoded = StreamFormat::from_caps(&decoded_caps)?;
        let duration = pipeline.query_duration::<gst::ClockTime>();
        let mut notes = Vec::new();
        // A one-frame QuickTime file has no frame rate of its own (qtdemux
        // reports 0/1, a still image). Its duration is its rate then: one
        // house frame period, to within a microsecond, is accepted.
        if decoded.fps_num == 0
            && let Some(d) = duration
        {
            let period = super::frame_pts_ns(1, FORMAT.rate);
            if d.nseconds().abs_diff(period) < 1_000 {
                decoded.fps_num = i32::try_from(FORMAT.rate.num).unwrap_or(0);
                decoded.fps_den = i32::try_from(FORMAT.rate.den).unwrap_or(0);
                notes.push(format!(
                    "single-frame file: no frame rate in the stream, rate taken from its duration ({} ns)",
                    d.nseconds()
                ));
            }
        }
        if let Some(e) = decoded.refusal(location) {
            let _ = pipeline.set_state(gst::State::Null);
            return Err(e);
        }

        let mut decoder = String::new();
        for e in pipeline.iterate_recurse().into_iter().flatten() {
            if e.is::<gst::Bin>() {
                continue; // decodebin's own class says Decoder too
            }
            if let Some(f) = e.factory()
                && klass(&f).contains("Decoder")
            {
                decoder = f.name().to_string();
            }
        }
        if decoder.is_empty() {
            decoder = "none (raw video)".into();
        }

        let expected_frames = duration.map(|d| frame_index_at(d.nseconds(), FORMAT.rate));
        if expected_frames.is_none() {
            notes.push(
                "the container gives no duration: the end-of-stream frame count is not checked"
                    .into(),
            );
        }
        let audio = audio_streams.load(Ordering::Relaxed);
        if audio > 0 {
            notes.push(format!(
                "{audio} audio stream(s) present and not carried (Phase 1 file input, SPEC §6.4)"
            ));
        }
        let skipped_hardware = skipped.lock().map(|s| s.clone()).unwrap_or_default();
        if let Ok(s) = slice_set.lock()
            && !s.is_empty()
        {
            notes.push(format!(
                "{} run with slice threading, not frame threading (D-012 workaround)",
                s.join(", ")
            ));
        }

        wait_state(&pipeline, gst::State::Playing, PREROLL_TIMEOUT).inspect_err(|_| {
            let _ = pipeline.set_state(gst::State::Null);
        })?;

        Ok(FileInput {
            pipeline,
            sink,
            info: FileInputInfo {
                path: path.to_path_buf(),
                decoder,
                decoded,
                expected_frames,
                audio_streams: audio,
                skipped_hardware,
                notes,
            },
            delivered: 0,
            first_pts: None,
            finished: false,
            trace,
        })
    }

    pub fn info(&self) -> &FileInputInfo {
        &self.info
    }

    /// Frames delivered so far.
    pub fn frames_delivered(&self) -> u64 {
        self.delivered
    }

    /// The end-of-stream check (D-012): the frames delivered must equal the
    /// frames the container announced.
    fn end_of_stream(&mut self) -> IoError {
        self.finished = true;
        let _ = self.pipeline.set_state(gst::State::Null);
        match self.info.expected_frames {
            Some(n) if n != self.delivered => IoError::Device(format!(
                "{}: end of stream after {} of {n} frames (frame count check, D-012)",
                self.info.path.display(),
                self.delivered
            )),
            _ => IoError::EndOfStream,
        }
    }

    fn fail(&mut self, e: IoError) -> IoError {
        self.finished = true;
        let _ = self.pipeline.set_state(gst::State::Null);
        e
    }
}

/// The file pipeline's trace probes (D-069 b; amendment b). `filesrc` and
/// `videoconvert` are ours; the demuxer and the decoder appear inside
/// `decodebin` while it autoplugs and are found by their element class.
/// Each demuxer source pad and each decoder gets a stream slot where it
/// appears (its signal callback), and its probes tag their records with it;
/// per buffer a probe only pushes. Which slot is the delivered stream is
/// written when FileInput links decodebin's output to videoconvert
/// ([`select_stream`]); the report reads that stream's records only.
/// `decodebin`'s output (videoconvert's input) is traced as `dec_out` on
/// slot [`STREAM_DECODEBIN_OUT`]: the report uses it when no decoder
/// carries the selected stream (raw video).
fn attach_file_probes(
    t: &Trace,
    src: &gst::Element,
    decode: &gst::Element,
    convert: &gst::Element,
) -> Result<Arc<StreamPads>, IoError> {
    let pad = |e: &gst::Element, name: &str| {
        e.static_pad(name)
            .ok_or_else(|| IoError::Device(format!("{} has no {name} pad", e.name())))
    };
    add_trace_probe(
        &pad(src, "src")?,
        t,
        TraceStage::Read,
        ProbeA::Offset,
        None,
        "the demuxer's thread (it pulls); every track of the file is read through it",
    );
    if add_trace_probe(
        &pad(convert, "sink")?,
        t,
        TraceStage::DecOut,
        ProbeA::Pts,
        Some(STREAM_DECODEBIN_OUT),
        "decodebin's output: the selected stream's dec_out when no decoder carries it (raw video)",
    ) {
        t.stream_stage(
            STREAM_DECODEBIN_OUT,
            TraceStage::DecOut,
            "decodebin output (videoconvert sink)",
        );
    }
    add_trace_probe(
        &pad(convert, "src")?,
        t,
        TraceStage::Conv,
        ProbeA::Pts,
        None,
        "the appsink's arrival",
    );
    // `pull` is the capture call itself, recorded whenever the input has a
    // trace: declared with the probes (fifth amendment b).
    t.declare_probe(TraceStage::Pull, true);
    let pads = Arc::new(StreamPads::default());
    let tc = t.clone();
    let pc = Arc::clone(&pads);
    decode
        .downcast_ref::<gst::Bin>()
        .ok_or_else(|| IoError::Device("decodebin is not a bin".into()))?
        .connect_deep_element_added(move |_, _, element| {
            let Some(f) = element.factory() else {
                return;
            };
            let k = klass(&f);
            if k.contains("Demuxer") {
                let (td, pd) = (tc.clone(), Arc::clone(&pc));
                element.connect_pad_added(move |_, pad| {
                    if pad.direction() == gst::PadDirection::Src {
                        traced_stream(&td, &pd, &[(pad.clone(), TraceStage::Demux)], pad);
                    }
                });
            } else if k.contains("Decoder")
                && !element.is::<gst::Bin>()
                && let (Some(sink), Some(src)) =
                    (element.static_pad("sink"), element.static_pad("src"))
            {
                traced_stream(
                    &tc,
                    &pc,
                    &[(sink.clone(), TraceStage::DecIn), (src, TraceStage::DecOut)],
                    &sink,
                );
            }
        });
    Ok(pads)
}

/// Every traced stream slot and its pads, for the selection by pad ancestry
/// (written where pads appear and read at the link; never per buffer).
#[derive(Default)]
pub(crate) struct StreamPads {
    slots: Mutex<Vec<(u8, Vec<glib::WeakRef<gst::Pad>>)>>,
}

/// A slot for a demuxer pad or a decoder that just appeared, with probes on
/// `probes` tagged with it; `id_pad` carries its stream id (read by the
/// trace's writer once its `stream-start` has passed). A ninth is not
/// traced (the trace notes it).
fn traced_stream(
    t: &Trace,
    pads: &StreamPads,
    probes: &[(gst::Pad, TraceStage)],
    id_pad: &gst::Pad,
) {
    let weak = id_pad.downgrade();
    let resolve: StreamIdFn = Box::new(move || {
        weak.upgrade()
            .and_then(|p| p.stream_id())
            .map(|s| s.to_string())
    });
    let Some(slot) = t.stream_slot(pad_owner(id_pad), Some(resolve)) else {
        return;
    };
    for (p, stage) in probes {
        if add_trace_probe(p, t, *stage, ProbeA::Pts, Some(slot), "") {
            t.stream_stage(slot, *stage, &pad_owner(id_pad));
        }
    }
    if let Ok(mut s) = pads.slots.lock() {
        s.push((slot, probes.iter().map(|(p, _)| p.downgrade()).collect()));
    }
}

/// The stream id a pad carries (its own sticky `stream-start`, else its
/// ghost pad's target's).
fn stream_id_of(pad: &gst::Pad) -> Option<String> {
    pad.stream_id()
        .or_else(|| {
            pad.downcast_ref::<gst::GhostPad>()
                .and_then(|g| g.target())
                .and_then(|p| p.stream_id())
        })
        .map(|s| s.to_string())
}

/// The pads upstream of `pad` (through ghost targets, internal links and
/// peers), `pad` first.
fn ancestry(pad: &gst::Pad) -> Vec<gst::Pad> {
    let mut out = Vec::new();
    let mut cur = pad
        .downcast_ref::<gst::GhostPad>()
        .and_then(|g| g.target())
        .unwrap_or_else(|| pad.clone());
    out.push(pad.clone());
    for _ in 0..32 {
        out.push(cur.clone());
        let Some(sink) = cur.iterate_internal_links().into_iter().flatten().next() else {
            break;
        };
        out.push(sink.clone());
        let Some(peer) = sink.peer() else {
            break;
        };
        cur = peer;
    }
    out
}

#[cfg(test)]
impl StreamPads {
    pub(crate) fn add_for_test(&self, slot: u8, pads: &[gst::Pad]) {
        if let Ok(mut s) = self.slots.lock() {
            s.push((slot, pads.iter().map(|p| p.downgrade()).collect()));
        }
    }
}

#[cfg(test)]
pub(crate) fn ancestry_slots_for_test(pad: &gst::Pad, pads: &StreamPads) -> Vec<u8> {
    ancestry_slots(pad, pads)
}

#[cfg(test)]
pub(crate) fn decoder_upstream_for_test(pad: &gst::Pad) -> bool {
    decoder_upstream(pad)
}

/// The traced slots whose pads are upstream of `pad`.
fn ancestry_slots(pad: &gst::Pad, pads: &StreamPads) -> Vec<u8> {
    let up = ancestry(pad);
    pads.slots
        .lock()
        .map(|s| {
            s.iter()
                .filter(|(_, ps)| {
                    ps.iter()
                        .filter_map(glib::WeakRef::upgrade)
                        .any(|p| up.contains(&p))
                })
                .map(|(slot, _)| *slot)
                .collect()
        })
        .unwrap_or_default()
}

/// Whether a decoder (an element of class Decoder that is not a bin, so not
/// decodebin itself) is upstream of `pad`: the selected stream's decoder
/// decision (amendment 2 b), whether or not that decoder got a slot.
fn decoder_upstream(pad: &gst::Pad) -> bool {
    ancestry(pad).iter().any(|p| {
        p.parent_element().is_some_and(|e| {
            !e.is::<gst::Bin>() && e.factory().is_some_and(|f| klass(&f).contains("Decoder"))
        })
    })
}

/// At the link of decodebin's `pad` to videoconvert: which stream reaches
/// it, by its stream id, else by the traced pads upstream of it, else
/// unknown (amendment b), with whether a decoder carries it.
fn select_stream(t: &Trace, pad: &gst::Pad, pads: &StreamPads) {
    let sel = match stream_id_of(pad) {
        Some(id) => Selected::Id(id),
        None => match ancestry_slots(pad, pads) {
            v if v.is_empty() => Selected::Unknown(
                "no stream id on decodebin's pad and no traced pad upstream of it".into(),
            ),
            v => Selected::Slots(v),
        },
    };
    t.select(sel, Some(decoder_upstream(pad)));
}

impl Drop for FileInput {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl VideoInput for FileInput {
    fn format(&self) -> VideoFormat {
        FORMAT
    }

    fn audio_format(&self) -> Option<AudioFormat> {
        None
    }

    /// Delivers the next frame into a `Planar16` buffer. At the end of the
    /// file it returns [`IoError::EndOfStream`] if exactly the announced
    /// number of frames was delivered, and an error naming both counts
    /// otherwise. A timestamp that is not the next frame's is an error.
    fn capture(
        &mut self,
        into: FrameBufMut<'_>,
        timeout: Duration,
    ) -> Result<CaptureInfo, IoError> {
        if self.finished {
            return Err(IoError::EndOfStream);
        }
        if into.layout != PixelLayout::Planar16 {
            return Err(IoError::Device(format!(
                "file input writes Planar16 frames (SPEC §6.3), got a {:?} buffer",
                into.layout
            )));
        }
        if into.video.len() < FRAME_BYTES {
            return Err(IoError::Device(format!(
                "frame buffer holds {} bytes, a Planar16 frame needs {FRAME_BYTES}",
                into.video.len()
            )));
        }
        let t0 = self.trace.as_ref().map(Trace::now);
        let pulled = self.sink.try_pull_sample(clock(timeout));
        let pull_done = |outcome: u64| {
            if let (Some(t), Some(t0)) = (&self.trace, t0) {
                t.record(TraceStage::Pull, t.now().saturating_sub(t0), outcome);
            }
        };
        let Some(sample) = pulled else {
            if self.sink.is_eos() {
                pull_done(pull::END);
                return Err(self.end_of_stream());
            }
            let bus_error = self.pipeline.bus().and_then(|b| pending_error(&b));
            pull_done(if bus_error.is_some() {
                pull::ERROR
            } else {
                pull::TIMEOUT
            });
            return Err(match bus_error {
                Some(e) => self.fail(e),
                None => IoError::Timeout,
            });
        };
        pull_done(pull::TAKEN);
        let caps = sample
            .caps()
            .ok_or_else(|| IoError::Device("decoded sample without caps".into()))?;
        let vinfo = gst_video::VideoInfo::from_caps(caps)
            .map_err(|e| IoError::Device(format!("decoded caps {caps}: {e}")))?;
        if (vinfo.width(), vinfo.height()) != (FORMAT.raster.width, FORMAT.raster.height)
            || vinfo.format() != gst_video::VideoFormat::I42210le
        {
            let e = IoError::Device(format!("decoded format changed mid-stream to {caps}"));
            return Err(self.fail(e));
        }
        let buffer = sample
            .buffer()
            .ok_or_else(|| IoError::Device("decoded sample without a buffer".into()))?;

        // Frame-accurate timing: frame k must carry frame k's timestamp,
        // relative to the first frame (a container may start at an offset).
        let pts = buffer
            .pts()
            .ok_or_else(|| IoError::Device(format!("frame {} has no timestamp", self.delivered)))?
            .nseconds();
        let first = *self.first_pts.get_or_insert(pts);
        let rel = pts.checked_sub(first).ok_or_else(|| {
            IoError::Device(format!(
                "frame {} is timestamped before the first frame",
                self.delivered
            ))
        })?;
        let index = frame_index_at(rel, FORMAT.rate);
        if index != self.delivered {
            let e = IoError::Device(format!(
                "{}: frame {} carries the timestamp of frame {index} (a gap or repeat)",
                self.info.path.display(),
                self.delivered
            ));
            return Err(self.fail(e));
        }

        let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &vinfo)
            .map_err(|_| IoError::Device("mapping a decoded frame".into()))?;
        let mut off = 0;
        for (plane, (row_bytes, rows, stride)) in (0u32..).zip(plane_rows(&vinfo)) {
            let data = frame
                .plane_data(plane)
                .map_err(|e| IoError::Device(format!("plane {plane}: {e}")))?;
            for r in 0..rows {
                let src = data
                    .get(r * stride..r * stride + row_bytes)
                    .ok_or_else(|| IoError::Device(format!("plane {plane} row {r} short")))?;
                into.video[off..off + row_bytes].copy_from_slice(src);
                off += row_bytes;
            }
        }
        into.anc.clear();
        let info = CaptureInfo {
            device_sequence: self.delivered,
            received_at: mono_now(),
            timecode: None,
            audio_samples: 0,
            signal: SignalStatus::Valid,
            source_bit_depth: 10,
        };
        self.delivered += 1;
        Ok(info)
    }
}
