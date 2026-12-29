//! NDI® input through GStreamer's NDI plugin (card M2-01; docs/SPEC.md
//! §6.1, §12.3; D-009, D-017, D-019, D-029). Behind the `ndi` feature.
//!
//! NDI® is a registered trademark of Vizrt NDI AB (<https://ndi.video/>).
//!
//! **Scope.** This is the receive path the M2-01 recorder (`notele-tools
//! record-ndi`) needs: runtime detection, sender discovery, a sender chosen
//! by name or address, the format check and the 8-bit widening of SPEC §6.1.
//! The M4-07 backend builds on it and adds what is not here yet:
//! re-selection on a running video core, `NoSignal` frames at output timing,
//! audio (SPEC §6.4; audio frames are counted and reported, never delivered)
//! and T-NDI on `NDI-LIVE`.
//!
//! **How NDI is reached (D-009).** Nothing NDI is linked or committed. The
//! MPL-2.0 `gst-plugin-ndi` (`ndisrc`, `ndisrcdemux`, `ndideviceprovider`,
//! from gst-plugins-rs) is loaded by GStreamer like any plugin, and it loads
//! the NDI runtime (`libndi`) itself when a receiver starts, from
//! `NDI_RUNTIME_DIR_V6`, `NDI_RUNTIME_DIR_V5` or the loader's search path.
//! Without the plugin or the runtime, [`availability`] says why and the
//! caller reports "NDI unavailable"; nothing else in the program changes.
//!
//! **Format (SPEC §6.1, §12.3).** Whatever the sender offers is reported.
//! Only 1080p59.94 (exactly 60000/1001), progressive, Y'CbCr 4:2:2, BT.709
//! limited range is accepted. 8-bit UYVY is widened with `c10 = c8 * 4` and
//! nothing else changes; 10-bit `I422_10LE` passes unchanged (a test source
//! can produce it; the NDI plugin cannot, see below). Every other raster,
//! rate, scan, pixel format or colour is [`SignalStatus::WrongFormat`]:
//! the frame buffer holds no picture and [`SourceFrame::problems`] names
//! every difference. NDI sends no colour description for SDR video; the
//! plugin's caps carry none, so GStreamer's default for an HD Y'CbCr raster
//! (BT.709, limited range) is what is checked.
//!
//! **Plugin limits found reading gst-plugin-ndi 0.15.4** (recorded in
//! D-029): the receiver is opened with `color-format=uyvy-bgra`, so NDI
//! delivers 8-bit UYVY, or BGRA for a sender with alpha (refused here); the
//! plugin has no P216/PA16 (16-bit) path, so a high-bit-depth sender
//! arrives as 8-bit UYVY converted by the NDI runtime, and a recording says
//! "NDI, 8-bit" whatever the sender's own depth.
//!
//! **Continuity.** The receiver timestamps frames with the sender's NDI
//! timecode (`timestamp-mode=timecode`; [`SenderClock::Timestamp`] uses the
//! sender's send time instead, for a sender whose timecode does not advance
//! frame by frame). [`CaptureInfo::device_sequence`] is
//! the frame index that timestamp falls on (nearest), counted from the
//! first frame, so a jump of more than one is a frame lost between the
//! sender and this program (in the network, the runtime or the plugin's
//! queue, which overflows when the consumer is slower than real time) and a
//! repeat is a sender that did not advance. The caller decides what to do;
//! the recorder stops at the first one.
//!
//! **The video core's backend (card M4-07, D-039)** is in two submodules
//! built on the same receiver: [`live`] (the `VideoInput` of `input.kind =
//! "ndi"`: host-paced, re-selectable, with audio, `NoSignal` and
//! `WrongFormat` at output timing) and [`output`] (the `VideoOutput` of
//! `output.kind = "ndi"`: an NDI sender, 8-bit UYVY with audio).

pub mod live;
pub mod output;

use crate::file::{FORMAT, FRAME_BYTES, StreamFormat};
use crate::{CaptureInfo, FrameBufMut, IoError, SignalStatus, VideoInput};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use notele_core::geometry::ImageSize;
use notele_core::time::FrameRate;
use notele_core::video::{AudioFormat, PixelLayout, VideoFormat};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[cfg(test)]
mod tests;

/// Why NDI is unavailable when the plugin is installed but the runtime is
/// not (the plugin's own error says only "Failed loading NDI SDK").
pub const RUNTIME_MISSING: &str = "the NDI runtime (libndi) could not be loaded: install NDI's runtime on this machine (https://ndi.video/; installing it means accepting NDI's licence) and, unless it is on the loader's search path, set NDI_RUNTIME_DIR_V6 to the directory that holds libndi.so.6 (Linux) or libndi.dylib (macOS)";

