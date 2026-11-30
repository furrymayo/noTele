//! [`FileOutput`]: `Planar16` frames encoded through GStreamer into a
//! QuickTime file, on a virtual clock.

use super::{
    FORMAT, FRAME_BYTES, FileInput, clock, error_of, frame_pts_ns, init, make, pending_error,
    planar16_info, plane_rows,
};
use crate::{DeviceTiming, FrameBuf, IoError, PresentReport, Tick, VideoOutput};
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use notele_core::time::MonoNs;
use notele_core::video::{PixelLayout, VideoFormat};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Frames the source may hold before [`VideoOutput::present`] waits.
const MAX_QUEUED: u64 = 4;

/// The codec of a written file. Both are 10-bit 4:2:2 in QuickTime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileCodec {
    /// Uncompressed v210 (`videoconvert` packs `Planar16` losslessly):
    /// bit-exact, about 5.5 MB per frame.
    V210,
    /// ProRes 422 HQ (`avenc_prores_ks profile=hq`, gst-libav): lossy, the
    /// realistic file case.
    ProresHq,
}

impl FileCodec {
    pub fn parse(s: &str) -> Result<FileCodec, IoError> {
        match s {
            "v210" => Ok(FileCodec::V210),
            "prores-hq" => Ok(FileCodec::ProresHq),
            _ => Err(IoError::Device(format!(
                "unknown file codec '{s}' (v210 | prores-hq)"
            ))),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            FileCodec::V210 => "v210",
            FileCodec::ProresHq => "prores-hq",
        }
    }
}

/// What [`FileOutput::finish`] checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileOutputSummary {
    pub path: PathBuf,
    pub codec: FileCodec,
    pub frames_presented: u64,
    /// Frames that reached the muxer (counted on its input pad).
    pub frames_muxed: u64,
    /// Frames the written file announces when re-opened.
    pub frames_in_file: u64,
    /// The decoder that re-opened it.
    pub reopened_with: String,
}

/// A file written frame by frame (SPEC §12.1, `file:` backend). Ticks are
/// virtual: [`VideoOutput::wait_tick`] returns at once and frame `n` is
/// timestamped `n * 1001/60000 s` exactly. Call [`FileOutput::finish`]: a
/// file dropped without it is incomplete (no QuickTime index).
pub struct FileOutput {
    pipeline: gst::Pipeline,
    src: gst_app::AppSrc,
    info: gst_video::VideoInfo,
    path: PathBuf,
    codec: FileCodec,
    presented: u64,
    muxed: Arc<AtomicU64>,
    finished: bool,
}

