//! THROWAWAY spike file I/O.
//!
//! Backend "ffmpeg": the `ffmpeg` command-line tool as a child process, raw
//! yuv422p10le over pipes. Nothing is linked, so the host's GPL FFmpeg build
//! does not encumber the binary (THIRD_PARTY.md); this is a measurement
//! harness, not the engine's I/O design.
//!
//! Backend "gst" (feature `gst`): gstreamer-rs appsink/appsrc, I422_10LE.

use std::io::{Read, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use anyhow::{Context, Result, bail};

pub const RATE: &str = "60000/1001";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    /// ProRes 422 HQ, 10-bit 4:2:2 (lossy, the realistic file case).
    Prores,
    /// FFV1, 10-bit 4:2:2, lossless (for bit-exact checks).
    Ffv1,
}

impl Codec {
    pub fn parse(s: &str) -> Result<Codec> {
        match s {
            "prores" => Ok(Codec::Prores),
            "ffv1" => Ok(Codec::Ffv1),
            _ => bail!("unknown codec {s} (prores|ffv1)"),
        }
    }
}

pub trait FrameReader: Send {
    /// Fills `buf` with the next frame (yuv422p10le, no padding). Returns
    /// false at end of stream.
    fn read_frame(&mut self, buf: &mut [u8]) -> Result<bool>;
}

pub trait FrameWriter: Send {
    fn write_frame(&mut self, buf: &[u8]) -> Result<()>;
    fn finish(self: Box<Self>) -> Result<()>;
}

fn ffmpeg_bin() -> String {
    std::env::var("NOTELE_FFMPEG").unwrap_or_else(|_| "ffmpeg".to_string())
}

pub struct FfmpegReader {
    child: Child,
    out: ChildStdout,
}