/// Why NDI is unavailable when GStreamer has no NDI plugin.
pub const PLUGIN_MISSING: &str = "GStreamer's NDI plugin (gst-plugin-ndi from gst-plugins-rs: ndisrc, ndisrcdemux) is not installed (docs/RUNBOOK.md, \"Recording a clip from an NDI source\")";

/// The elements this module needs from the NDI plugin.
pub const REQUIRED_ELEMENTS: &[&str] = &["ndisrc", "ndisrcdemux"];

/// Whether NDI can be used on this host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    /// The plugin is installed and loaded the NDI runtime.
    Available {
        /// The NDI plugin's version, e.g. `0.15.4-RELEASE`.
        plugin_version: String,
    },
    /// NDI cannot be used; the text says why and what to install.
    Unavailable(String),
}

/// The NDI plugin's version, if GStreamer has it.
pub fn plugin_version() -> Option<String> {
    crate::file::init().ok()?;
    gst::Registry::get()
        .find_plugin("ndi")
        .map(|p| p.version().to_string())
}

/// Checks for the NDI plugin and the NDI runtime. The runtime check starts
/// an `ndisrc` to the `Ready` state, which is where the plugin loads
/// `libndi`; no receiver is created and nothing goes on the network.
pub fn availability() -> Availability {
    if let Err(e) = crate::file::init() {
        return Availability::Unavailable(format!("GStreamer did not start: {e}"));
    }
    if REQUIRED_ELEMENTS
        .iter()
        .any(|f| gst::ElementFactory::find(f).is_none())
    {
        return Availability::Unavailable(PLUGIN_MISSING.into());
    }
    let probe = match gst::ElementFactory::make("ndisrc").build() {
        Ok(e) => e,
        Err(e) => return Availability::Unavailable(format!("{PLUGIN_MISSING} ({e})")),
    };
    let loaded = probe.set_state(gst::State::Ready);
    let _ = probe.set_state(gst::State::Null);
    match loaded {
        Ok(_) => Availability::Available {
            plugin_version: plugin_version().unwrap_or_else(|| "unknown".into()),
        },
        Err(_) => Availability::Unavailable(RUNTIME_MISSING.into()),
    }
}

/// One NDI sender found by discovery.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct NdiSender {
    /// The full NDI name, `MACHINE (SOURCE)`.
    pub name: String,
    /// `host:port` as the runtime reports it; empty if it gave none.
    pub address: String,
}

/// Lists the NDI senders discovery finds within `wait` (SPEC §12.3).
/// Discovery may not cross subnets: a sender missing here can still be
/// opened by address ([`SenderRef::Address`]). Call [`availability`] first:
/// without the runtime this returns an error.
pub fn list_senders(wait: Duration) -> Result<Vec<NdiSender>, IoError> {
    let provider = start_finder()?;
    std::thread::sleep(wait);
    let senders = senders_of(&provider);
    provider.stop();
    Ok(senders)
}

/// Starts NDI discovery (the plugin's device provider); it runs until
/// `stop`.
pub(crate) fn start_finder() -> Result<gst::DeviceProvider, IoError> {
    crate::file::init()?;
    let provider = gst::DeviceProviderFactory::by_name("ndideviceprovider")
        .ok_or_else(|| IoError::Device(format!("NDI unavailable: {PLUGIN_MISSING}")))?;
    provider
        .start()
        .map_err(|_| IoError::Device(format!("NDI unavailable: {RUNTIME_MISSING}")))?;
    Ok(provider)
}

/// The senders a running finder knows of now, sorted, without repeats.
pub(crate) fn senders_of(provider: &gst::DeviceProvider) -> Vec<NdiSender> {
    let mut senders: Vec<NdiSender> = provider
        .devices()
        .iter()
        .filter_map(|d| {
            let p = d.properties()?;
            let name = p.get::<Option<String>>("ndi-name").ok().flatten()?;
            let address = p
                .get::<Option<String>>("url-address")
                .ok()
                .flatten()
                .unwrap_or_default();
            Some(NdiSender { name, address })
        })
        .collect();
    senders.sort();
    senders.dedup();
    senders
}

/// A sender given by hand (SPEC §12.3): its NDI name or its address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SenderRef {
    /// The full NDI name, `MACHINE (SOURCE)`.
    Name(String),
    /// `host:port`, for a sender that discovery does not reach.
    Address(String),
}

