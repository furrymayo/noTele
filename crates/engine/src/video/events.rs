//! Bounded lock-free queues from the real-time threads to the logger
//! (SPEC §3.4: no locks, no allocation, no I/O on an RT thread), the
//! per-frame record every tick produces (SPEC §15: numbers, not "looks
//! right"), and the small atomic table the mix thread leaves its notes in.
//!
//! [`EventQueue`] is single-producer single-consumer with a fixed capacity:
//! `push` never waits; when the consumer is behind the record is dropped and
//! counted. The producer writes the record's words (Relaxed) and then
//! publishes the tail (Release); the consumer reads the tail with Acquire,
//! the words, and then frees the slot by publishing the head (Release),
//! which the producer reads with Acquire before overwriting. No `unsafe`.

use std::sync::atomic::{AtomicU64, Ordering};

/// A bounded SPSC queue of `[u64; W]` records.
pub struct EventQueue<const W: usize> {
    words: Box<[AtomicU64]>,
    mask: u64,
    head: AtomicU64,
    tail: AtomicU64,
    dropped: AtomicU64,
}

impl<const W: usize> EventQueue<W> {
    /// `capacity` is rounded up to a power of two (at least 1).
    pub fn new(capacity: usize) -> EventQueue<W> {
        let cap = capacity.max(1).next_power_of_two();
        let words = (0..cap * W).map(|_| AtomicU64::new(0)).collect();
        EventQueue {
            words,
            mask: cap as u64 - 1,
            head: AtomicU64::new(0),
            tail: AtomicU64::new(0),
            dropped: AtomicU64::new(0),
        }
    }

    pub fn capacity(&self) -> usize {
        (self.mask + 1) as usize
    }

    /// Producer side. `false` = full: the record is dropped and counted.
    pub fn push(&self, rec: [u64; W]) -> bool {
        let tail = self.tail.load(Ordering::Relaxed);
        let head = self.head.load(Ordering::Acquire);
        if tail.wrapping_sub(head) > self.mask {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            return false;
        }
        let base = (tail & self.mask) as usize * W;
        for (slot, w) in self.words[base..base + W].iter().zip(rec) {
            slot.store(w, Ordering::Relaxed);
        }
        self.tail.store(tail.wrapping_add(1), Ordering::Release);
        true
    }

    /// Consumer side.
    pub fn pop(&self) -> Option<[u64; W]> {
        let head = self.head.load(Ordering::Relaxed);
        let tail = self.tail.load(Ordering::Acquire);
        if head == tail {
            return None;
        }
        let base = (head & self.mask) as usize * W;
        let mut rec = [0u64; W];
        for (w, slot) in rec.iter_mut().zip(&self.words[base..base + W]) {
            *w = slot.load(Ordering::Relaxed);
        }
        self.head.store(head.wrapping_add(1), Ordering::Release);
        Some(rec)
    }