impl FileOutput {
    /// Creates (or replaces) `path` and starts the encoder.
    pub fn create(path: &Path, codec: FileCodec) -> Result<FileOutput, IoError> {
        init()?;
        let location = path
            .to_str()
            .ok_or_else(|| IoError::Device(format!("path is not UTF-8: {}", path.display())))?;
        let info = planar16_info()?;
        let caps = info
            .to_caps()
            .map_err(|e| IoError::Device(format!("caps: {e}")))?;
        let pipeline = gst::Pipeline::with_name("notele-file-out");
        let src = gst_app::AppSrc::builder()
            .name("src")
            .caps(&caps)
            .format(gst::Format::Time)
            .is_live(false)
            .block(false)
            .build();
        let mux = make("qtmux", "mux")?;
        let sink = make("filesink", "sink")?;
        sink.set_property("location", location);
        sink.set_property("sync", false);
        let chain: Vec<gst::Element> = match codec {
            FileCodec::V210 => {
                let convert = make("videoconvert", "convert")?;
                convert.set_property_from_str("dither", "none");
                let filter = make("capsfilter", "v210")?;
                filter.set_property(
                    "caps",
                    gst_video::VideoCapsBuilder::new()
                        .format(gst_video::VideoFormat::V210)
                        .build(),
                );
                vec![convert, filter]
            }
            FileCodec::ProresHq => {
                let enc = make("avenc_prores_ks", "encode")?;
                enc.set_property_from_str("profile", "hq");
                // Slice threads (auto count), as the spike's run E; the
                // encoder's default is one thread.
                enc.set_property_from_str("threads", "auto");
                vec![enc]
            }
        };
        pipeline
            .add(&src)
            .and_then(|()| pipeline.add_many(&chain))
            .and_then(|()| pipeline.add_many([&mux, &sink]))
            .map_err(|e| IoError::Device(format!("building encode pipeline: {e}")))?;
        let mut all: Vec<&gst::Element> = vec![src.upcast_ref()];
        all.extend(chain.iter());
        all.extend([&mux, &sink]);
        gst::Element::link_many(all)
            .map_err(|e| IoError::Device(format!("linking encode pipeline: {e}")))?;

        // The output boundary count: every buffer that enters the muxer.
        let muxed = Arc::new(AtomicU64::new(0));
        let last = chain
            .last()
            .and_then(|e| e.static_pad("src"))
            .ok_or_else(|| IoError::Device("encoder has no src pad".into()))?;
        let count = Arc::clone(&muxed);
        last.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
            count.fetch_add(1, Ordering::Relaxed);
            gst::PadProbeReturn::Ok
        })
        .ok_or_else(|| IoError::Device("could not count muxer input".into()))?;

        // No waiting here: a sink prerolls only on the first frame, so the
        // state change completes asynchronously in `present`.
        if pipeline.set_state(gst::State::Playing).is_err() {
            let e = pipeline
                .bus()
                .and_then(|b| pending_error(&b))
                .unwrap_or_else(|| IoError::Device("encode pipeline refused to start".into()));
            let _ = pipeline.set_state(gst::State::Null);
            return Err(e);
        }
        Ok(FileOutput {
            pipeline,
            src,
            info,
            path: path.to_path_buf(),
            codec,
            presented: 0,
            muxed,
            finished: false,
        })
    }

    pub fn frames_presented(&self) -> u64 {
        self.presented
    }

    /// Ends the stream, waits for the file to be complete (up to
    /// `timeout`), then checks both output boundaries (D-012): every
    /// presented frame reached the muxer, and the file, re-opened, is the
    /// house format and announces exactly the presented frames.
    pub fn finish(mut self, timeout: Duration) -> Result<FileOutputSummary, IoError> {
        self.finished = true;
        self.src
            .end_of_stream()
            .map_err(|e| IoError::Device(format!("ending the stream: {e:?}")))?;
        let bus = self
            .pipeline
            .bus()
            .ok_or_else(|| IoError::Device("pipeline without a bus".into()))?;
        let msg = bus.timed_pop_filtered(
            clock(timeout),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        let _ = self.pipeline.set_state(gst::State::Null);
        match msg {
            None => {
                return Err(IoError::Device(format!(
                    "{}: the encoder did not finish within {timeout:?}",
                    self.path.display()
                )));
            }
            Some(m) => {
                if let Some(e) = error_of(&m) {
                    return Err(e);
                }
            }
        }
        let frames_muxed = self.muxed.load(Ordering::Relaxed);
        if frames_muxed != self.presented {
            return Err(IoError::Device(format!(
                "{}: {frames_muxed} of {} presented frames reached the muxer (frame count check, D-012)",
                self.path.display(),
                self.presented
            )));
        }
        // qtmux's colour atom has no range field; the house format is
        // limited range, so say so in the file (module `mov`).
        super::mov::tag_limited_range(&self.path)?;
        let back = FileInput::open(&self.path)?;
        let frames_in_file = back.info().expected_frames.ok_or_else(|| {
            IoError::Device(format!(
                "{}: the written file announces no duration",
                self.path.display()
            ))
        })?;
        if frames_in_file != self.presented {
            return Err(IoError::Device(format!(
                "{}: the written file announces {frames_in_file} frames, {} were presented (frame count check, D-012)",
                self.path.display(),
                self.presented
            )));
        }
        Ok(FileOutputSummary {
            path: self.path.clone(),
            codec: self.codec,
            frames_presented: self.presented,
            frames_muxed,
            frames_in_file,
            reopened_with: back.info().decoder.clone(),
        })
    }

    fn tick(&self, index: u64) -> Tick {
        Tick {
            index,
            at: MonoNs(frame_pts_ns(index, FORMAT.rate)),
        }
    }
}

