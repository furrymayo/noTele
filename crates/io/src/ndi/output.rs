//! The video core's NDI output (card M4-07; docs/SPEC.md §5.1, §6.1, §6.4,
//! §12; D-009, D-017, D-039): an NDI sender fed by the output thread.
//!
//! **Pipeline.** `appsrc (video) ! ndisinkcombiner ! ndisink`, plus `appsrc
//! (audio) ! ndisinkcombiner.audio` when audio channels are configured. The
//! plugin's sender takes 8-bit UYVY (it has no 16-bit path, D-029), so the
//! house `Planar16` frame is narrowed with `c8 = c10 >> 2`, the exact inverse
//! of the input's widening `c10 = c8 * 4` (SPEC §6.1): an 8-bit source
//! passed through this program leaves with its codes unchanged, a 10-bit
//! source loses its two low bits, and every report says "NDI, 8-bit".
//!
//! **Timing (SPEC §5.1).** The host clock paces the output thread; `ndisink`
//! runs with `sync=false` and sends a frame as soon as it has it. The
//! combiner holds one video frame until the next arrives (it pairs the audio
//! that falls inside the frame's duration), so the picture leaves one tick
//! after `present`; that is the device lead this output reports. Frames are
//! queued in `appsrc` with `block=false` and a downstream-leaky queue:
//! `present` never waits for the sender; a frame the sender has not taken
//! by the time the queue is full is dropped and counted.
//!
//! **Audio (SPEC §6.4).** 24-bit left-justified `i32` becomes F32 at the
//! configured channel count. A frame that carries no audio (black, a
//! source without audio) sends the cadence's worth of silence, so the
//! combiner never waits on the audio pad. NDI carries no ancillary data:
//! packets are dropped and the summary says so.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use notele_core::time::MonoNs;
use notele_core::video::{PixelLayout, VideoFormat};

use super::{Availability, availability};
use crate::file::{FORMAT, FRAME_BYTES, clock, error_of, frame_pts_ns, pending_error};
use crate::{DeviceTiming, FrameBuf, IoError, PresentReport, Tick, VideoOutput};

/// The elements the output needs beyond the input's.
pub const REQUIRED_ELEMENTS: &[&str] = &["ndisink", "ndisinkcombiner"];

/// Bytes of one 1920x1080 UYVY frame.
pub const UYVY_BYTES: usize = 1920 * 1080 * 2;

/// Options of [`NdiOutput::create`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputOptions {
    /// The sender's NDI name (the machine name is prefixed by the runtime).
    pub ndi_name: String,
    /// Audio channels sent with every frame (0 = video only).
    pub audio_channels: u16,
    /// Frames `appsrc` may hold before dropping the oldest.
    pub queue_frames: u32,
}

impl Default for OutputOptions {
    fn default() -> Self {
        OutputOptions {
            ndi_name: "noTele".into(),
            audio_channels: 2,
            queue_frames: 4,
        }
    }
}

/// What the output did, for the run summary.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NdiOutputSummary {
    pub ndi_name: String,
    pub frames_presented: u64,
    /// Frames dropped because the sender had not taken the queued ones.
    pub frames_dropped: u64,
    /// Frames sent with silence in place of missing audio.
    pub silence_frames: u64,
    /// Frames whose audio was short of the cadence and padded with silence
    /// to the frame's full duration.
    pub audio_padded_frames: u64,
    /// Frames whose audio was not sent (every audio buffer still with the
    /// sender).
    pub audio_dropped_frames: u64,
    /// Frames whose ancillary packets were dropped (NDI carries none).
    pub anc_dropped_frames: u64,
    pub audio_channels: u16,
    /// Buffers the sender took (counted at the combiner's output).
    pub frames_sent: u64,
}

/// An NDI sender taking the video core's output frames.
pub struct NdiOutput {
    pipeline: gst::Pipeline,
    video: gst_app::AppSrc,
    audio: Option<gst_app::AppSrc>,
    pool: gst::BufferPool,
    /// Audio buffers, one per frame, so audio allocates nothing either.
    audio_pool: Option<gst::BufferPool>,
    opts: OutputOptions,
    presented: u64,
    dropped: u64,
    silence_frames: u64,
    /// Frames whose short audio was padded to the cadence.
    audio_padded: u64,
    /// Frames whose audio was not sent because every audio buffer was
    /// still with the sender.
    audio_dropped: u64,
    anc_dropped_frames: u64,
    sent: Arc<AtomicU64>,
    finished: bool,
}