    /// Records in the queue right now (approximate while both sides run).
    pub fn len(&self) -> usize {
        self.tail
            .load(Ordering::Acquire)
            .wrapping_sub(self.head.load(Ordering::Acquire)) as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Records refused because the queue was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// A byte or sample buffer shared between two threads through atomics: the
/// producer stores every word (Relaxed) and then publishes a flag with
/// Release; the consumer sees the flag with Acquire and loads the words. No
/// `unsafe`, no lock, no allocation after construction. The output buffers
/// between the mix and output threads and the check sink's copies are
/// `WordBuf`s.
pub struct WordBuf {
    words: Box<[AtomicU64]>,
}

impl WordBuf {
    /// Room for `bytes` bytes (rounded up to whole words).
    pub fn with_bytes(bytes: usize) -> WordBuf {
        WordBuf {
            words: (0..bytes.div_ceil(8)).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    /// Room for `n` `i32` samples (one per word).
    pub fn with_samples(n: usize) -> WordBuf {
        WordBuf {
            words: (0..n).map(|_| AtomicU64::new(0)).collect(),
        }
    }

    pub fn words(&self) -> usize {
        self.words.len()
    }

    /// Stores `src` as little-endian words; bytes past the capacity are
    /// not stored (the caller sized the buffer).
    pub fn store_bytes(&self, src: &[u8]) {
        let (chunks, tail) = src.as_chunks::<8>();
        for (w, c) in self.words.iter().zip(chunks) {
            w.store(u64::from_le_bytes(*c), Ordering::Relaxed);
        }
        if !tail.is_empty()
            && let Some(w) = self.words.get(chunks.len())
        {
            let mut b = [0u8; 8];
            b[..tail.len()].copy_from_slice(tail);
            w.store(u64::from_le_bytes(b), Ordering::Relaxed);
        }
    }

    /// Loads `dst.len()` bytes.
    pub fn load_bytes(&self, dst: &mut [u8]) {
        let (chunks, tail) = dst.as_chunks_mut::<8>();
        for (c, w) in chunks.iter_mut().zip(self.words.iter()) {
            *c = w.load(Ordering::Relaxed).to_le_bytes();
        }
        if !tail.is_empty()
            && let Some(w) = self.words.get(chunks.len())
        {
            let b = w.load(Ordering::Relaxed).to_le_bytes();
            tail.copy_from_slice(&b[..tail.len()]);
        }
    }

    /// Stores `src` one sample per word; returns how many fit.
    pub fn store_samples(&self, src: &[i32]) -> usize {
        let n = src.len().min(self.words.len());
        for (w, s) in self.words.iter().zip(&src[..n]) {
            w.store(u64::from(*s as u32), Ordering::Relaxed);
        }
        n
    }

    /// Loads `dst.len()` samples.
    pub fn load_samples(&self, dst: &mut [i32]) {
        for (s, w) in dst.iter_mut().zip(self.words.iter()) {
            *s = w.load(Ordering::Relaxed) as u32 as i32;
        }
    }
}

/// Words in a [`FrameRecord`].
pub const FRAME_RECORD_WORDS: usize = 12;
/// Words in a log line: a code and three arguments.
pub const LOG_RECORD_WORDS: usize = 4;

/// The per-frame record queue.
pub type FrameQueue = EventQueue<FRAME_RECORD_WORDS>;
/// The RT log-line queue (code + 3 args, formatted by the logger thread).
pub type LogQueue = EventQueue<LOG_RECORD_WORDS>;

/// `layer_result` codes of a [`FrameRecord`].
pub mod layer_result {
    pub const USED: u64 = 0;
    pub const NONE_CONFIGURED: u64 = 1;
    pub const NOT_YET: u64 = 2;
    pub const BUSY: u64 = 3;
    pub const TORN: u64 = 4;
    pub const LATE: u64 = 5;
    pub const OTHER_RUN: u64 = 6;
    pub const OVERWRITTEN: u64 = 7;
    pub const CORRUPT: u64 = 8;
    pub const MIX_DISABLED: u64 = 9;
    pub const INPUT_NOT_VALID: u64 = 10;
    /// The mixer never noted this frame: the mix was late at the tick or
    /// the frame was skipped, and the clean frame from the delay line went
    /// out (flag `MIX_LATE`). Never "used".
    pub const NOT_MIXED: u64 = 11;
    /// Number of codes (`0..COUNT`), the length of the summary histogram.
    pub const COUNT: usize = 12;

    /// Codes that count as a missed layer while mixing is enabled and a
    /// source is configured (counter 6).
    pub fn is_miss(code: u64) -> bool {
        (NOT_YET..=CORRUPT).contains(&code)
    }

    pub fn name(code: u64) -> &'static str {
        match code {
            USED => "used",
            NONE_CONFIGURED => "none-configured",
            NOT_YET => "not-yet",
            BUSY => "busy",
            TORN => "torn",
            LATE => "late",
            OTHER_RUN => "other-run",
            OVERWRITTEN => "overwritten",
            CORRUPT => "corrupt",
            MIX_DISABLED => "mix-disabled",
            INPUT_NOT_VALID => "input-not-valid",
            NOT_MIXED => "not-mixed",
            _ => "unknown",
        }
    }
}

/// `flags` bits of a [`FrameRecord`].
///
/// `MIX_LATE` and `PRESENT_LATE` are verdicts against the output clock and
/// exist only in RealTime mode. Offline mode has no output clock (SPEC
/// §3.5): it never sets either bit and never bumps the matching counters;
/// its `tick_actual` and `present_end` are informational, so an Offline
/// run's `(frame, layer_result, flags, signal)` is deterministic.
pub mod flags {
    /// Mix late at the tick: the frame went out clean from the delay line
    /// (RealTime only).
    pub const MIX_LATE: u64 = 1;
    /// The frame was not in the ring: black went out.
    pub const RING_MISS: u64 = 1 << 1;
    /// Black presented for a non-valid input (no signal, wrong format).
    pub const INPUT_BLACK: u64 = 1 << 2;
    /// The sink's `present` returned an error.
    pub const OUTPUT_ERROR: u64 = 1 << 3;
    /// `present_end > tick_ideal + T` (RealTime only).
    pub const PRESENT_LATE: u64 = 1 << 4;
    /// The picture that went out came from an 8-bit source, widened
    /// `c10 = c8 * 4` (the ring's `source_bit_depth` was 8; SPEC §6.1,
    /// D-017, D-039).
    pub const SOURCE_8BIT: u64 = 1 << 5;
}

/// `signal` codes of a [`FrameRecord`].
pub mod signal {
    pub const VALID: u64 = 0;
    pub const NO_SIGNAL: u64 = 1;
    pub const WRONG_FORMAT: u64 = 2;
    /// The frame was never captured (not in the ring).
    pub const MISSING: u64 = 3;

    pub fn name(code: u64) -> &'static str {
        match code {
            VALID => "valid",
            NO_SIGNAL => "no-signal",
            WRONG_FORMAT => "wrong-format",
            MISSING => "missing",
            _ => "unknown",
        }
    }
}

/// One output tick's record (SPEC §15). Times are `MonoNs` values; `0` =
/// not recorded. Pushed by the output thread after `present` returns.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameRecord {
    /// Input frame presented at this tick (`tick - D`).
    pub frame: u64,
    /// Output tick index.
    pub tick: u64,
    pub captured_at: u64,
    pub layer_deadline: u64,
    /// See [`layer_result`].
    pub layer_result: u64,
    pub mix_start: u64,
    pub mix_end: u64,
    pub tick_ideal: u64,
    /// When the output thread woke for the tick.
    pub tick_actual: u64,
    pub present_end: u64,
    /// See [`flags`].
    pub flags: u64,
    /// See [`signal`].
    pub signal: u64,
}

impl FrameRecord {
    pub const CSV_HEADER: &'static str = "frame,tick,captured_at,layer_deadline,layer_result,mix_start,mix_end,tick_ideal,tick_actual,present_end,flags,signal";