impl SenderRef {
    /// Reads a name or an address. A value of the form `host:port` (no
    /// spaces or parentheses, a port of 1 to 65535) is an address; anything
    /// else is a name. NDI names always contain `(`, so the two never
    /// collide.
    pub fn parse(s: &str) -> Result<SenderRef, IoError> {
        let s = s.trim();
        if s.is_empty() {
            return Err(IoError::Device("empty NDI sender name or address".into()));
        }
        let looks_like_address = !s.contains(['(', ')', ' '])
            && s.rsplit_once(':').is_some_and(|(host, port)| {
                !host.is_empty()
                    && !port.is_empty()
                    && port.bytes().all(|b| b.is_ascii_digit())
                    && port.parse::<u16>().is_ok_and(|p| p > 0)
            });
        Ok(if looks_like_address {
            SenderRef::Address(s.to_owned())
        } else {
            SenderRef::Name(s.to_owned())
        })
    }

    pub fn describe(&self) -> String {
        match self {
            SenderRef::Name(n) => format!("NDI sender '{n}'"),
            SenderRef::Address(a) => format!("NDI sender at {a}"),
        }
    }
}

/// How the samples of an accepted frame are taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Samples {
    /// 8-bit UYVY, widened with `c10 = c8 * 4` (SPEC §6.1).
    Uyvy8,
    /// 10-bit `I422_10LE`, copied unchanged.
    Planar10,
}

impl Samples {
    /// The source's bits per sample ([`CaptureInfo::source_bit_depth`]).
    pub fn bit_depth(self) -> u8 {
        match self {
            Samples::Uyvy8 => 8,
            Samples::Planar10 => 10,
        }
    }
}

/// Copies an accepted frame into an unpadded `Planar16` buffer: 8-bit UYVY
/// is widened (SPEC §6.1), 10-bit planar copied row by row.
pub(crate) fn copy_picture(
    vinfo: &gst_video::VideoInfo,
    buffer: &gst::BufferRef,
    samples: Samples,
    into: &mut [u8],
) -> Result<WidenStats, IoError> {
    let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, vinfo)
        .map_err(|_| IoError::Device("mapping a received frame".into()))?;
    match samples {
        Samples::Uyvy8 => {
            let stride = usize::try_from(vinfo.stride()[0]).unwrap_or(0);
            let data = frame
                .plane_data(0)
                .map_err(|e| IoError::Device(format!("UYVY plane: {e}")))?;
            widen_uyvy8(
                data,
                stride,
                vinfo.width() as usize,
                vinfo.height() as usize,
                into,
            )
        }
        Samples::Planar10 => {
            let mut off = 0;
            for (plane, (row_bytes, rows, stride)) in (0u32..).zip(crate::file::plane_rows(vinfo)) {
                let data = frame
                    .plane_data(plane)
                    .map_err(|e| IoError::Device(format!("plane {plane}: {e}")))?;
                for r in 0..rows {
                    let src = data
                        .get(r * stride..r * stride + row_bytes)
                        .ok_or_else(|| IoError::Device(format!("plane {plane} row {r} short")))?;
                    let dst = into
                        .get_mut(off..off + row_bytes)
                        .ok_or_else(|| IoError::Device("Planar16 buffer short".into()))?;
                    dst.copy_from_slice(src);
                    off += row_bytes;
                }
            }
            Ok(WidenStats::default())
        }
    }
}

/// The bits of [`check`]: every way a received format can differ from the
/// house format.
pub(crate) mod miss {
    pub const RASTER: u8 = 1;
    pub const RATE: u8 = 2;
    pub const SCAN: u8 = 4;
    pub const PIXEL: u8 = 8;
    pub const RANGE: u8 = 16;
    pub const COLOUR: u8 = 32;
}

/// What the format rule reads, borrowed so it can be taken on a real-time
/// thread without allocating (D-039 g).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Facts<'a> {
    pub width: u32,
    pub height: u32,
    pub fps_num: i32,
    pub fps_den: i32,
    pub progressive: bool,
    /// GStreamer's format name (`UYVY`, `I422_10LE`, ...).
    pub pixel: &'a str,
    pub bit_depth: u32,
    pub limited_range: bool,
    /// BT.709 matrix, transfer and primaries, all three.
    pub bt709: bool,
}