/// Most samples per channel in one frame (801 at 59.94 Hz).
const MAX_AUDIO_SAMPLES: usize = 801;

/// An active pool of `count` buffers of `bytes`.
fn make_pool(
    caps: Option<&gst::Caps>,
    bytes: usize,
    count: u32,
) -> Result<gst::BufferPool, IoError> {
    let pool = gst::BufferPool::new();
    let mut cfg = pool.config();
    cfg.set_params(caps, u32::try_from(bytes).unwrap_or(u32::MAX), count, count);
    pool.set_config(cfg)
        .map_err(|e| IoError::Device(format!("configuring a buffer pool: {e:?}")))?;
    pool.set_active(true)
        .map_err(|e| IoError::Device(format!("activating a buffer pool: {e:?}")))?;
    Ok(pool)
}

fn uyvy_caps() -> gst::Caps {
    gst::Caps::builder("video/x-raw")
        .field("format", "UYVY")
        .field("width", 1920i32)
        .field("height", 1080i32)
        .field("framerate", gst::Fraction::new(60_000, 1_001))
        .field("interlace-mode", "progressive")
        .field("colorimetry", "bt709")
        .field("pixel-aspect-ratio", gst::Fraction::new(1, 1))
        .build()
}

fn audio_caps(channels: u16) -> gst::Caps {
    gst::Caps::builder("audio/x-raw")
        .field("format", "F32LE")
        .field("layout", "interleaved")
        .field("rate", 48_000i32)
        .field("channels", i32::from(channels))
        .build()
}

impl NdiOutput {
    /// Starts a sender named `opts.ndi_name`. Fails with "NDI unavailable:
    /// ..." when the plugin or the runtime is missing: an output that cannot
    /// send is a start error, not a silent one.
    pub fn create(opts: OutputOptions) -> Result<NdiOutput, IoError> {
        if let Availability::Unavailable(why) = availability() {
            return Err(IoError::Device(format!("NDI unavailable: {why}")));
        }
        let missing: Vec<&str> = REQUIRED_ELEMENTS
            .iter()
            .copied()
            .filter(|f| gst::ElementFactory::find(f).is_none())
            .collect();
        if !missing.is_empty() {
            return Err(IoError::Device(format!(
                "NDI unavailable: GStreamer's NDI plugin lacks {}",
                missing.join(", ")
            )));
        }
        if opts.ndi_name.trim().is_empty() {
            return Err(IoError::Device("the NDI sender needs a name".into()));
        }
        NdiOutput::build(opts, true)
    }

    /// The same output with `fakesink`s in place of the NDI sender (**not
    /// NDI**): everything up to the sender runs (narrowing, the frame and
    /// audio pools, the leaky queues), so the output thread's work can be
    /// proven on any host, the allocation test among it.
    pub fn create_test(opts: OutputOptions) -> Result<NdiOutput, IoError> {
        crate::file::init()?;
        NdiOutput::build(opts, false)
    }

