//! The file output off the output thread (card M4-02 follow-up, audit A11,
//! D-041 b).
//!
//! [`FileSink::present`] runs on the real-time output thread. It copies the
//! tick's picture into one of [`ENCODE_SLOTS`] preallocated slots through
//! atomics and returns: no GStreamer call, no allocation, no wait. A
//! non-RT encoder thread (`notele-fenc`) takes the slots in order and hands
//! each picture to the [`FrameEncoder`] (the GStreamer file output), which
//! may allocate a buffer per frame and wait on its own queue there.
//!
//! When every slot is still full (the encoder is behind), the frame is
//! dropped: `present` reports `device_slipped` (counted as `device_slipped`
//! by the video core, SPEC §15 V4) and the file is one frame shorter; the
//! summary names the count. The output clock never waits for the file.
//!
//! In `Offline` mode the output loop is not real-time (SPEC §3.5) and every
//! frame must reach the file, so `present` encodes inline and waits.
//!
//! Video only: audio and ancillary data are not carried by file output
//! (SPEC §6.4) and the summary says so.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use notele_core::video::PixelLayout;
use notele_io::{FrameBuf, IoError, PresentReport, Tick};

use super::config::Mode;
use super::events::WordBuf;

/// Pictures the output thread can be ahead of the encoder (8 x 8.3 MB at
/// 1080p Planar16, about 133 ms at 59.94), on top of the encoder's own
/// queue.
pub const ENCODE_SLOTS: usize = 8;
/// How long the encoder thread lets one frame wait on the encoder's queue
/// before it counts the frame as lost and moves on. Off the RT path.
pub const ENCODE_WAIT: Duration = Duration::from_secs(2);
const IDLE: Duration = Duration::from_micros(200);

const FREE: u8 = 0;
const FILLED: u8 = 1;

/// What the encoder thread drives: one picture at a time, in order.
/// Implemented by the GStreamer file output (feature `file`); tests use
/// their own.
pub trait FrameEncoder: Send {
    /// Encodes one frame; may allocate and wait up to `wait`.
    fn encode(&mut self, frame: FrameBuf<'_>, wait: Duration) -> Result<(), IoError>;
    /// Ends the stream; returns the summary's notes.
    fn end(self: Box<Self>, timeout: Duration) -> Result<Vec<String>, IoError>;
}

#[cfg(feature = "file")]
impl FrameEncoder for notele_io::file::FileOutput {
    fn encode(&mut self, frame: FrameBuf<'_>, wait: Duration) -> Result<(), IoError> {
        notele_io::VideoOutput::present(self, frame, wait).map(|_| ())
    }

    fn end(self: Box<Self>, timeout: Duration) -> Result<Vec<String>, IoError> {
        let s = (*self).finish(timeout)?;
        Ok(vec![format!(
            "file {}: {} frames presented, {} muxed, {} in the file ({}), re-opened with {}",
            s.path.display(),
            s.frames_presented,
            s.frames_muxed,
            s.frames_in_file,
            s.codec.as_str(),
            s.reopened_with
        )])
    }
}

struct Slot {
    state: AtomicU8,
    picture: WordBuf,
}

struct Handoff {
    slots: Box<[Slot]>,
    stop: AtomicBool,
    /// The encoder failed; `present` reports every later tick as an error.
    failed: AtomicBool,
    encoded: AtomicU64,
    /// Frames the encoder's queue did not take within [`ENCODE_WAIT`].
    timed_out: AtomicU64,
    /// The failure, written once by the encoder thread, read by `finish`
    /// (never by the output thread).
    error: Mutex<Option<IoError>>,
}

/// The video core's file output (module docs).
pub struct FileSink {
    handoff: Arc<Handoff>,
    encoder: Option<JoinHandle<Box<dyn FrameEncoder>>>,
    /// Offline mode: encoded on the calling thread.
    inline: Option<Box<dyn FrameEncoder>>,
    picture_bytes: usize,
    write_seq: u64,
    pub(super) lead_frames: u32,
    presented: u64,
    dropped: u64,
}

impl FileSink {
    /// The GStreamer file output behind the encoder thread.
    #[cfg(feature = "file")]
    pub fn create(
        path: &std::path::Path,
        codec: notele_io::file::FileCodec,
        lead_frames: u32,
        mode: Mode,
    ) -> Result<FileSink, IoError> {
        let out = notele_io::file::FileOutput::create(path, codec)?;
        FileSink::with_encoder(
            Box::new(out),
            notele_io::file::FRAME_BYTES,
            lead_frames,
            mode,
        )
    }