impl Facts<'_> {
    /// The facts of a [`StreamFormat`].
    pub(crate) fn of(f: &StreamFormat) -> Facts<'_> {
        Facts {
            width: f.width,
            height: f.height,
            fps_num: f.fps_num,
            fps_den: f.fps_den,
            progressive: f.progressive,
            pixel: f.pixel_format.as_str(),
            bit_depth: f.bit_depth,
            limited_range: f.limited_range,
            bt709: f.bt709_matrix && f.bt709_transfer && f.bt709_primaries,
        }
    }

    /// The facts of parsed caps; GStreamer's own parse, no Rust allocation.
    pub(crate) fn of_info(info: &gst_video::VideoInfo) -> Facts<'static> {
        let c = info.colorimetry();
        let fps = info.fps();
        Facts {
            width: info.width(),
            height: info.height(),
            fps_num: fps.numer(),
            fps_den: fps.denom(),
            progressive: info.interlace_mode() == gst_video::VideoInterlaceMode::Progressive,
            pixel: info.format().to_str().as_str(),
            bit_depth: info.format_info().depth().first().copied().unwrap_or(0),
            limited_range: c.range() == gst_video::VideoColorRange::Range16_235,
            bt709: c.matrix() == gst_video::VideoColorMatrix::Bt709
                && c.transfer() == gst_video::VideoTransferFunction::Bt709
                && c.primaries() == gst_video::VideoColorPrimaries::Bt709,
        }
    }
}

/// The format rule of SPEC §6.1 and §12.3, in one place: how the samples
/// are taken (if the pixel format is one of the two accepted) and the
/// [`miss`] bits of every difference; accepted means `(Some(_), 0)`.
/// Allocates nothing, so the live input judges on its capture thread.
pub(crate) fn check(f: &Facts<'_>) -> (Option<Samples>, u8) {
    let want = FORMAT;
    let mut m = 0u8;
    if (f.width, f.height) != (want.raster.width, want.raster.height) {
        m |= miss::RASTER;
    }
    let rate_ok = f.fps_den > 0
        && i64::from(f.fps_num) * i64::from(want.rate.den)
            == i64::from(f.fps_den) * i64::from(want.rate.num);
    if !rate_ok {
        m |= miss::RATE;
    }
    if !f.progressive {
        m |= miss::SCAN;
    }
    let samples = match f.pixel {
        "UYVY" => Some(Samples::Uyvy8),
        "I422_10LE" => Some(Samples::Planar10),
        _ => {
            m |= miss::PIXEL;
            None
        }
    };
    if !f.limited_range {
        m |= miss::RANGE;
    }
    if !f.bt709 {
        m |= miss::COLOUR;
    }
    (samples, m)
}

/// Judges a received format against SPEC §6.1 and §12.3: how its samples
/// are taken if it is accepted, else every difference in words ([`check`]
/// decides; this names).
pub fn judge(f: &StreamFormat) -> Result<Samples, Vec<String>> {
    let (samples, m) = check(&Facts::of(f));
    let want = FORMAT;
    let mut p = Vec::new();
    if m & miss::RASTER != 0 {
        p.push(format!(
            "raster {}x{}, expected {}x{}",
            f.width, f.height, want.raster.width, want.raster.height
        ));
    }
    if m & miss::RATE != 0 {
        p.push(format!(
            "frame rate {}/{}, expected exactly {}/{}",
            f.fps_num, f.fps_den, want.rate.num, want.rate.den
        ));
    }
    if m & miss::SCAN != 0 {
        p.push("interlaced or field-based scan, expected progressive".into());
    }
    if m & miss::PIXEL != 0 {
        p.push(format!(
            "pixel format {}: accepted are 8-bit 4:2:2 UYVY (widened to 10 bits) and 10-bit 4:2:2 I422_10LE (an NDI sender with alpha arrives as BGRA or RGBA and is refused)",
            f.pixel_format
        ));
    }
    if m & miss::RANGE != 0 {
        p.push(format!(
            "colorimetry {}: full range, expected limited",
            f.colorimetry
        ));
    }
    if m & miss::COLOUR != 0 {
        p.push(format!(
            "colorimetry {}: expected BT.709 matrix, transfer and primaries",
            f.colorimetry
        ));
    }
    match samples {
        Some(s) if m == 0 => Ok(s),
        _ => Err(p),
    }
}

/// The closest [`VideoFormat`] for a refused stream, for
/// [`SignalStatus::WrongFormat`]: raster, rate and bit depth as received,
/// the rest as the house format (a `VideoFormat` cannot describe RGB,
/// interlace or other colour; [`SourceFrame::problems`] names those).
/// Allocates nothing.
pub(crate) fn described(f: &Facts<'_>) -> VideoFormat {
    let mut v = FORMAT;
    v.raster = ImageSize {
        width: f.width,
        height: f.height,
    };
    v.rate = FrameRate {
        num: f.fps_num.unsigned_abs(),
        den: f.fps_den.unsigned_abs(),
    };
    v.bit_depth = u8::try_from(f.bit_depth).unwrap_or(0);
    v
}

