//! File input and output through GStreamer (card M2-06; docs/SPEC.md §6,
//! §12.2; D-009, D-012). Behind the `file` feature.
//!
//! [`FileInput`] decodes a file into `Planar16` frames (SPEC §6.3) and
//! [`FileOutput`] encodes `Planar16` frames into a QuickTime file, either
//! uncompressed v210 (lossless) or ProRes 422 HQ. Both check the house format
//! (SPEC §6.1: 1920 x 1080, 60000/1001, progressive, 10-bit 4:2:2, BT.709,
//! limited range) at every boundary and count frames there (D-012):
//!
//! - **Open.** The decoder's own output (before any layout conversion) must
//!   be the house format; anything else is refused, never converted. The
//!   container's duration gives the expected frame count. The colour check
//!   sees GStreamer's colorimetry, which for a 1080-line file without
//!   colour tags is BT.709 limited range by default (the HD convention):
//!   untagged files are accepted, files tagged otherwise are refused.
//! - **Every frame.** The timestamp must be the next frame's: a gap or a
//!   repeat is an error, not a silent skip.
//! - **End of stream.** Fewer or more frames than the container announced is
//!   an error: this is the check that catches the end-of-stream frame loss
//!   seen on GStreamer 1.24.2 (D-012).
//! - **Output.** Every presented frame must reach the muxer, and the written
//!   file is re-opened and must announce the house format and exactly the
//!   frames presented. Its colour atom is rewritten to state limited range,
//!   which `qtmux` leaves out (module `mov`).
//!
//! Decoders are software only: hardware decoders (element class
//! `Hardware`, e.g. VideoToolbox) are skipped, so the same file decodes to
//! the same samples on every host. Which decoder ran is reported
//! ([`FileInputInfo::decoder`]).
//!
//! Not carried yet (reported, not faked; SPEC §6.4): audio and ancillary
//! data. The input reports how many audio streams the file has and delivers
//! none; the output refuses frames that carry audio or ancillary packets.

mod input;
mod output;

#[cfg(test)]
mod tests;

pub use input::{FileInput, FileInputInfo};
pub use output::{FileCodec, FileOutput, FileOutputSummary};

use crate::IoError;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_video as gst_video;
use notele_core::geometry::ImageSize;
use notele_core::time::FrameRate;
use notele_core::video::VideoFormat;
use std::time::Duration;

/// The one format files are read and written in (SPEC §6.1).
pub const FORMAT: VideoFormat = VideoFormat::HD_1080P59_94_10BIT_422;

/// Bytes of one `Planar16` frame at `size` (SPEC §6.3): a Y' plane of
/// `width x height` and two chroma planes of `width / 2 x height`, one `u16`
/// per sample, rows unpadded.
pub const fn planar16_bytes(size: ImageSize) -> usize {
    let (w, h) = (size.width as usize, size.height as usize);
    (w * h + 2 * (w / 2) * h) * 2
}

/// Bytes of one house-format `Planar16` frame (8 294 400).
pub const FRAME_BYTES: usize = planar16_bytes(FORMAT.raster);

/// Presentation time of frame `n` at `rate`, in whole nanoseconds from the
/// start of the file: `floor(n * den * 1e9 / num)`. Computed from the frame
/// index every time, never accumulated, so timestamps never drift.
pub fn frame_pts_ns(n: u64, rate: FrameRate) -> u64 {
    let (num, den) = rate.period_ns_ratio();
    let t = u128::from(n) * u128::from(num) / u128::from(den);
    u64::try_from(t).unwrap_or(u64::MAX)
}

/// The frame index nearest to `t_ns` at `rate` (round half up).
pub fn frame_index_at(t_ns: u64, rate: FrameRate) -> u64 {
    let (num, den) = rate.period_ns_ratio();
    let i = (u128::from(t_ns) * u128::from(den) + u128::from(num) / 2) / u128::from(num);
    u64::try_from(i).unwrap_or(u64::MAX)
}

/// What a decoder or a file announced, in the terms the house-format check
/// needs. Built from GStreamer caps; kept separate so the check is a plain
/// function with its own tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StreamFormat {
    /// GStreamer's format name (`I422_10LE`, `v210`, `UYVY`, ...).
    pub pixel_format: String,
    pub width: u32,
    pub height: u32,
    pub fps_num: i32,
    pub fps_den: i32,
    pub progressive: bool,
    /// Bits per component of the first (luma) component.
    pub bit_depth: u32,
    pub is_yuv: bool,
    /// log2 of the horizontal and vertical chroma subsampling.
    pub chroma_sub: (u32, u32),
    /// Colorimetry as GStreamer names it, e.g. `bt709` (range, matrix,
    /// transfer and primaries).
    pub colorimetry: String,
    pub limited_range: bool,
    pub bt709_matrix: bool,
    pub bt709_transfer: bool,
    pub bt709_primaries: bool,
}