impl FfmpegReader {
    pub fn open(path: &str, width: u32, height: u32) -> Result<FfmpegReader> {
        let mut child = Command::new(ffmpeg_bin())
            .args(["-hide_banner", "-loglevel", "error", "-nostdin", "-i", path])
            .args(["-f", "rawvideo", "-pix_fmt", "yuv422p10le"])
            .args(["-s", &format!("{width}x{height}"), "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .context("spawn ffmpeg (decode); set NOTELE_FFMPEG or put ffmpeg on PATH")?;
        let out = child.stdout.take().context("ffmpeg stdout")?;
        Ok(FfmpegReader { child, out })
    }
}

impl FrameReader for FfmpegReader {
    fn read_frame(&mut self, buf: &mut [u8]) -> Result<bool> {
        let mut filled = 0;
        while filled < buf.len() {
            let n = self
                .out
                .read(&mut buf[filled..])
                .context("read ffmpeg pipe")?;
            if n == 0 {
                if filled == 0 {
                    let status = self.child.wait()?;
                    if !status.success() {
                        bail!("ffmpeg decoder exited with {status}");
                    }
                    return Ok(false);
                }
                bail!("truncated frame ({filled} of {} bytes)", buf.len());
            }
            filled += n;
        }
        Ok(true)
    }
}

pub struct FfmpegWriter {
    child: Child,
    stdin: Option<ChildStdin>,
}

impl FfmpegWriter {
    pub fn create(path: &str, width: u32, height: u32, codec: Codec) -> Result<FfmpegWriter> {
        let mut cmd = Command::new(ffmpeg_bin());
        cmd.args(["-hide_banner", "-loglevel", "error", "-y"])
            .args(["-f", "rawvideo", "-pix_fmt", "yuv422p10le"])
            .args(["-s", &format!("{width}x{height}"), "-r", RATE, "-i", "-"]);
        match codec {
            Codec::Prores => cmd.args([
                "-c:v",
                "prores_ks",
                "-profile:v",
                "3",
                "-vendor",
                "apl0",
                // prores_ks leaves primaries/transfer "unknown" in the frame
                // header even with -color_trc; the bitstream filter sets them.
                "-bsf:v",
                "prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
            ]),
            Codec::Ffv1 => cmd.args([
                "-c:v", "ffv1", "-level", "3", "-slices", "16", "-threads", "16",
            ]),
        };
        cmd.args(["-pix_fmt", "yuv422p10le"])
            .args([
                "-color_primaries",
                "bt709",
                "-color_trc",
                "bt709",
                "-colorspace",
                "bt709",
            ])
            .args(["-color_range", "tv", path]);
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .context("spawn ffmpeg (encode)")?;
        let stdin = child.stdin.take();
        Ok(FfmpegWriter { child, stdin })
    }
}

impl FrameWriter for FfmpegWriter {
    fn write_frame(&mut self, buf: &[u8]) -> Result<()> {
        self.stdin
            .as_mut()
            .context("encoder closed")?
            .write_all(buf)
            .context("write ffmpeg pipe")
    }

    fn finish(mut self: Box<Self>) -> Result<()> {
        drop(self.stdin.take());
        let status = self.child.wait()?;
        if !status.success() {
            bail!("ffmpeg encoder exited with {status}");
        }
        Ok(())
    }
}

#[cfg(feature = "gst")]
pub mod gst {
    //! gstreamer-rs backend. Decode: `filesrc ! decodebin ! videoconvert !
    //! I422_10LE ! appsink`. Encode: `appsrc ! (encoder) ! mux ! filesink`.
    use anyhow::{Context, Result, anyhow, bail};
    use gstreamer as gst;
    use gstreamer::prelude::*;
    use gstreamer_app as gst_app;
    use gstreamer_video as gst_video;
    use gstreamer_video::prelude::*;

    use super::{Codec, FrameReader, FrameWriter};

    fn init() -> Result<()> {
        gst::init().context("gst::init")
    }

    pub struct GstReader {
        pipeline: gst::Pipeline,
        sink: gst_app::AppSink,
        info: gst_video::VideoInfo,
        reported: bool,
    }

    impl GstReader {
        pub fn open(path: &str, width: u32, height: u32) -> Result<GstReader> {
            init()?;
            let desc = format!(
                "filesrc location=\"{path}\" ! decodebin ! videoconvert ! \
                 video/x-raw,format=I422_10LE,width={width},height={height} ! \
                 appsink name=sink sync=false max-buffers=4"
            );
            let pipeline = gst::parse::launch(&desc)
                .context("gst parse_launch (decode)")?
                .downcast::<gst::Pipeline>()
                .map_err(|_| anyhow!("not a pipeline"))?;
            let sink = pipeline
                .by_name("sink")
                .context("appsink")?
                .downcast::<gst_app::AppSink>()
                .map_err(|_| anyhow!("not an appsink"))?;
            let info =
                gst_video::VideoInfo::builder(gst_video::VideoFormat::I42210le, width, height)
                    .build()
                    .context("video info")?;
            pipeline
                .set_state(gst::State::Playing)
                .context("decode pipeline to Playing")?;
            Ok(GstReader {
                pipeline,
                sink,
                info,
                reported: false,
            })
        }

        /// Which decoder decodebin picked and what it outputs (bit depth and
        /// chroma can silently drop before videoconvert).
        fn report_decoder(&self) {
            for e in self.pipeline.iterate_recurse().into_iter().flatten() {
                let Some(f) = e.factory() else { continue };
                if !f
                    .metadata(gst::ELEMENT_METADATA_KLASS)
                    .unwrap_or("")
                    .contains("Decoder")
                {
                    continue;
                }
                let caps = e
                    .static_pad("src")
                    .and_then(|p| p.current_caps())
                    .map(|c| c.to_string())
                    .unwrap_or_default();
                eprintln!("gst decoder: {} ({}) src caps: {caps}", e.name(), f.name());
            }
        }
    }

    impl FrameReader for GstReader {
        fn read_frame(&mut self, buf: &mut [u8]) -> Result<bool> {
            let sample = match self.sink.pull_sample() {
                Ok(s) => s,
                Err(_) => {
                    if self.sink.is_eos() {
                        self.pipeline.set_state(gst::State::Null)?;
                        return Ok(false);
                    }
                    bail!("appsink pull_sample failed (pipeline error)");
                }
            };
            if !self.reported {
                self.report_decoder();
                self.reported = true;
            }
            let buffer = sample.buffer().context("sample without buffer")?;
            let frame = gst_video::VideoFrameRef::from_buffer_ref_readable(buffer, &self.info)
                .map_err(|_| anyhow!("map video frame"))?;
            let (w, h) = (self.info.width() as usize, self.info.height() as usize);
            let mut off = 0;
            for plane in 0..3u32 {
                let pw = if plane == 0 { w } else { w / 2 } * 2;
                let stride = frame.plane_stride()[plane as usize] as usize;
                let data = frame
                    .plane_data(plane)
                    .map_err(|e| anyhow!("plane {plane}: {e}"))?;
                for row in 0..h {
                    buf[off..off + pw].copy_from_slice(&data[row * stride..row * stride + pw]);
                    off += pw;
                }
            }
            Ok(true)
        }
    }

    pub struct GstWriter {
        pipeline: gst::Pipeline,
        src: gst_app::AppSrc,
        info: gst_video::VideoInfo,
        n: u64,
    }

    impl GstWriter {
        pub fn create(path: &str, width: u32, height: u32, codec: Codec) -> Result<GstWriter> {
            init()?;
            let enc = match codec {
                Codec::Prores => "avenc_prores_ks profile=hq threads=0 ! qtmux",
                Codec::Ffv1 => "avenc_ffv1 threads=0 slices=16 ! matroskamux",
            };
            let desc = format!(
                "appsrc name=src format=time is-live=false block=true max-buffers=4 ! \
                 {enc} ! filesink location=\"{path}\""
            );
            let pipeline = gst::parse::launch(&desc)
                .context("gst parse_launch (encode)")?
                .downcast::<gst::Pipeline>()
                .map_err(|_| anyhow!("not a pipeline"))?;
            let src = pipeline
                .by_name("src")
                .context("appsrc")?
                .downcast::<gst_app::AppSrc>()
                .map_err(|_| anyhow!("not an appsrc"))?;
            let info =
                gst_video::VideoInfo::builder(gst_video::VideoFormat::I42210le, width, height)
                    .fps(gst::Fraction::new(60000, 1001))
                    .colorimetry(&gst_video::VideoColorimetry::new(
                        gst_video::VideoColorRange::Range16_235,
                        gst_video::VideoColorMatrix::Bt709,
                        gst_video::VideoTransferFunction::Bt709,
                        gst_video::VideoColorPrimaries::Bt709,
                    ))
                    .build()
                    .context("video info")?;
            src.set_caps(Some(&info.to_caps().context("caps")?));
            pipeline
                .set_state(gst::State::Playing)
                .context("encode pipeline to Playing")?;
            Ok(GstWriter {
                pipeline,
                src,
                info,
                n: 0,
            })
        }
    }

    impl FrameWriter for GstWriter {
        fn write_frame(&mut self, buf: &[u8]) -> Result<()> {
            let mut b = gst::Buffer::with_size(self.info.size()).context("alloc buffer")?;
            {
                let bm = b.get_mut().context("buffer not writable")?;
                // Frame n starts at n * 1001/60000 s, in integer nanoseconds.
                let at = |n: u64| (u128::from(n) * 1_001_000_000_000 / 60_000) as u64;
                bm.set_pts(gst::ClockTime::from_nseconds(at(self.n)));
                bm.set_duration(gst::ClockTime::from_nseconds(at(self.n + 1) - at(self.n)));
                let mut frame = gst_video::VideoFrameRef::from_buffer_ref_writable(bm, &self.info)
                    .map_err(|_| anyhow!("map video frame"))?;
                let (w, h) = (self.info.width() as usize, self.info.height() as usize);
                let mut off = 0;
                for plane in 0..3u32 {
                    let pw = if plane == 0 { w } else { w / 2 } * 2;
                    let stride = frame.plane_stride()[plane as usize] as usize;
                    let data = frame
                        .plane_data_mut(plane)
                        .map_err(|e| anyhow!("plane {plane}: {e}"))?;
                    for row in 0..h {
                        data[row * stride..row * stride + pw].copy_from_slice(&buf[off..off + pw]);
                        off += pw;
                    }
                }
            }
            self.n += 1;
            self.src
                .push_buffer(b)
                .map_err(|e| anyhow!("appsrc push: {e:?}"))?;
            Ok(())
        }

        fn finish(self: Box<Self>) -> Result<()> {
            self.src
                .end_of_stream()
                .map_err(|e| anyhow!("appsrc eos: {e:?}"))?;
            let bus = self.pipeline.bus().context("bus")?;
            for msg in bus.iter_timed(gst::ClockTime::NONE) {
                match msg.view() {
                    gst::MessageView::Eos(..) => break,
                    gst::MessageView::Error(e) => {
                        self.pipeline.set_state(gst::State::Null)?;
                        bail!("encode pipeline error: {}", e.error());
                    }
                    _ => {}
                }
            }
            self.pipeline.set_state(gst::State::Null)?;
            Ok(())
        }
    }
}