/// Counts from one widened frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WidenStats {
    /// 8-bit samples at code 0 or 255, which 8-bit SDI reserves for timing.
    /// They are widened like every other code (to 0 and 1020) and counted,
    /// never clamped: SPEC §6.1 widens, it does not legalise.
    pub reserved_codes: u64,
}

/// Widens one 8-bit UYVY frame of `width x height` (rows `stride` bytes
/// apart, `width` even) into an unpadded `Planar16` buffer (SPEC §6.3) with
/// `c10 = c8 * 4` (SPEC §6.1). UYVY holds `Cb Y'0 Cr Y'1` per pixel pair,
/// chroma co-sited with the even luma sample, as the house format.
pub fn widen_uyvy8(
    src: &[u8],
    stride: usize,
    width: usize,
    height: usize,
    out: &mut [u8],
) -> Result<WidenStats, IoError> {
    if !width.is_multiple_of(2) || width == 0 || height == 0 {
        return Err(IoError::Device(format!(
            "UYVY raster {width}x{height}: width must be even and non-zero"
        )));
    }
    let row_bytes = width * 2;
    if stride < row_bytes || src.len() < stride * (height - 1) + row_bytes {
        return Err(IoError::Device(format!(
            "UYVY frame of {} bytes (stride {stride}) is short for {width}x{height}",
            src.len()
        )));
    }
    let luma = width * height * 2;
    let chroma = (width / 2) * height * 2;
    if out.len() < luma + 2 * chroma {
        return Err(IoError::Device(format!(
            "Planar16 buffer of {} bytes is short for {width}x{height}",
            out.len()
        )));
    }
    let (y_plane, rest) = out.split_at_mut(luma);
    let (cb_plane, rest) = rest.split_at_mut(chroma);
    let cr_plane = &mut rest[..chroma];
    let mut stats = WidenStats::default();
    let put = |plane: &mut [u8], at: usize, c8: u8| {
        let b = (u16::from(c8) * 4).to_le_bytes();
        plane[at] = b[0];
        plane[at + 1] = b[1];
    };
    for r in 0..height {
        let row = &src[r * stride..r * stride + row_bytes];
        let y_row = r * width * 2;
        let c_row = r * (width / 2) * 2;
        let (pairs, _) = row.as_chunks::<4>();
        for (i, &[cb, y0, cr, y1]) in pairs.iter().enumerate() {
            stats.reserved_codes += [cb, y0, cr, y1]
                .iter()
                .filter(|&&c| c == 0 || c == 255)
                .count() as u64;
            put(y_plane, y_row + 4 * i, y0);
            put(y_plane, y_row + 4 * i + 2, y1);
            put(cb_plane, c_row + 2 * i, cb);
            put(cr_plane, c_row + 2 * i, cr);
        }
    }
    Ok(stats)
}

/// What the last captured frame looked like at the source.
#[derive(Clone, Debug, PartialEq)]
pub struct SourceFrame {
    /// The format the sender delivered (before widening).
    pub format: StreamFormat,
    /// The frame's timestamp: the sender's NDI timecode (100 ns units,
    /// as nanoseconds) for an NDI sender, the stream time for a test source.
    pub pts_ns: u64,
    /// How the samples were taken; `None` for a refused format.
    pub samples: Option<Samples>,
    /// Every way the format differs from SPEC §6.1; empty if accepted.
    pub problems: Vec<String>,
    pub stats: WidenStats,
}

/// Audio the sender sent alongside the video, counted and not delivered
/// (SPEC §6.4: not carried yet).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioSeen {
    pub buffers: u64,
    /// The first audio buffer's caps, if any came.
    pub caps: Option<String>,
}

#[derive(Default)]
pub(crate) struct AudioCounter {
    buffers: AtomicU64,
    caps: Mutex<Option<String>>,
}

/// Options for [`NdiInput::open`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenOptions {
    /// How long the first frame may take after connecting.
    pub connect_timeout: Duration,
    /// After the first frame: a gap this long without a frame ends the
    /// stream ([`IoError::EndOfStream`]).
    pub frame_timeout: Duration,
    /// The name this receiver shows on the network.
    pub receiver_name: String,
    /// Which sender time the frame index is counted on.
    pub clock: SenderClock,
    /// Frames the NDI receiver may queue while the consumer is busy
    /// (`ndisrc` `max-queue-length`; one 1080p UYVY frame is about 4 MB).
    pub queue_frames: u32,
}

/// Which time the sender attaches to a frame is used for
/// [`CaptureInfo::device_sequence`] (`ndisrc` `timestamp-mode`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SenderClock {
    /// The NDI timecode: synthesised by the sender's runtime at exact frame
    /// spacing unless the sender supplies its own (the default).
    Timecode,
    /// The NDI timestamp: the sender's send time. For a sender whose own
    /// timecode does not advance by one frame per frame (fixed, or
    /// time-of-day at a coarser step).
    Timestamp,
}