impl StreamFormat {
    pub(crate) fn from_caps(caps: &gst::CapsRef) -> Result<StreamFormat, IoError> {
        let info = gst_video::VideoInfo::from_caps(caps)
            .map_err(|e| IoError::Device(format!("unreadable video caps {caps}: {e}")))?;
        let fi = info.format_info();
        let c = info.colorimetry();
        let fps = info.fps();
        Ok(StreamFormat {
            pixel_format: info.format().to_str().to_string(),
            width: info.width(),
            height: info.height(),
            fps_num: fps.numer(),
            fps_den: fps.denom(),
            progressive: info.interlace_mode() == gst_video::VideoInterlaceMode::Progressive,
            bit_depth: fi.depth().first().copied().unwrap_or(0),
            is_yuv: fi.is_yuv(),
            chroma_sub: (
                fi.w_sub().get(1).copied().unwrap_or(0),
                fi.h_sub().get(1).copied().unwrap_or(0),
            ),
            colorimetry: c.to_string(),
            limited_range: c.range() == gst_video::VideoColorRange::Range16_235,
            bt709_matrix: c.matrix() == gst_video::VideoColorMatrix::Bt709,
            bt709_transfer: c.transfer() == gst_video::VideoTransferFunction::Bt709,
            bt709_primaries: c.primaries() == gst_video::VideoColorPrimaries::Bt709,
        })
    }

    /// Every way this stream differs from the house format (SPEC §6.1),
    /// empty when it is the house format.
    pub fn problems(&self) -> Vec<String> {
        let mut p = Vec::new();
        let want = FORMAT;
        if (self.width, self.height) != (want.raster.width, want.raster.height) {
            p.push(format!(
                "raster {}x{}, expected {}x{}",
                self.width, self.height, want.raster.width, want.raster.height
            ));
        }
        let rate_ok = self.fps_den > 0
            && i64::from(self.fps_num) * i64::from(want.rate.den)
                == i64::from(self.fps_den) * i64::from(want.rate.num);
        if !rate_ok {
            p.push(format!(
                "frame rate {}/{}, expected {}/{}",
                self.fps_num, self.fps_den, want.rate.num, want.rate.den
            ));
        }
        if !self.progressive {
            p.push("interlaced or mixed scan, expected progressive".into());
        }
        if !self.is_yuv || self.chroma_sub != (1, 0) {
            p.push(format!(
                "pixel format {} is not Y'CbCr 4:2:2",
                self.pixel_format
            ));
        }
        if self.bit_depth != u32::from(want.bit_depth) {
            p.push(format!(
                "{}-bit samples ({}), expected {}-bit",
                self.bit_depth, self.pixel_format, want.bit_depth
            ));
        }
        if !self.limited_range {
            p.push(format!(
                "colorimetry {}: full range, expected limited",
                self.colorimetry
            ));
        }
        if !(self.bt709_matrix && self.bt709_transfer && self.bt709_primaries) {
            p.push(format!(
                "colorimetry {}: expected BT.709 matrix, transfer and primaries",
                self.colorimetry
            ));
        }
        p
    }

    /// The refusal for a stream that is not the house format:
    /// [`IoError::UnsupportedFormat`] when only raster, rate or bit depth
    /// differ (what [`VideoFormat`] can describe), else
    /// [`IoError::Device`] naming every difference.
    pub(crate) fn refusal(&self, what: &str) -> Option<IoError> {
        let problems = self.problems();
        if problems.is_empty() {
            return None;
        }
        let describable = self.progressive
            && self.is_yuv
            && self.chroma_sub == (1, 0)
            && self.limited_range
            && self.bt709_matrix
            && self.bt709_transfer
            && self.bt709_primaries
            && self.fps_num > 0
            && self.fps_den > 0
            && u8::try_from(self.bit_depth).is_ok();
        if describable {
            let mut f = FORMAT;
            f.raster = ImageSize {
                width: self.width,
                height: self.height,
            };
            f.rate = FrameRate {
                num: self.fps_num.unsigned_abs(),
                den: self.fps_den.unsigned_abs(),
            };
            f.bit_depth = u8::try_from(self.bit_depth).unwrap_or(0);
            return Some(IoError::UnsupportedFormat(f));
        }
        Some(IoError::Device(format!(
            "unsupported format in {what}: {} (SPEC §6.1: 1080p59.94 10-bit 4:2:2 BT.709 limited range only, never converted)",
            problems.join("; ")
        )))
    }
}