    fn build(opts: OutputOptions, ndi: bool) -> Result<NdiOutput, IoError> {
        let video = gst_app::AppSrc::builder()
            .name("video")
            .caps(&uyvy_caps())
            .format(gst::Format::Time)
            .is_live(true)
            .block(false)
            .do_timestamp(false)
            .max_buffers(u64::from(opts.queue_frames.max(1)))
            .leaky_type(gst_app::AppLeakyType::Downstream)
            .build();
        let pipeline = gst::Pipeline::with_name("notele-ndi-out");
        let fakesink = |name: &str| -> Result<gst::Element, IoError> {
            let s = crate::file::make("fakesink", name)?;
            s.set_property("sync", false);
            s.set_property("async", false);
            Ok(s)
        };
        // `combiner` is where audio is linked and where frames taken are
        // counted: the NDI combiner, or the test's video sink.
        let combiner = if ndi {
            let combiner = crate::file::make("ndisinkcombiner", "combiner")?;
            let sink = crate::file::make("ndisink", "ndisink")?;
            sink.set_property("ndi-name", opts.ndi_name.as_str());
            sink.set_property("sync", false);
            sink.set_property("async", false);
            pipeline
                .add_many([video.upcast_ref(), &combiner, &sink])
                .map_err(|e| IoError::Device(format!("building the NDI output: {e}")))?;
            combiner
                .link(&sink)
                .map_err(|e| IoError::Device(format!("linking ndisink: {e}")))?;
            combiner
        } else {
            let sink = fakesink("video_sink")?;
            pipeline
                .add_many([video.upcast_ref(), &sink])
                .map_err(|e| IoError::Device(format!("building the test output: {e}")))?;
            sink
        };
        video
            .link(&combiner)
            .map_err(|e| IoError::Device(format!("linking the video source: {e}")))?;
        let audio = if opts.audio_channels > 0 {
            let a = gst_app::AppSrc::builder()
                .name("audio")
                .caps(&audio_caps(opts.audio_channels))
                .format(gst::Format::Time)
                .is_live(true)
                .block(false)
                .do_timestamp(false)
                .max_buffers(u64::from(opts.queue_frames.max(1)) * 2)
                .leaky_type(gst_app::AppLeakyType::Downstream)
                .build();
            pipeline
                .add(&a)
                .map_err(|e| IoError::Device(format!("building the NDI output: {e}")))?;
            let pad = if ndi {
                combiner
                    .request_pad_simple("audio")
                    .ok_or_else(|| IoError::Device("ndisinkcombiner has no audio pad".into()))?
            } else {
                let s = fakesink("audio_sink")?;
                pipeline
                    .add(&s)
                    .map_err(|e| IoError::Device(format!("building the test output: {e}")))?;
                s.static_pad("sink")
                    .ok_or_else(|| IoError::Device("fakesink without a pad".into()))?
            };
            let src_pad = a
                .static_pad("src")
                .ok_or_else(|| IoError::Device("audio appsrc without a pad".into()))?;
            src_pad
                .link(&pad)
                .map_err(|e| IoError::Device(format!("linking the audio source: {e:?}")))?;
            Some(a)
        } else {
            None
        };
        // Frames the sender took: a probe on the combiner's output (the
        // test sink's input).
        let sent = Arc::new(AtomicU64::new(0));
        let counted = if ndi {
            combiner.static_pad("src")
        } else {
            combiner.static_pad("sink")
        };
        if let Some(p) = counted {
            let s = Arc::clone(&sent);
            p.add_probe(gst::PadProbeType::BUFFER, move |_, _| {
                s.fetch_add(1, Ordering::Relaxed);
                gst::PadProbeReturn::Ok
            });
        }
        // Pools of frame and audio buffers so the output thread allocates
        // nothing per frame; an empty pool = the sender is behind = drop
        // (never wait).
        let pool = make_pool(Some(&uyvy_caps()), UYVY_BYTES, opts.queue_frames.max(1) + 2)?;
        let channels = usize::from(opts.audio_channels);
        let audio_pool = if channels > 0 {
            Some(make_pool(
                Some(&audio_caps(opts.audio_channels)),
                MAX_AUDIO_SAMPLES * channels * 4,
                opts.queue_frames.max(1) * 2 + 2,
            )?)
        } else {
            None
        };
        if pipeline.set_state(gst::State::Playing).is_err() {
            let e = pipeline
                .bus()
                .and_then(|b| pending_error(&b))
                .unwrap_or_else(|| IoError::Device("the NDI output refused to start".into()));
            let _ = pipeline.set_state(gst::State::Null);
            return Err(e);
        }
        Ok(NdiOutput {
            pipeline,
            video,
            audio,
            pool,
            audio_pool,
            opts,
            presented: 0,
            dropped: 0,
            silence_frames: 0,
            audio_padded: 0,
            audio_dropped: 0,
            anc_dropped_frames: 0,
            sent,
            finished: false,
        })
    }

    pub fn ndi_name(&self) -> &str {
        &self.opts.ndi_name
    }

    /// Ends the stream and waits for the sender to take what it has, at most
    /// `timeout`.
    pub fn finish(mut self, timeout: Duration) -> Result<NdiOutputSummary, IoError> {
        self.finished = true;
        let _ = self.video.end_of_stream();
        if let Some(a) = &self.audio {
            let _ = a.end_of_stream();
        }
        let bus = self
            .pipeline
            .bus()
            .ok_or_else(|| IoError::Device("pipeline without a bus".into()))?;
        let msg = bus.timed_pop_filtered(
            clock(timeout),
            &[gst::MessageType::Eos, gst::MessageType::Error],
        );
        let _ = self.pool.set_active(false);
        if let Some(p) = &self.audio_pool {
            let _ = p.set_active(false);
        }
        let _ = self.pipeline.set_state(gst::State::Null);
        if let Some(m) = msg
            && let Some(e) = error_of(&m)
        {
            return Err(e);
        }
        Ok(NdiOutputSummary {
            ndi_name: self.opts.ndi_name.clone(),
            frames_presented: self.presented,
            frames_dropped: self.dropped,
            silence_frames: self.silence_frames,
            audio_padded_frames: self.audio_padded,
            audio_dropped_frames: self.audio_dropped,
            anc_dropped_frames: self.anc_dropped_frames,
            audio_channels: self.opts.audio_channels,
            frames_sent: self.sent.load(Ordering::Relaxed),
        })
    }