    pub fn to_words(&self) -> [u64; FRAME_RECORD_WORDS] {
        [
            self.frame,
            self.tick,
            self.captured_at,
            self.layer_deadline,
            self.layer_result,
            self.mix_start,
            self.mix_end,
            self.tick_ideal,
            self.tick_actual,
            self.present_end,
            self.flags,
            self.signal,
        ]
    }

    pub fn from_words(w: &[u64; FRAME_RECORD_WORDS]) -> FrameRecord {
        FrameRecord {
            frame: w[0],
            tick: w[1],
            captured_at: w[2],
            layer_deadline: w[3],
            layer_result: w[4],
            mix_start: w[5],
            mix_end: w[6],
            tick_ideal: w[7],
            tick_actual: w[8],
            present_end: w[9],
            flags: w[10],
            signal: w[11],
        }
    }

    /// One `frames.csv` line (no newline), columns as [`Self::CSV_HEADER`].
    pub fn csv_line(&self) -> String {
        let w = self.to_words();
        let cols: Vec<String> = w.iter().map(u64::to_string).collect();
        cols.join(",")
    }
}

/// What the mix thread recorded for one frame, read by the output thread at
/// the frame's tick. All words atomic; `frame + 1` is written last (Release)
/// and checked first (Acquire), so a stale slot is detected.
#[derive(Debug, Default)]
pub struct MixNote {
    frame_plus_1: AtomicU64,
    captured_at: AtomicU64,
    layer_result: AtomicU64,
    mix_start: AtomicU64,
    mix_end: AtomicU64,
    signal: AtomicU64,
}

/// The values of one note.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MixNoteValues {
    pub frame: u64,
    pub captured_at: u64,
    pub layer_result: u64,
    pub mix_start: u64,
    pub mix_end: u64,
    pub signal: u64,
}

/// Slots in a [`MixTable`].
pub const MIX_TABLE_SLOTS: usize = 8;

/// The per-frame note table, indexed `frame % 8`.
#[derive(Debug, Default)]
pub struct MixTable {
    slots: [MixNote; MIX_TABLE_SLOTS],
}