/// Fills `out` (at least [`FRAME_BYTES`]) with test frame `index`: a
/// deterministic `Planar16` picture, different on every frame, every sample
/// a legal limited-range code (Y' 64 to 940, Cb and Cr 64 to 960). Used by
/// the T-FILEIO checks and the tests.
pub fn fill_test_frame(index: u64, out: &mut [u8]) {
    let w = FORMAT.raster.width as usize;
    let h = FORMAT.raster.height as usize;
    let i = (index % 997) as usize;
    let mut off = 0;
    let mut put = |v: usize, out: &mut [u8]| {
        let b = u16::try_from(v).unwrap_or(0).to_le_bytes();
        if let Some(d) = out.get_mut(off..off + 2) {
            d.copy_from_slice(&b);
        }
        off += 2;
    };
    for y in 0..h {
        for x in 0..w {
            put(64 + (x * 3 + y * 2 + i * 7) % 877, out);
        }
    }
    for (a, b, c) in [(5, 1, 11), (1, 3, 13)] {
        for y in 0..h {
            for x in 0..w / 2 {
                put(64 + (x * a + y * b + i * c) % 897, out);
            }
        }
    }
}

/// Initialises GStreamer once per process.
pub(crate) fn init() -> Result<(), IoError> {
    gst::init().map_err(|e| IoError::Device(format!("GStreamer init: {e}")))
}

/// Makes one element, naming the plugin package when it is missing.
pub(crate) fn make(factory: &str, name: &str) -> Result<gst::Element, IoError> {
    gst::ElementFactory::make(factory)
        .name(name)
        .build()
        .map_err(|_| {
            IoError::Device(format!(
                "GStreamer element '{factory}' not found: install the GStreamer plugins of scripts/bootstrap.sh (base, good, libav)"
            ))
        })
}

/// The first error message waiting on `bus`, without blocking.
pub(crate) fn pending_error(bus: &gst::Bus) -> Option<IoError> {
    bus.pop_filtered(&[gst::MessageType::Error])
        .and_then(|m| error_of(&m))
}

/// An [`IoError`] for an error message, `None` for any other message.
pub(crate) fn error_of(msg: &gst::Message) -> Option<IoError> {
    match msg.view() {
        gst::MessageView::Error(e) => Some(IoError::Device(format!(
            "GStreamer error from {}: {} ({})",
            e.src()
                .map(|s| s.path_string().to_string())
                .unwrap_or_default(),
            e.error(),
            e.debug().map(|d| d.to_string()).unwrap_or_default()
        ))),
        _ => None,
    }
}

/// Converts a `Duration` to a GStreamer timeout.
pub(crate) fn clock(timeout: Duration) -> gst::ClockTime {
    gst::ClockTime::from_nseconds(u64::try_from(timeout.as_nanos()).unwrap_or(u64::MAX))
}

/// The caps of the house format in `I422_10LE` (`Planar16` in memory).
pub(crate) fn planar16_info() -> Result<gst_video::VideoInfo, IoError> {
    let f = FORMAT;
    gst_video::VideoInfo::builder(
        gst_video::VideoFormat::I42210le,
        f.raster.width,
        f.raster.height,
    )
    .fps(gst::Fraction::new(
        i32::try_from(f.rate.num).unwrap_or(i32::MAX),
        i32::try_from(f.rate.den).unwrap_or(1),
    ))
    .interlace_mode(gst_video::VideoInterlaceMode::Progressive)
    .colorimetry(&gst_video::VideoColorimetry::new(
        gst_video::VideoColorRange::Range16_235,
        gst_video::VideoColorMatrix::Bt709,
        gst_video::VideoTransferFunction::Bt709,
        gst_video::VideoColorPrimaries::Bt709,
    ))
    .build()
    .map_err(|e| IoError::Device(format!("video info: {e}")))
}

/// The `(row bytes, rows, stride)` of each plane of a mapped `I422_10LE`
/// frame, for copying to and from an unpadded `Planar16` buffer.
pub(crate) fn plane_rows(info: &gst_video::VideoInfo) -> [(usize, usize, usize); 3] {
    let w = info.width() as usize;
    let h = info.height() as usize;
    let s = info.stride();
    let stride = |i: usize| s.get(i).map_or(0, |v| usize::try_from(*v).unwrap_or(0));
    [
        (w * 2, h, stride(0)),
        ((w / 2) * 2, h, stride(1)),
        ((w / 2) * 2, h, stride(2)),
    ]
}

/// The monotonic clock reading GStreamer uses (`CLOCK_MONOTONIC` on Linux).
pub(crate) fn mono_now() -> notele_core::time::MonoNs {
    notele_core::time::MonoNs(gst::get_timestamp().nseconds())
}

/// GStreamer's runtime version, e.g. `GStreamer 1.24.2`, for logs and
/// reports.
pub fn gstreamer_version() -> Result<String, IoError> {
    init()?;
    Ok(gst::version_string().to_string())
}

/// Whether an element factory is installed (`gst-inspect-1.0 <name>`).
pub fn element_available(factory: &str) -> Result<bool, IoError> {
    init()?;
    Ok(gst::ElementFactory::find(factory).is_some())
}