    /// Any [`FrameEncoder`] taking Planar16 pictures of `picture_bytes`.
    /// Preallocates the slots and starts the encoder thread (RealTime).
    pub fn with_encoder(
        encoder: Box<dyn FrameEncoder>,
        picture_bytes: usize,
        lead_frames: u32,
        mode: Mode,
    ) -> Result<FileSink, IoError> {
        let inline_mode = mode == Mode::Offline;
        let slots = if inline_mode { 0 } else { ENCODE_SLOTS };
        let handoff = Arc::new(Handoff {
            slots: (0..slots)
                .map(|_| Slot {
                    state: AtomicU8::new(FREE),
                    picture: WordBuf::with_bytes(picture_bytes),
                })
                .collect(),
            stop: AtomicBool::new(false),
            failed: AtomicBool::new(false),
            encoded: AtomicU64::new(0),
            timed_out: AtomicU64::new(0),
            error: Mutex::new(None),
        });
        let (thread, inline) = if inline_mode {
            (None, Some(encoder))
        } else {
            let h = Arc::clone(&handoff);
            let t = std::thread::Builder::new()
                .name("notele-fenc".into())
                .spawn(move || encoder_loop(encoder, &h, picture_bytes))
                .map_err(|e| IoError::Device(format!("spawning the file encoder thread: {e}")))?;
            (Some(t), None)
        };
        Ok(FileSink {
            handoff,
            encoder: thread,
            inline,
            picture_bytes,
            write_seq: 0,
            lead_frames,
            presented: 0,
            dropped: 0,
        })
    }

    /// Frames handed to `present`.
    pub fn presented(&self) -> u64 {
        self.presented
    }

    /// Frames dropped because every slot was full, so far.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// RealTime: a copy into a free slot through atomics, or a counted
    /// drop. Never calls the encoder, never allocates, never waits.
    pub(super) fn present(
        &mut self,
        tick: Tick,
        frame: FrameBuf<'_>,
        timeout: Duration,
    ) -> Result<PresentReport, IoError> {
        if frame.layout != PixelLayout::Planar16 || frame.video.len() != self.picture_bytes {
            return Err(IoError::Device(format!(
                "file output takes Planar16 pictures of {} bytes, got {:?} of {}",
                self.picture_bytes,
                frame.layout,
                frame.video.len()
            )));
        }
        // Video only (SPEC §6.4): audio and ancillary data are not copied.
        if let Some(enc) = self.inline.as_mut() {
            let video_only = FrameBuf {
                layout: frame.layout,
                video: frame.video,
                audio: &[],
                anc: &[],
            };
            // Offline: no output clock, so the encoder may take its time.
            enc.encode(video_only, timeout.max(ENCODE_WAIT))?;
            self.presented += 1;
            return Ok(report(tick, 0, false));
        }
        if self.handoff.failed.load(Ordering::Acquire) {
            // The encoder's error is reported by `finish`; no message is
            // built here (no allocation on the output thread).
            return Err(IoError::Disconnected);
        }
        self.presented += 1;
        let n = self.handoff.slots.len().max(1);
        let slot = &self.handoff.slots[(self.write_seq % n as u64) as usize];
        if slot.state.load(Ordering::Acquire) != FREE {
            self.dropped += 1;
            return Ok(report(tick, n as u32, true));
        }
        slot.picture.store_bytes(frame.video);
        slot.state.store(FILLED, Ordering::Release);
        self.write_seq += 1;
        // Frames in the slots or in the encoder's hands: everything handed
        // over minus what the encoder has finished with (encoded or lost).
        let done = self.handoff.encoded.load(Ordering::Relaxed)
            + self.handoff.timed_out.load(Ordering::Relaxed);
        let queued = self.write_seq.saturating_sub(done);
        Ok(report(tick, queued.min(u64::from(u32::MAX)) as u32, false))
    }