    fn tick(&self, index: u64) -> Tick {
        Tick {
            index,
            at: MonoNs(frame_pts_ns(index, FORMAT.rate)),
        }
    }
}

impl Drop for NdiOutput {
    fn drop(&mut self) {
        let _ = self.pool.set_active(false);
        if let Some(p) = &self.audio_pool {
            let _ = p.set_active(false);
        }
        let _ = self.pipeline.set_state(gst::State::Null);
    }
}

impl VideoOutput for NdiOutput {
    fn format(&self) -> VideoFormat {
        FORMAT
    }

    fn timing(&self) -> DeviceTiming {
        DeviceTiming {
            // The combiner holds one frame (module documentation).
            lead_frames: 1,
            reference_locked: None,
            real_time: true,
        }
    }

    /// Host-paced: returns at once with the next frame's tick.
    fn wait_tick(&mut self, _timeout: Duration) -> Result<Tick, IoError> {
        if self.finished {
            return Err(IoError::EndOfStream);
        }
        Ok(self.tick(self.presented))
    }

    /// Queues one frame for the sender; never waits. `timeout` is unused:
    /// the queue is leaky, a frame the sender has not taken is dropped and
    /// counted, and the call returns within the conversion time.
    fn present(
        &mut self,
        frame: FrameBuf<'_>,
        _timeout: Duration,
    ) -> Result<PresentReport, IoError> {
        if self.finished {
            return Err(IoError::EndOfStream);
        }
        if frame.layout != PixelLayout::Planar16 || frame.video.len() < FRAME_BYTES {
            return Err(IoError::Device(format!(
                "NDI output takes Planar16 frames of {FRAME_BYTES} bytes (SPEC §6.3), got a {:?} buffer of {}",
                frame.layout,
                frame.video.len()
            )));
        }
        if let Some(e) = self.pipeline.bus().and_then(|b| pending_error(&b)) {
            return Err(e);
        }
        let n = self.presented;
        let pts = frame_pts_ns(n, FORMAT.rate);
        let duration = frame_pts_ns(n + 1, FORMAT.rate) - pts;
        if !frame.anc.is_empty() {
            self.anc_dropped_frames += 1;
        }
        let queued_before = self.video.current_level_buffers();
        let full = queued_before >= u64::from(self.opts.queue_frames.max(1));

        let mut buffer =
            match self
                .pool
                .acquire_buffer(Some(&gst::BufferPoolAcquireParams::with_flags(
                    gst::BufferPoolAcquireFlags::DONTWAIT,
                ))) {
                Ok(b) => b,
                Err(_) => {
                    // Every pool buffer is still with the sender: it is behind.
                    self.dropped += 1;
                    self.presented += 1;
                    return Ok(PresentReport {
                        tick: self.tick(n),
                        device_queued: u32::try_from(queued_before).unwrap_or(u32::MAX),
                        device_slipped: true,
                    });
                }
            };
        {
            let b = buffer
                .get_mut()
                .ok_or_else(|| IoError::Device("pool buffer not writable".into()))?;
            b.set_pts(gst::ClockTime::from_nseconds(pts));
            b.set_duration(gst::ClockTime::from_nseconds(duration));
            let mut map = b
                .map_writable()
                .map_err(|_| IoError::Device("mapping an output frame".into()))?;
            narrow_to_uyvy8(&frame.video[..FRAME_BYTES], 1920, 1080, map.as_mut_slice())?;
        }
        self.video
            .push_buffer(buffer)
            .map_err(|e| IoError::Device(format!("the NDI sender refused frame {n}: {e:?}")))?;
        if full {
            // The leaky queue let go of its oldest frame to take this one.
            self.dropped += 1;
        }

        if let (Some(a), Some(audio_pool)) = (&self.audio, &self.audio_pool) {
            let channels = usize::from(self.opts.audio_channels);
            let have = (frame.audio.len() / channels).min(MAX_AUDIO_SAMPLES);
            let cadence = usize::try_from(super::live::audio_cadence(n)).unwrap_or(800);
            // Every frame sends at least its cadence's worth (800 or 801),
            // so the buffer's duration is the frame's: a short frame (an
            // input underrun) is padded with silence, a frame without audio
            // is all silence, and the combiner never waits on the pad.
            let samples = have.max(cadence);
            if have == 0 {
                self.silence_frames += 1;
            } else if have < cadence {
                self.audio_padded += 1;
            }
            let bytes = samples * channels * 4;
            let acquired = audio_pool.acquire_buffer(Some(
                &gst::BufferPoolAcquireParams::with_flags(gst::BufferPoolAcquireFlags::DONTWAIT),
            ));
            match acquired {
                Ok(mut ab) => {
                    if let Some(b) = ab.get_mut() {
                        b.set_size(bytes);
                        b.set_pts(gst::ClockTime::from_nseconds(pts));
                        b.set_duration(gst::ClockTime::from_nseconds(duration));
                        if let Ok(mut map) = b.map_writable() {
                            let out = map.as_mut_slice();
                            let (chunks, _) = out.as_chunks_mut::<4>();
                            let mut src = frame.audio.iter().take(have * channels);
                            for dst in chunks.iter_mut() {
                                *dst = src.next().map_or(0f32, |&s| i24_to_f32(s)).to_le_bytes();
                            }
                        }
                    }
                    // A refused audio buffer is not a video fault; the
                    // combiner simply pairs the frame with no audio.
                    let _ = a.push_buffer(ab);
                }
                Err(_) => self.audio_dropped += 1,
            }
        }
        self.presented += 1;
        Ok(PresentReport {
            tick: self.tick(n),
            device_queued: u32::try_from(self.video.current_level_buffers()).unwrap_or(u32::MAX),
            device_slipped: full,
        })
    }
}