/// What a trace probe puts in a record's `a` (D-069 a): the buffer's byte
/// offset (a read) or its PTS in ns (every other stage); `u64::MAX` when
/// the buffer has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ProbeA {
    Offset,
    Pts,
}

/// Adds a read-only buffer probe on `pad` that records `stage` into `trace`
/// for every buffer (D-069 b): it never changes, holds or drops a buffer
/// (always `PadProbeReturn::Ok`), and per buffer it takes no lock and
/// allocates nothing (amendment a): it reads the buffer's offset or PTS and
/// size and pushes one record. `stream` is the record's stream slot (`None`
/// for a stage with one stream, whose probe it declares, attached or
/// refused, for a `probe` row; fifth amendment b). Notes the pad and its
/// element in the trace's header. `false` if GStreamer refused the probe.
pub(crate) fn add_trace_probe(
    pad: &gst::Pad,
    trace: &crate::trace::Trace,
    stage: crate::trace::TraceStage,
    a: ProbeA,
    stream: Option<u8>,
    why: &str,
) -> bool {
    let t = trace.clone();
    crate::trace::count_probe();
    let id = pad.add_probe(gst::PadProbeType::BUFFER, move |_, info| {
        if let Some(b) = info.buffer() {
            let av = match a {
                ProbeA::Offset => b.offset(),
                ProbeA::Pts => b.pts().map_or(u64::MAX, |p| p.nseconds()),
            };
            match stream {
                Some(s) => t.record_stream(stage, s, av, b.size() as u64),
                None => t.record(stage, av, b.size() as u64),
            }
        }
        gst::PadProbeReturn::Ok
    });
    let owner = pad_owner(pad);
    trace.note(format!(
        "probe {}{}: {}{}{}",
        stage.name(),
        stream.map_or_else(String::new, |s| format!(" stream {s}")),
        owner,
        if why.is_empty() { "" } else { "; " },
        why
    ));
    if id.is_none() {
        trace.note(format!(
            "probe {} on {owner}: refused by GStreamer",
            stage.name()
        ));
    }
    if stream.is_none() {
        trace.declare_probe(stage, id.is_some());
    }
    id.is_some()
}

/// `element:pad (factory)` for notes.
pub(crate) fn pad_owner(pad: &gst::Pad) -> String {
    pad.parent_element()
        .map(|e| {
            let f = e
                .factory()
                .map(|f| f.name().to_string())
                .unwrap_or_default();
            format!("{}:{} ({f})", e.name(), pad.name())
        })
        .unwrap_or_else(|| pad.name().to_string())
}

/// The elements the file backend needs, by role: demux and mux (good),
/// ProRes decode and encode (libav), layout conversion and app source/sink
/// (base), decodebin (base).
pub const REQUIRED_ELEMENTS: &[&str] = &[
    "filesrc",
    "filesink",
    "decodebin",
    "videoconvert",
    "appsrc",
    "appsink",
    "qtdemux",
    "qtmux",
    "avdec_prores",
    "avenc_prores_ks",
];

/// The required elements this host lacks.
pub fn missing_elements() -> Result<Vec<&'static str>, IoError> {
    init()?;
    Ok(REQUIRED_ELEMENTS
        .iter()
        .copied()
        .filter(|f| gst::ElementFactory::find(f).is_none())
        .collect())
}

/// Whether `factory` is a hardware decoder (klass contains `Hardware`).
pub(crate) fn is_hardware(factory: &gst::ElementFactory) -> bool {
    factory
        .metadata(gst::ELEMENT_METADATA_KLASS)
        .is_some_and(|k| k.split('/').any(|p| p == "Hardware"))
}

/// The element class string of a factory.
pub(crate) fn klass(factory: &gst::ElementFactory) -> String {
    factory
        .metadata(gst::ELEMENT_METADATA_KLASS)
        .unwrap_or("")
        .to_string()
}

/// Waits for `pipeline` to reach `state`, failing on an error message or
/// after `timeout`.
pub(crate) fn wait_state(
    pipeline: &gst::Pipeline,
    state: gst::State,
    timeout: Duration,
) -> Result<(), IoError> {
    pipeline.set_state(state).map_err(|_| {
        match pipeline.bus().and_then(|b| pending_error(&b)) {
            Some(e) => e,
            None => IoError::Device(format!("pipeline refused state {state:?}")),
        }
    })?;
    let (res, current, _) = pipeline.state(clock(timeout));
    match res {
        Ok(_) if current == state => Ok(()),
        _ => Err(pipeline
            .bus()
            .and_then(|b| pending_error(&b))
            .unwrap_or_else(|| {
                IoError::Device(format!(
                    "pipeline did not reach {state:?} within {timeout:?} (now {current:?})"
                ))
            })),
    }
}