impl MixTable {
    pub fn new() -> MixTable {
        MixTable::default()
    }

    /// Mix thread: stores a note for `v.frame`.
    pub fn store(&self, v: &MixNoteValues) {
        let s = &self.slots[(v.frame % MIX_TABLE_SLOTS as u64) as usize];
        // Invalidate first so a reader racing with the write sees "stale".
        s.frame_plus_1.store(0, Ordering::Release);
        s.captured_at.store(v.captured_at, Ordering::Relaxed);
        s.layer_result.store(v.layer_result, Ordering::Relaxed);
        s.mix_start.store(v.mix_start, Ordering::Relaxed);
        s.mix_end.store(v.mix_end, Ordering::Relaxed);
        s.signal.store(v.signal, Ordering::Relaxed);
        s.frame_plus_1.store(v.frame + 1, Ordering::Release);
    }

    /// Output thread: the note for `frame`, if the mix thread left one and
    /// it has not been overwritten by a later frame.
    pub fn load(&self, frame: u64) -> Option<MixNoteValues> {
        let s = &self.slots[(frame % MIX_TABLE_SLOTS as u64) as usize];
        if s.frame_plus_1.load(Ordering::Acquire) != frame + 1 {
            return None;
        }
        let v = MixNoteValues {
            frame,
            captured_at: s.captured_at.load(Ordering::Relaxed),
            layer_result: s.layer_result.load(Ordering::Relaxed),
            mix_start: s.mix_start.load(Ordering::Relaxed),
            mix_end: s.mix_end.load(Ordering::Relaxed),
            signal: s.signal.load(Ordering::Relaxed),
        };
        // Re-check: a store for another frame in between makes this stale.
        (s.frame_plus_1.load(Ordering::Acquire) == frame + 1).then_some(v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn capacity_rounds_up_and_full_is_counted() {
        let q: EventQueue<2> = EventQueue::new(5);
        assert_eq!(q.capacity(), 8);
        assert!(q.is_empty());
        for i in 0..8u64 {
            assert!(q.push([i, i * 2]));
        }
        assert_eq!(q.len(), 8);
        assert!(!q.push([99, 99]));
        assert!(!q.push([98, 98]));
        assert_eq!(q.dropped(), 2);
        for i in 0..8u64 {
            assert_eq!(q.pop(), Some([i, i * 2]));
        }
        assert_eq!(q.pop(), None);
        // After draining, pushes work again and the index wraps.
        assert!(q.push([7, 7]));
        assert_eq!(q.pop(), Some([7, 7]));
        let one: EventQueue<1> = EventQueue::new(0);
        assert_eq!(one.capacity(), 1);
    }

    #[test]
    fn spsc_stress_keeps_the_sequence() {
        const N: u64 = 1_000_000;
        let q: Arc<EventQueue<3>> = Arc::new(EventQueue::new(1024));
        let producer = {
            let q = Arc::clone(&q);
            std::thread::spawn(move || {
                let mut pushed = 0u64;
                let mut i = 0u64;
                while i < N {
                    if q.push([i, i.wrapping_mul(0x9E37_79B9), !i]) {
                        pushed += 1;
                    }
                    i += 1;
                    // Stall the producer now and then so the consumer
                    // sees an empty queue too.
                    if i.is_multiple_of(100_003) {
                        std::thread::sleep(std::time::Duration::from_micros(200));
                    }
                }
                pushed
            })
        };
        let consumer = {
            let q = Arc::clone(&q);
            std::thread::spawn(move || {
                let mut last: Option<u64> = None;
                let mut got = 0u64;
                let mut idle = 0u32;
                loop {
                    match q.pop() {
                        Some([i, a, b]) => {
                            assert_eq!(a, i.wrapping_mul(0x9E37_79B9));
                            assert_eq!(b, !i);
                            if let Some(l) = last {
                                assert!(i > l, "out of order: {i} after {l}");
                            }
                            last = Some(i);
                            got += 1;
                            idle = 0;
                            // Stall the consumer now and then so the queue
                            // fills and drops are exercised.
                            if got.is_multiple_of(250_007) {
                                std::thread::sleep(std::time::Duration::from_millis(2));
                            }
                        }
                        None => {
                            idle += 1;
                            if idle > 20_000 {
                                break;
                            }
                            std::thread::yield_now();
                        }
                    }
                }
                (got, last)
            })
        };
        let pushed = producer.join().unwrap();
        // Drain whatever is left after the producer is done.
        let (got, last) = consumer.join().unwrap();
        let mut rest = 0;
        while q.pop().is_some() {
            rest += 1;
        }
        assert_eq!(
            pushed + q.dropped(),
            N,
            "every record is delivered or counted"
        );
        assert_eq!(
            got + rest,
            pushed,
            "every pushed record is popped exactly once"
        );
        assert!(last.is_some());
        assert!(
            q.dropped() > 0,
            "the consumer stall should have filled the queue"
        );
    }

    #[test]
    fn word_buf_round_trips_bytes_and_samples() {
        let b = WordBuf::with_bytes(13);
        assert_eq!(b.words(), 2);
        let src: Vec<u8> = (1..=13).collect();
        b.store_bytes(&src);
        let mut out = vec![0u8; 13];
        b.load_bytes(&mut out);
        assert_eq!(out, src);
        // A shorter load reads a prefix; a longer store is clipped.
        let mut short = vec![0u8; 5];
        b.load_bytes(&mut short);
        assert_eq!(short, &src[..5]);
        b.store_bytes(&[9u8; 40]);
        b.load_bytes(&mut out);
        assert_eq!(out, vec![9u8; 13]);
        let s = WordBuf::with_samples(3);
        assert_eq!(s.store_samples(&[-1, i32::MIN, 7, 8]), 3);
        let mut got = [0i32; 3];
        s.load_samples(&mut got);
        assert_eq!(got, [-1, i32::MIN, 7]);
    }

    #[test]
    fn frame_record_words_round_trip() {
        let r = FrameRecord {
            frame: 1,
            tick: 4,
            captured_at: 1000,
            layer_deadline: 21_000,
            layer_result: layer_result::LATE,
            mix_start: 1500,
            mix_end: 1900,
            tick_ideal: 50_000,
            tick_actual: 50_030,
            present_end: 50_200,
            flags: flags::MIX_LATE | flags::PRESENT_LATE,
            signal: signal::VALID,
        };
        let w = r.to_words();
        assert_eq!(w.len(), FRAME_RECORD_WORDS);
        assert_eq!(FrameRecord::from_words(&w), r);
        assert_eq!(
            FrameRecord::CSV_HEADER.split(',').count(),
            FRAME_RECORD_WORDS
        );
        assert_eq!(
            r.csv_line(),
            "1,4,1000,21000,5,1500,1900,50000,50030,50200,17,0"
        );
        let q: FrameQueue = EventQueue::new(4);
        assert!(q.push(r.to_words()));
        assert_eq!(q.pop().map(|w| FrameRecord::from_words(&w)), Some(r));
        assert!(layer_result::is_miss(layer_result::BUSY));
        assert!(!layer_result::is_miss(layer_result::USED));
        assert!(!layer_result::is_miss(layer_result::MIX_DISABLED));
        // Not mixed is not a layer miss (the mixer never judged the layer)
        // and never "used"; it is the last code and the histogram holds it.
        assert!(!layer_result::is_miss(layer_result::NOT_MIXED));
        assert_ne!(layer_result::NOT_MIXED, layer_result::USED);
        assert_eq!(layer_result::name(layer_result::NOT_MIXED), "not-mixed");
        assert_eq!(layer_result::COUNT as u64, layer_result::NOT_MIXED + 1);
        assert_eq!(layer_result::name(layer_result::COUNT as u64), "unknown");
        assert_eq!(layer_result::name(layer_result::TORN), "torn");
        assert_eq!(signal::name(signal::MISSING), "missing");
    }

    #[test]
    fn mix_table_slots_by_frame() {
        let t = MixTable::new();
        assert_eq!(t.load(0), None);
        for f in 0..20u64 {
            t.store(&MixNoteValues {
                frame: f,
                captured_at: f * 10,
                layer_result: layer_result::USED,
                mix_start: f * 10 + 1,
                mix_end: f * 10 + 2,
                signal: signal::VALID,
            });
        }
        // The last 8 frames are present; earlier ones were overwritten.
        for f in 12..20u64 {
            let v = t.load(f).unwrap();
            assert_eq!(v.captured_at, f * 10);
            assert_eq!(v.mix_end, f * 10 + 2);
        }
        assert_eq!(t.load(11), None);
        assert_eq!(t.load(3), None);
    }
}