impl Drop for FileOutput {
    fn drop(&mut self) {
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl VideoOutput for FileOutput {
    fn format(&self) -> VideoFormat {
        FORMAT
    }

    fn timing(&self) -> DeviceTiming {
        DeviceTiming {
            lead_frames: 0,
            reference_locked: None,
            real_time: false,
        }
    }

    /// Virtual clock: returns at once with the next frame's tick, whose
    /// `at` is the frame's time in the file, not a monotonic reading.
    fn wait_tick(&mut self, _timeout: Duration) -> Result<Tick, IoError> {
        if self.finished {
            return Err(IoError::EndOfStream);
        }
        Ok(self.tick(self.presented))
    }

    /// Queues one `Planar16` frame. Waits while the encoder is
    /// [`MAX_QUEUED`] frames behind, but never past `timeout`. Frames that
    /// carry audio or ancillary packets are refused: Phase 1 file output
    /// writes video only (SPEC §6.4), and dropping them silently would hide
    /// it.
    fn present(
        &mut self,
        frame: FrameBuf<'_>,
        timeout: Duration,
    ) -> Result<PresentReport, IoError> {
        if self.finished {
            return Err(IoError::EndOfStream);
        }
        if frame.layout != PixelLayout::Planar16 {
            return Err(IoError::Device(format!(
                "file output takes Planar16 frames (SPEC §6.3), got {:?}",
                frame.layout
            )));
        }
        if frame.video.len() != FRAME_BYTES {
            return Err(IoError::Device(format!(
                "frame holds {} bytes, a Planar16 frame is {FRAME_BYTES}",
                frame.video.len()
            )));
        }
        if !frame.audio.is_empty() || !frame.anc.is_empty() {
            return Err(IoError::Device(
                "file output writes video only in Phase 1: this frame carries audio or ancillary data (SPEC §6.4)".into(),
            ));
        }
        let bus = self
            .pipeline
            .bus()
            .ok_or_else(|| IoError::Device("pipeline without a bus".into()))?;
        let deadline = Instant::now() + timeout;
        while self.src.current_level_buffers() >= MAX_QUEUED {
            if let Some(e) = pending_error(&bus) {
                return Err(e);
            }
            if Instant::now() >= deadline {
                return Err(IoError::Timeout);
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        if let Some(e) = pending_error(&bus) {
            return Err(e);
        }

        let n = self.presented;
        let mut buffer = gst::Buffer::with_size(self.info.size())
            .map_err(|e| IoError::Device(format!("allocating a frame: {e}")))?;
        {
            let b = buffer
                .get_mut()
                .ok_or_else(|| IoError::Device("new buffer not writable".into()))?;
            let pts = frame_pts_ns(n, FORMAT.rate);
            b.set_pts(gst::ClockTime::from_nseconds(pts));
            b.set_duration(gst::ClockTime::from_nseconds(
                frame_pts_ns(n + 1, FORMAT.rate) - pts,
            ));
            let mut map = gst_video::VideoFrameRef::from_buffer_ref_writable(b, &self.info)
                .map_err(|_| IoError::Device("mapping an output frame".into()))?;
            let mut off = 0;
            for (plane, (row_bytes, rows, stride)) in (0u32..).zip(plane_rows(&self.info)) {
                let data = map
                    .plane_data_mut(plane)
                    .map_err(|e| IoError::Device(format!("plane {plane}: {e}")))?;
                for r in 0..rows {
                    let dst = data
                        .get_mut(r * stride..r * stride + row_bytes)
                        .ok_or_else(|| IoError::Device(format!("plane {plane} row {r} short")))?;
                    dst.copy_from_slice(&frame.video[off..off + row_bytes]);
                    off += row_bytes;
                }
            }
        }
        self.src
            .push_buffer(buffer)
            .map_err(|e| IoError::Device(format!("encoder refused frame {n}: {e:?}")))?;
        self.presented += 1;
        Ok(PresentReport {
            tick: self.tick(n),
            device_queued: u32::try_from(self.src.current_level_buffers()).unwrap_or(u32::MAX),
            device_slipped: false,
        })
    }
}