/// Narrows an unpadded `Planar16` frame to packed UYVY: `c8 = c10 >> 2`,
/// the inverse of the input's `c10 = c8 * 4` (SPEC §6.1). `out` must hold
/// `width * height * 2` bytes.
pub fn narrow_to_uyvy8(
    planar: &[u8],
    width: usize,
    height: usize,
    out: &mut [u8],
) -> Result<(), IoError> {
    if !width.is_multiple_of(2) {
        return Err(IoError::Device(format!(
            "UYVY needs an even width, got {width}"
        )));
    }
    let y_len = width * height * 2;
    let c_len = (width / 2) * height * 2;
    if planar.len() < y_len + 2 * c_len {
        return Err(IoError::Device(format!(
            "Planar16 frame of {} bytes is short of {width}x{height}",
            planar.len()
        )));
    }
    if out.len() < width * height * 2 {
        return Err(IoError::Device(format!(
            "UYVY buffer of {} bytes is short of {width}x{height}",
            out.len()
        )));
    }
    let (y, rest) = planar.split_at(y_len);
    let (cb, cr) = rest.split_at(c_len);
    let y16 = y.as_chunks::<2>().0;
    let cb16 = cb.as_chunks::<2>().0;
    let cr16 = cr.as_chunks::<2>().0;
    let pairs = width / 2;
    let hi = |b: [u8; 2]| (u16::from_le_bytes(b) >> 2) as u8;
    for r in 0..height {
        let yrow = y16[r * width..(r + 1) * width].as_chunks::<2>().0;
        let cbrow = &cb16[r * pairs..(r + 1) * pairs];
        let crrow = &cr16[r * pairs..(r + 1) * pairs];
        let row = out[r * width * 2..(r + 1) * width * 2]
            .as_chunks_mut::<4>()
            .0;
        for (((px, yy), &b), &rr) in row.iter_mut().zip(yrow).zip(cbrow).zip(crrow) {
            *px = [hi(b), hi(yy[0]), hi(rr), hi(yy[1])];
        }
    }
    Ok(())
}