    /// Lets the encoder drain every filled slot, ends the file and returns
    /// the summary's notes. Not on an RT thread.
    pub(super) fn finish(mut self, timeout: Duration) -> Result<Vec<String>, IoError> {
        let encoder = match (self.inline.take(), self.encoder.take()) {
            (Some(e), _) => e,
            (None, Some(t)) => {
                self.handoff.stop.store(true, Ordering::Release);
                t.join()
                    .map_err(|_| IoError::Device("the file encoder thread panicked".into()))?
            }
            (None, None) => return Err(IoError::Device("file output already finished".into())),
        };
        let failure = self.handoff.error.lock().map_or(None, |mut e| e.take());
        if let Some(e) = failure {
            return Err(e);
        }
        let mut notes = vec![
            "audio and ancillary data not carried by file output (SPEC §6.4)".to_owned(),
            format!(
                "file encoder off the output thread (D-041 b): {} frames presented, {} encoded, {} dropped (encoder behind, {} slots), {} lost to the encoder's queue (over {} ms)",
                self.presented,
                self.handoff.encoded.load(Ordering::Relaxed),
                self.dropped,
                self.handoff.slots.len(),
                self.handoff.timed_out.load(Ordering::Relaxed),
                ENCODE_WAIT.as_millis()
            ),
        ];
        notes.extend(encoder.end(timeout)?);
        Ok(notes)
    }
}

fn report(tick: Tick, queued: u32, slipped: bool) -> PresentReport {
    PresentReport {
        tick,
        device_queued: queued,
        device_slipped: slipped,
    }
}

/// The encoder thread: slots in order, one encode each, until `stop` and
/// every filled slot is done, or the encoder fails.
fn encoder_loop(
    mut encoder: Box<dyn FrameEncoder>,
    h: &Handoff,
    picture_bytes: usize,
) -> Box<dyn FrameEncoder> {
    let mut picture = vec![0u8; picture_bytes];
    let n = h.slots.len().max(1);
    let mut read = 0u64;
    loop {
        let slot = &h.slots[(read % n as u64) as usize];
        if slot.state.load(Ordering::Acquire) == FILLED {
            slot.picture.load_bytes(&mut picture);
            slot.state.store(FREE, Ordering::Release);
            read += 1;
            let frame = FrameBuf {
                layout: PixelLayout::Planar16,
                video: &picture,
                audio: &[],
                anc: &[],
            };
            match encoder.encode(frame, ENCODE_WAIT) {
                Ok(()) => {
                    h.encoded.fetch_add(1, Ordering::Relaxed);
                }
                Err(IoError::Timeout) => {
                    h.timed_out.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => {
                    if let Ok(mut slot) = h.error.lock() {
                        *slot = Some(e);
                    }
                    h.failed.store(true, Ordering::Release);
                    break;
                }
            }
        } else if h.stop.load(Ordering::Acquire) {
            // A slot filled before `stop` was set is visible now.
            if slot.state.load(Ordering::Acquire) == FILLED {
                continue;
            }
            break;
        } else {
            std::thread::sleep(IDLE);
        }
    }
    encoder
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::time::MonoNs;
    use std::sync::mpsc;
    use std::time::Instant;

    /// Records the first byte of every picture; blocks while `gate` is
    /// held, so a test can stall it like a slow encoder.
    struct Probe {
        seen: mpsc::Sender<u8>,
        gate: Arc<Mutex<()>>,
        fail_at: Option<u8>,
    }

    impl FrameEncoder for Probe {
        fn encode(&mut self, frame: FrameBuf<'_>, _wait: Duration) -> Result<(), IoError> {
            let _g = self.gate.lock().unwrap_or_else(|e| e.into_inner());
            let id = frame.video[0];
            if Some(id) == self.fail_at {
                return Err(IoError::Device("probe failure".into()));
            }
            assert!(frame.audio.is_empty() && frame.anc.is_empty());
            self.seen.send(id).ok();
            Ok(())
        }

        fn end(self: Box<Self>, _timeout: Duration) -> Result<Vec<String>, IoError> {
            Ok(vec!["probe ended".into()])
        }
    }

    const BYTES: usize = 64;

    fn tick(i: u64) -> Tick {
        Tick {
            index: i,
            at: MonoNs(i * 16_683_333),
        }
    }

    fn frame(id: u8, pic: &mut [u8; BYTES]) -> FrameBuf<'_> {
        pic.fill(id);
        FrameBuf {
            layout: PixelLayout::Planar16,
            video: &pic[..],
            audio: &[],
            anc: &[],
        }
    }

    #[test]
    fn a_stalled_encoder_never_stalls_present_frames_drop_and_count() {
        let (tx, rx) = mpsc::channel();
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap_or_else(|e| e.into_inner());
        let probe = Probe {
            seen: tx,
            gate: Arc::clone(&gate),
            fail_at: None,
        };
        let mut sink = FileSink::with_encoder(Box::new(probe), BYTES, 0, Mode::RealTime).unwrap();
        let mut pic = [0u8; BYTES];
        let total = ENCODE_SLOTS as u64 + 10;
        let mut slipped = 0;
        let t0 = Instant::now();
        for i in 0..total {
            let r = sink
                .present(tick(i), frame(i as u8, &mut pic), Duration::from_millis(16))
                .unwrap();
            slipped += u64::from(r.device_slipped);
        }
        let took = t0.elapsed();
        // The encoder holds one frame while blocked, so the slots hold
        // ENCODE_SLOTS more: at least the rest are dropped, none waits.
        assert!(slipped >= total - ENCODE_SLOTS as u64 - 1, "{slipped}");
        assert_eq!(sink.dropped(), slipped);
        assert_eq!(sink.presented(), total);
        assert!(took < Duration::from_secs(1), "present waited: {took:?}");
        drop(held);
        let notes = sink.finish(Duration::from_secs(5)).unwrap();
        let got: Vec<u8> = rx.try_iter().collect();
        assert_eq!(
            got.len() as u64,
            total - slipped,
            "every kept frame encoded"
        );
        assert!(got.windows(2).all(|w| w[0] < w[1]), "in order: {got:?}");
        assert_eq!(got[0], 0);
        assert!(
            notes
                .iter()
                .any(|n| n.contains(&format!("{slipped} dropped (encoder behind"))),
            "{notes:?}"
        );
        assert!(notes.iter().any(|n| n == "probe ended"));
    }

    #[test]
    fn a_keeping_up_encoder_gets_every_frame() {
        let (tx, rx) = mpsc::channel();
        let probe = Probe {
            seen: tx,
            gate: Arc::new(Mutex::new(())),
            fail_at: None,
        };
        let mut sink = FileSink::with_encoder(Box::new(probe), BYTES, 0, Mode::RealTime).unwrap();
        let mut pic = [0u8; BYTES];
        for i in 0..40u64 {
            // Paced well inside the encoder's speed.
            std::thread::sleep(Duration::from_millis(2));
            sink.present(tick(i), frame(i as u8, &mut pic), Duration::ZERO)
                .unwrap();
        }
        assert_eq!(sink.dropped(), 0);
        sink.finish(Duration::from_secs(5)).unwrap();
        let got: Vec<u8> = rx.try_iter().collect();
        assert_eq!(got, (0..40u8).collect::<Vec<_>>());
    }

    #[test]
    fn an_encoder_failure_reaches_present_and_finish() {
        let (tx, _rx) = mpsc::channel();
        let probe = Probe {
            seen: tx,
            gate: Arc::new(Mutex::new(())),
            fail_at: Some(3),
        };
        let mut sink = FileSink::with_encoder(Box::new(probe), BYTES, 0, Mode::RealTime).unwrap();
        let mut pic = [0u8; BYTES];
        let mut errors = 0;
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut i = 0u64;
        while errors == 0 && Instant::now() < deadline {
            if sink
                .present(tick(i), frame(i as u8, &mut pic), Duration::ZERO)
                .is_err()
            {
                errors += 1;
            }
            i += 1;
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(errors, 1, "the failure surfaces on present");
        let e = sink.finish(Duration::from_secs(1)).unwrap_err();
        assert!(e.to_string().contains("probe failure"), "{e}");
    }

    /// Times out on every odd frame, like an encoder queue that stays full
    /// past `ENCODE_WAIT`.
    struct TimesOut {
        calls: u64,
    }

    impl FrameEncoder for TimesOut {
        fn encode(&mut self, _frame: FrameBuf<'_>, _wait: Duration) -> Result<(), IoError> {
            self.calls += 1;
            if self.calls.is_multiple_of(2) {
                Err(IoError::Timeout)
            } else {
                Ok(())
            }
        }

        fn end(self: Box<Self>, _timeout: Duration) -> Result<Vec<String>, IoError> {
            Ok(Vec::new())
        }
    }

    #[test]
    fn frames_lost_to_the_encoder_queue_are_counted_and_do_not_stick_in_the_queue() {
        let enc = Box::new(TimesOut { calls: 0 });
        let mut sink = FileSink::with_encoder(enc, BYTES, 0, Mode::RealTime).unwrap();
        let mut pic = [0u8; BYTES];
        let mut last = 0;
        for i in 0..20u64 {
            let r = sink
                .present(tick(i), frame(i as u8, &mut pic), Duration::ZERO)
                .unwrap();
            assert!(!r.device_slipped);
            // Let the encoder finish this frame before the next.
            let t = Instant::now();
            while sink.handoff.encoded.load(Ordering::Relaxed)
                + sink.handoff.timed_out.load(Ordering::Relaxed)
                < i + 1
            {
                assert!(t.elapsed() < Duration::from_secs(5));
                std::thread::sleep(Duration::from_micros(100));
            }
            last = r.device_queued;
        }
        // Counting only the encoded frames, the queue would read 10 here.
        let r = sink
            .present(tick(20), frame(20, &mut pic), Duration::ZERO)
            .unwrap();
        assert!(
            r.device_queued <= 1,
            "queued {} (previous {last})",
            r.device_queued
        );
        let notes = sink.finish(Duration::from_secs(5)).unwrap();
        assert!(
            notes
                .iter()
                .any(|n| n.contains("21 frames presented, 11 encoded, 0 dropped")
                    && n.contains(", 10 lost to the encoder's queue")),
            "{notes:?}"
        );
    }

    #[test]
    fn offline_encodes_inline_and_never_drops() {
        let (tx, rx) = mpsc::channel();
        let probe = Probe {
            seen: tx,
            gate: Arc::new(Mutex::new(())),
            fail_at: None,
        };
        let mut sink = FileSink::with_encoder(Box::new(probe), BYTES, 0, Mode::Offline).unwrap();
        let mut pic = [0u8; BYTES];
        for i in 0..30u64 {
            let r = sink
                .present(tick(i), frame(i as u8, &mut pic), Duration::ZERO)
                .unwrap();
            assert!(!r.device_slipped);
        }
        // Inline: every frame is already encoded when present returns.
        assert_eq!(rx.try_iter().count(), 30);
        sink.finish(Duration::from_secs(1)).unwrap();
    }

    #[test]
    fn wrong_pictures_are_refused() {
        let (tx, _rx) = mpsc::channel();
        let probe = Probe {
            seen: tx,
            gate: Arc::new(Mutex::new(())),
            fail_at: None,
        };
        let mut sink = FileSink::with_encoder(Box::new(probe), BYTES, 0, Mode::RealTime).unwrap();
        let short = [0u8; 8];
        let f = FrameBuf {
            layout: PixelLayout::Planar16,
            video: &short,
            audio: &[],
            anc: &[],
        };
        assert!(matches!(
            sink.present(tick(0), f, Duration::ZERO),
            Err(IoError::Device(_))
        ));
        let mut pic = [0u8; BYTES];
        let mut f = frame(1, &mut pic);
        f.layout = PixelLayout::V210;
        assert!(sink.present(tick(0), f, Duration::ZERO).is_err());
        sink.finish(Duration::from_secs(1)).unwrap();
    }
}