impl SenderClock {
    pub fn parse(s: &str) -> Result<SenderClock, IoError> {
        match s {
            "timecode" => Ok(SenderClock::Timecode),
            "timestamp" => Ok(SenderClock::Timestamp),
            _ => Err(IoError::Device(format!(
                "unknown sender clock '{s}' (timecode | timestamp)"
            ))),
        }
    }

    fn nick(self) -> &'static str {
        match self {
            SenderClock::Timecode => "timecode",
            SenderClock::Timestamp => "timestamp",
        }
    }
}

impl Default for OpenOptions {
    fn default() -> Self {
        OpenOptions {
            connect_timeout: Duration::from_secs(10),
            frame_timeout: Duration::from_secs(5),
            receiver_name: "notele-tools record-ndi".into(),
            clock: SenderClock::Timecode,
            queue_frames: 30,
        }
    }
}

/// A live NDI sender, or a GStreamer test source standing in for one,
/// delivering `Planar16` frames (SPEC §12.1).
pub struct NdiInput {
    pipeline: gst::Pipeline,
    sink: gst_app::AppSink,
    origin: String,
    is_ndi: bool,
    first_pts: Option<u64>,
    last: Option<SourceFrame>,
    audio: Arc<AudioCounter>,
    finished: bool,
}

fn appsink() -> gst_app::AppSink {
    // No caps filter: whatever the sender offers arrives as it is and is
    // judged here, never converted by GStreamer.
    gst_app::AppSink::builder()
        .name("sink")
        .sync(false)
        .max_buffers(8)
        .drop(false)
        .enable_last_sample(false)
        .build()
}

fn start(pipeline: &gst::Pipeline) -> Result<(), IoError> {
    if pipeline.set_state(gst::State::Playing).is_err() {
        let e = pipeline
            .bus()
            .and_then(|b| crate::file::pending_error(&b))
            .unwrap_or_else(|| IoError::Device("the receive pipeline refused to start".into()));
        let _ = pipeline.set_state(gst::State::Null);
        return Err(match e {
            IoError::Device(m) if m.contains("Failed loading NDI SDK") => {
                IoError::Device(format!("NDI unavailable: {RUNTIME_MISSING}"))
            }
            other => other,
        });
    }
    Ok(())
}

/// What the demuxer's audio pad feeds.
pub(crate) enum AudioTap {
    /// Counted and discarded (the recorder, SPEC §6.4 "reported, not faked").
    Count(Arc<AudioCounter>),
    /// Delivered to this appsink (the live input, module [`live`]).
    Deliver(gst_app::AppSink),
}