/// A 24-bit left-justified `i32` sample to float, full scale 2^23.
pub fn i24_to_f32(s: i32) -> f32 {
    (s >> 8) as f32 / 8_388_608.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndi::widen_uyvy8;

    #[test]
    fn narrowing_inverts_widening_for_every_code() {
        // Two rows of 256 pairs, every 8-bit code in each position.
        let width = 512;
        let height = 2;
        let mut src = vec![0u8; width * height * 2];
        for r in 0..height {
            for i in 0..width / 2 {
                let c = i as u8;
                let o = r * width * 2 + 4 * i;
                src[o] = c;
                src[o + 1] = c.wrapping_add(1);
                src[o + 2] = c.wrapping_add(2);
                src[o + 3] = c.wrapping_add(3 + r as u8);
            }
        }
        let mut planar = vec![0u8; (width * height + 2 * (width / 2) * height) * 2];
        widen_uyvy8(&src, width * 2, width, height, &mut planar).unwrap();
        let mut back = vec![0u8; width * height * 2];
        narrow_to_uyvy8(&planar, width, height, &mut back).unwrap();
        assert_eq!(back, src);
    }

    #[test]
    fn narrowing_maps_the_t_ndi_codes_and_drops_two_bits() {
        // Planar16 (Y'0, Y'1, Cb, Cr) = 940, 512, 64, 960 -> UYVY 16, 235, 240, 128.
        let v: [u16; 4] = [940, 512, 64, 960];
        let planar: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        let mut out = [0u8; 4];
        narrow_to_uyvy8(&planar, 2, 1, &mut out).unwrap();
        assert_eq!(out, [16, 235, 240, 128]);
        // A native 10-bit code keeps its top 8 bits.
        let v: [u16; 4] = [941, 514, 67, 963];
        let planar: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
        narrow_to_uyvy8(&planar, 2, 1, &mut out).unwrap();
        assert_eq!(out, [16, 235, 240, 128]);
    }

    #[test]
    fn narrowing_refuses_short_or_odd_buffers() {
        let mut out = [0u8; 8];
        assert!(narrow_to_uyvy8(&[0; 8], 3, 1, &mut out).is_err());
        assert!(narrow_to_uyvy8(&[0; 7], 2, 1, &mut out).is_err());
        assert!(narrow_to_uyvy8(&[0; 8], 2, 1, &mut [0u8; 3]).is_err());
    }

    #[test]
    fn i24_round_trips_through_f32() {
        for s in [
            0i32,
            1 << 8,
            -(1 << 8),
            8_388_607 << 8,
            -8_388_608 << 8,
            12345 << 8,
        ] {
            assert_eq!(crate::ndi::live::f32_to_i24(i24_to_f32(s)), s);
        }
    }

    /// A 1080p frame narrows well inside a frame period on any host that can
    /// run the video core (measured in release builds, developer evidence;
    /// a debug build only prints the time).
    #[test]
    fn narrowing_a_frame_is_fast() {
        let planar = vec![0x55u8; FRAME_BYTES];
        let mut out = vec![0u8; UYVY_BYTES];
        narrow_to_uyvy8(&planar, 1920, 1080, &mut out).unwrap();
        let t = std::time::Instant::now();
        for _ in 0..10 {
            narrow_to_uyvy8(&planar, 1920, 1080, &mut out).unwrap();
        }
        let per = t.elapsed() / 10;
        println!("narrow 1080p Planar16 -> UYVY: {per:?} per frame");
        if cfg!(not(debug_assertions)) {
            assert!(per < Duration::from_millis(8), "{per:?}");
        }
    }

    #[test]
    fn output_without_runtime_is_a_start_error() {
        match availability() {
            Availability::Unavailable(why) => {
                let e = NdiOutput::create(OutputOptions::default()).err().unwrap();
                assert!(e.to_string().contains("NDI unavailable"), "{e} / {why}");
            }
            Availability::Available { .. } => {
                // With the runtime a sender starts and stops cleanly, taking
                // a few black frames (no receiver needed).
                let mut out = NdiOutput::create(OutputOptions {
                    ndi_name: "noTele test".into(),
                    ..OutputOptions::default()
                })
                .unwrap();
                let video = vec![0u8; FRAME_BYTES];
                for _ in 0..5 {
                    let r = out
                        .present(
                            FrameBuf {
                                layout: PixelLayout::Planar16,
                                video: &video,
                                audio: &[],
                                anc: &[],
                            },
                            Duration::from_millis(10),
                        )
                        .unwrap();
                    assert!(!r.device_slipped);
                    std::thread::sleep(Duration::from_millis(17));
                }
                let s = out.finish(Duration::from_secs(5)).unwrap();
                assert_eq!(s.frames_presented, 5);
                assert_eq!(s.silence_frames, 5);
                println!("{s:?}");
            }
        }
    }
}