/// Builds `ndisrc ! ndisrcdemux` with the video pad on `video` and the
/// audio pad on `tap`, and starts it. `opts.frame_timeout` of zero means the
/// receiver never ends the stream on a silent sender (the live input's
/// choice: the sender may come back). Fails with "NDI unavailable: ..." when
/// the plugin or the runtime is missing.
pub(crate) fn open_receiver(
    sender: &SenderRef,
    opts: &OpenOptions,
    video: &gst_app::AppSink,
    tap: AudioTap,
    trace: Option<&crate::trace::Trace>,
) -> Result<gst::Pipeline, IoError> {
    if let Availability::Unavailable(why) = availability() {
        return Err(IoError::Device(format!("NDI unavailable: {why}")));
    }
    let ms = |d: Duration| u32::try_from(d.as_millis()).unwrap_or(u32::MAX);
    let src = crate::file::make("ndisrc", "ndisrc")?;
    match sender {
        SenderRef::Name(n) => src.set_property("ndi-name", n),
        SenderRef::Address(a) => src.set_property("url-address", a),
    }
    src.set_property_from_str("color-format", "uyvy-bgra");
    src.set_property_from_str("timestamp-mode", opts.clock.nick());
    src.set_property("max-queue-length", opts.queue_frames.max(1));
    src.set_property("bandwidth", 100i32);
    src.set_property("connect-timeout", ms(opts.connect_timeout));
    src.set_property("timeout", ms(opts.frame_timeout));
    src.set_property("receiver-ndi-name", opts.receiver_name.as_str());
    let demux = crate::file::make("ndisrcdemux", "demux")?;
    let pipeline = gst::Pipeline::with_name("notele-ndi-in");
    pipeline
        .add_many([&src, &demux, video.upcast_ref()])
        .map_err(|e| IoError::Device(format!("building the NDI pipeline: {e}")))?;
    if let AudioTap::Deliver(a) = &tap {
        pipeline
            .add(a)
            .map_err(|e| IoError::Device(format!("building the NDI pipeline: {e}")))?;
    }
    src.link(&demux)
        .map_err(|e| IoError::Device(format!("linking ndisrc: {e}")))?;
    // The input trace (D-069 b): `recv` out of ndisrc, `demux` on the video
    // pad below, `sink` at the video appsink. ndisrcdemux has no thread of
    // its own, so all three run on ndisrc's streaming thread.
    if let Some(t) = trace {
        use crate::file::{ProbeA, add_trace_probe};
        use crate::trace::TraceStage;
        if let Some(p) = src.static_pad("src") {
            add_trace_probe(
                &p,
                t,
                TraceStage::Recv,
                ProbeA::Pts,
                None,
                "ndisrc's streaming thread",
            );
        }
        if let Some(p) = video.static_pad("sink") {
            add_trace_probe(
                &p,
                t,
                TraceStage::Sink,
                ProbeA::Pts,
                None,
                "the video appsink's arrival",
            );
        }
    }
    let demux_trace = trace.cloned();

    // The video pad goes to the video appsink; the audio pad to the tap, so
    // the demuxer never stalls on an unlinked pad.
    let pipeline_weak = pipeline.downgrade();
    let sink_weak = video.downgrade();
    demux.connect_pad_added(move |_, pad| {
        let (Some(pipeline), Some(sink)) = (pipeline_weak.upgrade(), sink_weak.upgrade()) else {
            return;
        };
        if pad.name() == "video" {
            if let Some(t) = &demux_trace {
                crate::file::add_trace_probe(
                    pad,
                    t,
                    crate::trace::TraceStage::Demux,
                    crate::file::ProbeA::Pts,
                    None,
                    "",
                );
            }
            if let Some(sp) = sink.static_pad("sink")
                && !sp.is_linked()
            {
                // A failed link surfaces as a not-linked error.
                let _ = pad.link(&sp);
            }
            return;
        }
        match &tap {
            AudioTap::Deliver(a) => {
                if let Some(ap) = a.static_pad("sink")
                    && !ap.is_linked()
                {
                    let _ = pad.link(&ap);
                }
            }
            AudioTap::Count(counter) => {
                let counter = Arc::clone(counter);
                pad.add_probe(gst::PadProbeType::BUFFER, move |p, _| {
                    if counter.buffers.fetch_add(1, Ordering::Relaxed) == 0
                        && let Ok(mut c) = counter.caps.lock()
                    {
                        *c = p.current_caps().map(|c| c.to_string());
                    }
                    gst::PadProbeReturn::Ok
                });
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
            }
        }
    });
    start(&pipeline)?;
    Ok(pipeline)
}

impl NdiInput {
    /// Connects to `sender` (SPEC §12.3). Returns once the receiver runs;
    /// the first [`VideoInput::capture`] waits for the first frame (up to
    /// [`OpenOptions::connect_timeout`]).
    pub fn open(sender: &SenderRef, opts: &OpenOptions) -> Result<NdiInput, IoError> {
        let sink = appsink();
        let audio = Arc::new(AudioCounter::default());
        let pipeline = open_receiver(
            sender,
            opts,
            &sink,
            AudioTap::Count(Arc::clone(&audio)),
            None,
        )?;
        Ok(NdiInput {
            pipeline,
            sink,
            origin: sender.describe(),
            is_ndi: true,
            first_pts: None,
            last: None,
            audio,
            finished: false,
        })
    }

    /// A GStreamer source standing in for an NDI sender, **not NDI**: the
    /// pipeline `description` (gst-launch syntax, ending in raw video, e.g.
    /// `videotestsrc ! video/x-raw,format=UYVY,...`) feeds the same format
    /// check, widening and continuity count. It proves the record path on a
    /// host without a sender; nothing recorded this way is footage.
    pub fn open_test_source(description: &str) -> Result<NdiInput, IoError> {
        crate::file::init()?;
        let bad = |e: &dyn std::fmt::Display| {
            IoError::Device(format!("test source '{description}': {e}"))
        };
        // The description ends in a caps string as often as not, which only
        // parses with an element after it: so the sink goes into the same
        // launch line (same settings as `appsink()`).
        let pipeline = gst::parse::launch(&format!(
            "{description} ! appsink name=notele_sink sync=false max-buffers=8 drop=false enable-last-sample=false"
        ))
        .map_err(|e| bad(&e))?
        .downcast::<gst::Pipeline>()
        .map_err(|_| bad(&"not a pipeline"))?;
        let sink = pipeline
            .by_name("notele_sink")
            .and_then(|e| e.downcast::<gst_app::AppSink>().ok())
            .ok_or_else(|| bad(&"no appsink"))?;
        start(&pipeline)?;
        Ok(NdiInput {
            pipeline,
            sink,
            origin: format!("test source (not NDI): {description}"),
            is_ndi: false,
            first_pts: None,
            last: None,
            audio: Arc::new(AudioCounter::default()),
            finished: false,
        })
    }

    /// Who this input receives from.
    pub fn origin(&self) -> &str {
        &self.origin
    }

    /// `false` for a test source.
    pub fn is_ndi(&self) -> bool {
        self.is_ndi
    }

    /// The source side of the last captured frame.
    pub fn last_frame(&self) -> Option<&SourceFrame> {
        self.last.as_ref()
    }

    /// Audio received so far (counted, not delivered).
    pub fn audio_seen(&self) -> AudioSeen {
        AudioSeen {
            buffers: self.audio.buffers.load(Ordering::Relaxed),
            caps: self.audio.caps.lock().ok().and_then(|c| c.clone()),
        }
    }

    fn fail(&mut self, e: IoError) -> IoError {
        self.finished = true;
        let _ = self.pipeline.set_state(gst::State::Null);
        e
    }
}

impl Drop for NdiInput {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl VideoInput for NdiInput {
    fn format(&self) -> VideoFormat {
        FORMAT
    }

    /// `None`: audio is counted ([`NdiInput::audio_seen`]), not carried yet.
    fn audio_format(&self) -> Option<AudioFormat> {
        None
    }

    /// Delivers the next frame into a `Planar16` buffer. A refused format is
    /// [`SignalStatus::WrongFormat`] with no picture written. The sender
    /// stopping, or no frame within the frame timeout, is
    /// [`IoError::EndOfStream`]; `timeout` itself only bounds this call.
    fn capture(
        &mut self,
        into: FrameBufMut<'_>,
        timeout: Duration,
    ) -> Result<CaptureInfo, IoError> {
        if self.finished {
            return Err(IoError::EndOfStream);
        }
        if into.layout != PixelLayout::Planar16 || into.video.len() < FRAME_BYTES {
            return Err(IoError::Device(format!(
                "NDI input writes Planar16 frames of {FRAME_BYTES} bytes (SPEC §6.3), got a {:?} buffer of {}",
                into.layout,
                into.video.len()
            )));
        }
        let Some(sample) = self.sink.try_pull_sample(crate::file::clock(timeout)) else {
            if self.sink.is_eos() {
                self.finished = true;
                let _ = self.pipeline.set_state(gst::State::Null);
                return Err(IoError::EndOfStream);
            }
            let bus_error = self
                .pipeline
                .bus()
                .and_then(|b| crate::file::pending_error(&b));
            return Err(match bus_error {
                Some(e) => self.fail(e),
                None => IoError::Timeout,
            });
        };
        let caps = sample
            .caps()
            .ok_or_else(|| IoError::Device("received sample without caps".into()))?;
        let format = StreamFormat::from_caps(caps)?;
        let buffer = sample
            .buffer()
            .ok_or_else(|| IoError::Device("received sample without a buffer".into()))?;
        let pts_ns = buffer
            .pts()
            .ok_or_else(|| IoError::Device("received frame without a timestamp".into()))?
            .nseconds();
        let first = *self.first_pts.get_or_insert(pts_ns);
        // A timestamp before the first frame's is a sender that restarted:
        // it cannot be the next frame, so it reads as a jump.
        let device_sequence = pts_ns.checked_sub(first).map_or(u64::MAX, |rel| {
            crate::file::frame_index_at(rel, FORMAT.rate)
        });
        into.anc.clear();
        let mut info = CaptureInfo {
            device_sequence,
            received_at: crate::file::mono_now(),
            timecode: None,
            audio_samples: 0,
            signal: SignalStatus::Valid,
            source_bit_depth: 10,
        };
        let judged = judge(&format);
        let mut stats = WidenStats::default();
        match judged {
            Err(_) => info.signal = SignalStatus::WrongFormat(described(&Facts::of(&format))),
            Ok(samples) => {
                info.source_bit_depth = samples.bit_depth();
                let vinfo = gst_video::VideoInfo::from_caps(caps)
                    .map_err(|e| IoError::Device(format!("received caps {caps}: {e}")))?;
                stats = copy_picture(&vinfo, buffer, samples, into.video)?;
            }
        }
        self.last = Some(SourceFrame {
            format,
            pts_ns,
            samples: judged.as_ref().ok().copied(),
            problems: judged.err().unwrap_or_default(),
            stats,
        });
        Ok(info)
    }
}
