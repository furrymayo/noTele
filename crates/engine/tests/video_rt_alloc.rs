//! The allocation-counting test (DESIGN §10.4; SPEC §3.4 "no allocation on
//! real-time threads"). A test-only counting allocator wraps `System` and
//! counts every allocation and deallocation made on a thread that called
//! `video::rt::mark_current_thread_rt()`; a full RealTime run with the test
//! render, audio, ancillary data, the check sink and a control client must
//! leave both counts at zero. A negative control proves the counter moves.
//!
//! This file is the second `unsafe` exception of the workspace (the first is
//! `notele_ipc::sys`, D-033): test code only, delegating to `System`.
#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use notele_engine::video::rt::is_rt_thread;

static RT_ALLOCS: AtomicU64 = AtomicU64::new(0);
static RT_DEALLOCS: AtomicU64 = AtomicU64::new(0);

/// Test-only counting allocator; delegates to `System`. `is_rt_thread` is a
/// thread-local read with no allocation, so it is safe to call here.
struct Counting;

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if is_rt_thread() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: the same contract as the caller's; `System` is the real
        // allocator.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if is_rt_thread() {
            RT_DEALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `ptr` came from `System.alloc` with this layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if is_rt_thread() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: as `alloc`.
        unsafe { System.alloc_zeroed(layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if is_rt_thread() {
            RT_ALLOCS.fetch_add(1, Ordering::Relaxed);
        }
        // SAFETY: `ptr` came from `System` with `layout`; `new_size` is the
        // caller's.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// The two tests share the counters: one at a time.
static SERIAL: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod video {
    use super::{RT_ALLOCS, RT_DEALLOCS, SERIAL};
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use notele_core::geometry::ImageSize;
    use notele_core::video::PixelLayout;
    use notele_engine::video::config::{Config, LayerSource, OutputKind};
    use notele_engine::video::control::{self, command, result};
    use notele_engine::video::core::{VideoCore, counter, io_from_config};
    use notele_engine::video::rt::{mark_current_thread_rt, rt_threads_marked};
    use notele_ipc::msg::Msg;
    use notele_ipc::{Conn, MsgKind};

    fn prefix(test: &str) -> String {
        let mut h = DefaultHasher::new();
        test.hash(&mut h);
        format!(
            "a{:04}{:03}",
            h.finish() % 10_000,
            std::process::id() % 1000
        )
    }

    fn counts() -> (u64, u64) {
        (
            RT_ALLOCS.load(Ordering::SeqCst),
            RT_DEALLOCS.load(Ordering::SeqCst),
        )
    }

    fn request(conn: &mut Conn, id: u32, cmd: u8) -> control::Reply {
        conn.send(
            MsgKind::VCORE_REQUEST,
            &control::encode_request(id, cmd, None),
        )
        .unwrap();
        let t = Instant::now();
        let mut msgs: Vec<Msg> = Vec::new();
        loop {
            conn.flush().unwrap();
            msgs.clear();
            conn.recv(&mut msgs).unwrap();
            if let Some(m) = msgs.iter().find(|m| m.kind == MsgKind::VCORE_REPLY) {
                let r = control::decode_reply(&m.payload).unwrap();
                assert_eq!(r.request_id, id);
                return r;
            }
            assert!(t.elapsed() < Duration::from_secs(3), "no reply to {id}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn rt_threads_do_not_allocate() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let name = "rt_threads_do_not_allocate";
        let mut cfg = Config {
            shm_prefix: prefix(name),
            frames: 300,
            ..Config::default()
        };
        cfg.input.layout = PixelLayout::Planar16;
        cfg.input.raster = ImageSize {
            width: 384,
            height: 288,
        };
        cfg.input.audio_channels = 16;
        cfg.input.anc = true;
        cfg.output.kind = OutputKind::Check;
        cfg.layers.source = LayerSource::Test;
        cfg.test_render.late_every = 5;
        cfg.test_render.die_at_frame = Some(200);
        let sock =
            std::env::temp_dir().join(format!("{}-{}.sock", prefix(name), std::process::id()));
        cfg.control.socket = Some(sock.clone());
        cfg.validate("alloc").unwrap();
        let io = io_from_config(&cfg).unwrap();
        let marked_before = rt_threads_marked();
        let before = counts();
        let core = VideoCore::start(&cfg, io).unwrap();
        let client = std::thread::spawn(move || {
            let t = Instant::now();
            let mut c = loop {
                match Conn::connect(&sock) {
                    Ok(c) => break c,
                    Err(e) => {
                        assert!(t.elapsed() < Duration::from_secs(5), "{e}");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
            };
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(request(&mut c, 1, command::STATUS).result, result::OK);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(request(&mut c, 2, command::MIX_DISABLE).result, result::OK);
            std::thread::sleep(Duration::from_millis(500));
            assert_eq!(request(&mut c, 3, command::MIX_ENABLE).result, result::OK);
            std::thread::sleep(Duration::from_millis(300));
            assert_eq!(request(&mut c, 4, command::STATUS).result, result::OK);
        });
        let s = core.wait().unwrap();
        client.join().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        assert!(rt_threads_marked() >= marked_before + 3);
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 300, "{}", s.text());
        let c = s.check.as_ref().unwrap();
        assert_eq!(c.frames_bad, 0, "{c}");
        assert_eq!(
            after.0 - before.0,
            0,
            "allocations on real-time threads (SPEC §3.4)"
        );
        assert_eq!(
            after.1 - before.1,
            0,
            "deallocations on real-time threads (SPEC §3.4)"
        );
    }

    /// Negative control: the counter moves when an RT thread allocates, so
    /// the zero above means something.
    #[test]
    fn counting_allocator_sees_rt_allocations() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let before = counts();
        std::thread::spawn(|| {
            mark_current_thread_rt();
            let v: Vec<u8> = vec![7u8; 4096];
            let mut w = v.clone();
            w.push(1);
            assert_eq!(w.len(), 4097);
        })
        .join()
        .unwrap();
        let after = counts();
        assert!(after.0 > before.0, "allocations counted: {after:?}");
        assert!(after.1 > before.1, "deallocations counted: {after:?}");
    }

    fn small(name: &str, frames: u64) -> Config {
        let mut cfg = Config {
            shm_prefix: prefix(name),
            frames,
            ..Config::default()
        };
        cfg.input.layout = PixelLayout::Planar16;
        cfg.input.raster = ImageSize {
            width: 384,
            height: 288,
        };
        cfg.input.audio_channels = 16;
        cfg.input.anc = true;
        cfg
    }

    fn assert_no_rt_allocations(before: (u64, u64), after: (u64, u64)) {
        assert_eq!(
            after.0 - before.0,
            0,
            "allocations on real-time threads (SPEC §3.4)"
        );
        assert_eq!(
            after.1 - before.1,
            0,
            "deallocations on real-time threads (SPEC §3.4)"
        );
    }

    /// Audit A11: the input fault paths. The simulator with ancillary data
    /// and 16 audio channels goes through no signal, wrong format and
    /// timeouts and recovers each time; the checked output stays correct
    /// and no RT thread allocates or frees (on main 5a372cb this run
    /// counted 4 allocations and 4 deallocations: the packet payloads were
    /// freed on the fault and reallocated on recovery).
    #[test]
    fn rt_threads_do_not_allocate_across_input_faults() {
        use notele_io::sim::FaultScript;

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut cfg = small("rt_threads_do_not_allocate_across_input_faults", 240);
        cfg.output.kind = OutputKind::Check;
        cfg.layers.source = LayerSource::Test;
        cfg.input.faults = Some(FaultScript {
            no_signal: vec![(30, 40), (150, 152)],
            wrong_format: vec![(60, 70)],
            timeout: vec![(90, 95)],
            end_at: None,
        });
        cfg.validate("alloc").unwrap();
        let io = notele_engine::video::core::io_with_check_copies(&cfg, 240).unwrap();
        let before = counts();
        let s = VideoCore::start(&cfg, io).unwrap().wait().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 240, "{}", s.text());
        // The fault paths ran.
        assert_eq!(s.counters[counter::INPUT_NO_SIGNAL], 12, "{}", s.text());
        assert_eq!(s.counters[counter::INPUT_WRONG_FORMAT], 10, "{}", s.text());
        assert_eq!(s.counters[counter::INPUT_TIMEOUTS], 5, "{}", s.text());
        let c = s.check.as_ref().unwrap();
        assert_eq!(c.frames_bad, 0, "{c}");
        assert_eq!(c.anc_mismatch_frames, 0, "{c}");
        assert_eq!(s.anc_dropped, 0);
        assert_no_rt_allocations(before, after);
    }

    /// 70 packets of 255 bytes per frame: the capture pool keeps 64 and
    /// refuses 6, the 16 KiB ring payload holds 62 of those and the encode
    /// drops 2 (62 x 261 = 16 182 bytes).
    struct Flood {
        inner: Box<dyn notele_io::VideoInput>,
    }

    pub const FLOOD_PACKETS: usize = 70;
    pub const FLOOD_DROPS_PER_FRAME: u64 = 6 + 2;
    static PAYLOAD: [u8; 255] = [0x5A; 255];

    impl notele_io::VideoInput for Flood {
        fn format(&self) -> notele_core::video::VideoFormat {
            self.inner.format()
        }
        fn audio_format(&self) -> Option<notele_core::video::AudioFormat> {
            self.inner.audio_format()
        }
        fn capture(
            &mut self,
            into: notele_io::FrameBufMut<'_>,
            timeout: Duration,
        ) -> Result<notele_io::CaptureInfo, notele_io::IoError> {
            let notele_io::FrameBufMut {
                layout,
                video,
                audio,
                anc,
            } = into;
            let info = self.inner.capture(
                notele_io::FrameBufMut {
                    layout,
                    video,
                    audio,
                    anc: &mut *anc,
                },
                timeout,
            )?;
            anc.clear();
            for i in 0..FLOOD_PACKETS {
                anc.push(0x45, 0x01, 10 + i as u16, false, &PAYLOAD);
            }
            Ok(info)
        }
    }

    /// Audit A12: more ancillary packets than the pool holds. Nothing grows
    /// on an RT thread (on main 5a372cb a flood of 100 packets per frame
    /// counted 43 RT allocations); every dropped packet is counted in the
    /// summary and in the status-block payload, which a reader sees while
    /// the core runs.
    #[test]
    fn ancillary_overflow_is_refused_and_counted_without_allocating() {
        use notele_engine::video::core::{CoreIo, status_payload};
        use notele_ipc::{ProcessRole, ShmNames, StatusReader};

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let name = "ancillary_overflow_is_refused_and_counted_without_allocating";
        let mut cfg = small(name, 120);
        cfg.output.kind = OutputKind::Null;
        cfg.layers.source = LayerSource::None;
        cfg.validate("alloc").unwrap();
        let io = io_from_config(&cfg).unwrap();
        let io = CoreIo {
            input: Box::new(Flood { inner: io.input }),
            sink: io.sink,
            source: io.source,
            trace: io.trace,
        };
        let status = ShmNames::new(&cfg.shm_prefix)
            .unwrap()
            .status(ProcessRole::VideoCore, Some(cfg.channel));
        let before = counts();
        let core = VideoCore::start(&cfg, io).unwrap();
        let reader = std::thread::spawn(move || {
            let t = Instant::now();
            let mut buf = Vec::new();
            let mut seen = 0u64;
            while t.elapsed() < Duration::from_secs(5) && seen == 0 {
                if let Ok(r) = StatusReader::open(&status)
                    && r.payload(&mut buf).is_ok()
                    && let Some(e) = status_payload::decode(&buf)
                {
                    seen = e.anc_dropped;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            seen
        });
        let s = core.wait().unwrap();
        let after = counts();
        let seen = reader.join().unwrap();
        eprintln!("{}", s.text());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 120, "{}", s.text());
        assert_eq!(s.anc_dropped, 120 * FLOOD_DROPS_PER_FRAME, "{}", s.text());
        assert!(
            s.text()
                .contains("ALARM ancillary data: 960 packets dropped")
        );
        assert!(
            seen > 0 && seen % FLOOD_DROPS_PER_FRAME == 0,
            "status payload anc_dropped {seen}"
        );
        assert_no_rt_allocations(before, after);
    }

    /// Stands in for the GStreamer encoder: slower than the frame rate and
    /// allocating on every frame, like the real one. It must never run on an
    /// RT thread.
    struct SlowEncoder {
        frames: u64,
    }

    impl notele_engine::video::encode::FrameEncoder for SlowEncoder {
        fn encode(
            &mut self,
            frame: notele_io::FrameBuf<'_>,
            _wait: Duration,
        ) -> Result<(), notele_io::IoError> {
            assert!(
                !notele_engine::video::rt::is_rt_thread(),
                "the file encoder ran on an RT thread"
            );
            let copy = frame.video.to_vec();
            std::hint::black_box(&copy);
            std::thread::sleep(Duration::from_millis(30));
            self.frames += 1;
            Ok(())
        }

        fn end(self: Box<Self>, _timeout: Duration) -> Result<Vec<String>, notele_io::IoError> {
            Ok(vec![format!("slow encoder: {} frames", self.frames)])
        }
    }

    /// Audit A11: the file sink's output-thread path, in every build. The
    /// encoder is slower than the clock and allocates per frame; the output
    /// thread only copies into the preallocated slots or drops and counts
    /// (`device_slipped`), and allocates nothing.
    #[test]
    fn file_sink_output_thread_does_not_allocate_or_wait() {
        use notele_engine::video::Mode;
        use notele_engine::video::core::CoreIo;
        use notele_engine::video::sink::{FileSink, Sink};

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let mut cfg = small("file_sink_output_thread_does_not_allocate_or_wait", 120);
        cfg.input.anc = false;
        cfg.output.kind = OutputKind::Null;
        cfg.layers.source = LayerSource::None;
        cfg.validate("alloc").unwrap();
        let io = io_from_config(&cfg).unwrap();
        let bytes = notele_io::sim::picture_bytes(cfg.input.layout, cfg.input.raster);
        let sink = FileSink::with_encoder(
            Box::new(SlowEncoder { frames: 0 }),
            bytes,
            cfg.output.lead_frames,
            Mode::RealTime,
        )
        .unwrap();
        let io = CoreIo {
            input: io.input,
            sink: Sink::File(sink),
            source: io.source,
            trace: io.trace,
        };
        let before = counts();
        let s = VideoCore::start(&cfg, io).unwrap().wait().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 120, "{}", s.text());
        // At 30 ms a frame the encoder takes about 60 of 120: the rest are
        // dropped and counted, never waited for.
        let slipped = s.counters[counter::DEVICE_SLIPPED];
        assert!(slipped > 0, "{}", s.text());
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains(&format!("{slipped} dropped (encoder behind"))),
            "{:?}",
            s.notes
        );
        assert_no_rt_allocations(before, after);
    }

    /// Audit A11 with the real GStreamer file output (feature `file`): the
    /// output thread allocates nothing in Rust and no longer calls
    /// GStreamer at all (the encoder thread does). The Rust allocator
    /// cannot see GStreamer's C allocations; what this proves is that they
    /// are not on an RT thread, because no RT thread calls the encoder.
    #[cfg(feature = "file")]
    #[test]
    fn real_file_sink_output_thread_does_not_allocate() {
        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let name = "real_file_sink_output_thread_does_not_allocate";
        let mut cfg = small(name, 120);
        cfg.input.raster = ImageSize::HD_1080;
        cfg.input.anc = false;
        cfg.input.audio_channels = 0;
        cfg.output.kind = OutputKind::File;
        cfg.output.codec = "v210".into();
        let dir = std::env::temp_dir().join(format!("{}-{}", prefix(name), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("rt-file.mov");
        cfg.output.path = Some(path.clone());
        cfg.layers.source = LayerSource::None;
        cfg.validate("alloc").unwrap();
        let io = io_from_config(&cfg).unwrap();
        let before = counts();
        let s = VideoCore::start(&cfg, io).unwrap().wait().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 120, "{}", s.text());
        let slipped = s.counters[counter::DEVICE_SLIPPED];
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains("file encoder off the output thread")
                    && n.contains(&format!(" {slipped} dropped (encoder behind"))
                    && n.contains(", 0 lost to the encoder's queue")),
            "{:?}",
            s.notes
        );
        assert!(std::fs::metadata(&path).unwrap().len() > 0);
        std::fs::remove_dir_all(&dir).ok();
        assert_no_rt_allocations(before, after);
    }

    /// An input that records into the input trace from inside `capture`,
    /// on the capture thread, as the file and NDI inputs' `pull` does.
    struct TracedInput {
        inner: Box<dyn notele_io::VideoInput>,
        trace: notele_io::trace::Trace,
        /// The capture thread's id-read count at each call: lowest, highest.
        tid_reads: std::sync::Arc<(AtomicU64, AtomicU64)>,
    }

    impl notele_io::VideoInput for TracedInput {
        fn format(&self) -> notele_core::video::VideoFormat {
            self.inner.format()
        }
        fn audio_format(&self) -> Option<notele_core::video::AudioFormat> {
            self.inner.audio_format()
        }
        fn capture(
            &mut self,
            into: notele_io::FrameBufMut<'_>,
            timeout: Duration,
        ) -> Result<notele_io::CaptureInfo, notele_io::IoError> {
            // Amendment 2 (a): the capture thread read its id before its
            // steady loop; no capture call reads it again.
            let n = notele_io::trace::tid_reads_on_this_thread();
            self.tid_reads.0.fetch_min(n, Ordering::Relaxed);
            self.tid_reads.1.fetch_max(n, Ordering::Relaxed);
            let t0 = self.trace.now();
            let r = self.inner.capture(into, timeout);
            let wait = self.trace.now() - t0;
            self.trace
                .record(notele_io::trace::TraceStage::Pull, wait, 0);
            r
        }
    }

    fn mono() -> u64 {
        notele_ipc::now().0
    }

    /// D-069 a: the capture thread's trace records allocate nothing. The
    /// queue is contended (a second thread records in bursts larger than
    /// the queue, so the capture thread's records race them and the queue
    /// fills and drops), the `notele-trace` writer drains and samples, and
    /// no RT thread allocates or frees. In every build: the trace core
    /// needs no GStreamer.
    #[test]
    fn traced_capture_thread_does_not_allocate() {
        use notele_engine::video::core::{CoreIo, InputTrace};
        use notele_io::trace::{Trace, TraceStage};
        use std::sync::Arc;
        use std::sync::atomic::AtomicBool;

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let name = "traced_capture_thread_does_not_allocate";
        let mut cfg = small(name, 180);
        cfg.output.kind = OutputKind::Null;
        cfg.layers.source = LayerSource::None;
        cfg.validate("alloc").unwrap();
        let io = io_from_config(&cfg).unwrap();
        let dir = std::env::temp_dir().join(format!("{}-{}", prefix(name), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let csv = dir.join("trace.csv");
        let trace = Trace::new(1024, mono);
        let writer = trace.start_writer(&csv).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let tid_reads = Arc::new((AtomicU64::new(u64::MAX), AtomicU64::new(0)));
        let noise = {
            let (t, stop) = (trace.clone(), Arc::clone(&stop));
            std::thread::spawn(move || {
                t.register_current_thread("noise");
                // Bursts larger than the queue every 250 ms: it overflows
                // (drops counted), the writer empties it at its next drain,
                // and the capture thread's records race the burst's.
                let mut i = 0u64;
                while !stop.load(Ordering::Relaxed) {
                    for _ in 0..1500 {
                        t.record(TraceStage::Read, i, 0);
                        i += 1;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            })
        };
        let io = CoreIo {
            input: Box::new(TracedInput {
                inner: io.input,
                trace: trace.clone(),
                tid_reads: std::sync::Arc::clone(&tid_reads),
            }),
            sink: io.sink,
            source: io.source,
            trace: Some(InputTrace {
                trace: trace.clone(),
                writer,
            }),
        };
        let before = counts();
        let s = VideoCore::start(&cfg, io).unwrap().wait().unwrap();
        let after = counts();
        stop.store(true, Ordering::Relaxed);
        noise.join().unwrap();
        eprintln!("{}", s.text());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 180, "{}", s.text());
        assert!(trace.dropped() > 0, "the queue was full at times");
        let reads = (
            tid_reads.0.load(Ordering::Relaxed),
            tid_reads.1.load(Ordering::Relaxed),
        );
        assert_eq!(
            reads,
            (1, 1),
            "the capture thread read its id once, before its loop, never in it (amendment 2 a)"
        );
        assert_no_rt_allocations(before, after);
        let text = std::fs::read_to_string(&csv).unwrap();
        let cap = trace
            .threads()
            .into_iter()
            .find(|t| t.name == "notele-cap")
            .expect("the capture thread registered");
        let pulls = text
            .lines()
            .filter(|l| l.split(',').nth(1) == Some(&cap.tid.to_string()) && l.contains(",pull,"))
            .count();
        assert!(
            pulls > 0,
            "the capture thread's pull records reached the file"
        );
        assert!(text.contains(",notele-cap,\n"), "its thread row");
        assert!(
            s.notes
                .iter()
                .any(|n| n.starts_with("input trace ") && n.contains(" records, ")),
            "{:?}",
            s.notes
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    /// D-069 a, b with the real GStreamer file input (feature `file`): a
    /// run without `[input] trace` makes no trace, attaches no probe and
    /// starts no `notele-trace` thread; a run with it records every stage
    /// to the file, and in both no RT thread allocates (the capture thread
    /// records `pull` inside the file input's `capture`).
    #[cfg(feature = "file")]
    #[test]
    fn file_input_rt_threads_do_not_allocate_traced_or_not() {
        use notele_engine::video::config::InputKind;
        use notele_io::file::{FORMAT, FRAME_BYTES, FileCodec, FileOutput, fill_test_frame};
        use notele_io::trace::{probes_attached, traces_alive};
        use notele_io::{FrameBuf, VideoOutput};

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let name = "file_input_rt_threads_do_not_allocate_traced_or_not";
        let dir = std::env::temp_dir().join(format!("{}-{}", prefix(name), std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let clip = dir.join("in.mov");
        let frames = 90u64;
        {
            let t = Duration::from_secs(60);
            let mut out = FileOutput::create(&clip, FileCodec::ProresHq).unwrap();
            let mut buf = vec![0u8; FRAME_BYTES];
            for i in 0..frames {
                out.wait_tick(t).unwrap();
                fill_test_frame(i, &mut buf);
                out.present(
                    FrameBuf {
                        layout: PixelLayout::Planar16,
                        video: &buf,
                        audio: &[],
                        anc: &[],
                    },
                    t,
                )
                .unwrap();
            }
            out.finish(t).unwrap();
        }
        let mut cfg = small(name, frames);
        cfg.input.kind = InputKind::File;
        cfg.input.path = Some(clip.clone());
        cfg.input.raster = FORMAT.raster;
        cfg.input.audio_channels = 0;
        cfg.input.anc = false;
        cfg.output.kind = OutputKind::Null;
        cfg.layers.source = LayerSource::None;

        // Untraced.
        cfg.validate("alloc").unwrap();
        let (probes0, alive0) = (probes_attached(), traces_alive());
        let io = io_from_config(&cfg).unwrap();
        assert!(io.trace.is_none());
        let before = counts();
        let core = VideoCore::start(&cfg, io).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let during = (probes_attached(), traces_alive(), trace_threads());
        let s = core.wait().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], frames, "{}", s.text());
        assert_eq!(
            during,
            (probes0, alive0, 0),
            "no probe, trace or notele-trace thread"
        );
        assert!(!s.notes.iter().any(|n| n.contains("input trace")));
        assert_no_rt_allocations(before, after);

        // Traced.
        let csv = dir.join("input-trace.csv");
        cfg.input.trace = Some(csv.clone());
        cfg.validate("alloc").unwrap();
        let io = io_from_config(&cfg).unwrap();
        assert!(io.trace.is_some());
        let before = counts();
        let s = VideoCore::start(&cfg, io).unwrap().wait().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], frames, "{}", s.text());
        assert!(probes_attached() > probes0);
        assert_no_rt_allocations(before, after);
        let text = std::fs::read_to_string(&csv).unwrap();
        // Per point and stream slot (amendment b): the one ProRes stream's
        // demuxer pad and decoder, and decodebin's output (slot 8).
        let count_on = |p: &str, stream: Option<&str>| {
            text.lines()
                .map(|l| l.split(',').collect::<Vec<_>>())
                .filter(|c| c.len() == 16 && c[2] == p && stream.is_none_or(|s| c[15] == s))
                .count() as u64
        };
        let count = |p: &str| count_on(p, None);
        for p in ["demux", "dec_in", "conv"] {
            assert_eq!(count(p), frames, "{p}");
        }
        assert_eq!(count_on("dec_out", Some("8")), frames, "decodebin's output");
        assert_eq!(
            count("dec_out"),
            2 * frames,
            "the decoder's and decodebin's"
        );
        assert!(count("read") >= frames);
        assert!(count("pull") >= frames);
        assert!(text.contains(",notele-cap,\n"));
        assert!(text.contains("# probe dec_in stream "), "{text:.2000}");
        assert!(text.contains(",selected,0,0,"), "selected by stream id");
        assert!(text.lines().last().unwrap_or("").starts_with("# end: "));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// Threads of this process named `notele-trace` (Linux; 0 elsewhere,
    /// where threads have no readable names).
    #[cfg(feature = "file")]
    fn trace_threads() -> usize {
        std::fs::read_dir("/proc/self/task")
            .map(|d| {
                d.flatten()
                    .filter(|e| {
                        std::fs::read_to_string(e.path().join("comm"))
                            .is_ok_and(|c| c.trim() == "notele-trace")
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    /// The NDI backend's RT paths (card M4-07, review F5): the live input's
    /// capture (on a GStreamer test source, UYVY 8-bit + stereo audio, so
    /// the format judgement, the synchroniser, widening and the audio grid
    /// all run) and the NDI output's present (its whole path into
    /// `fakesink`s: narrowing, frame and audio pools). Neither is NDI on the
    /// wire; the RT threads' work is the same. Zero allocations and
    /// deallocations on the RT threads from start to end.
    #[cfg(feature = "ndi")]
    #[test]
    fn ndi_input_and_output_rt_threads_do_not_allocate() {
        use std::sync::Arc;

        use notele_engine::video::config::InputKind;
        use notele_engine::video::core::CoreIo;
        use notele_engine::video::sink::{NdiSink, Sink};
        use notele_io::ndi::live::{LiveInput, LiveOptions, TEST_SINK_AUDIO, TEST_SINK_VIDEO};
        use notele_io::ndi::output::OutputOptions;

        let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let name = "ndi_input_and_output_rt_threads_do_not_allocate";
        let mut cfg = Config {
            shm_prefix: prefix(name),
            frames: 300,
            ..Config::default()
        };
        cfg.input.kind = InputKind::Ndi;
        cfg.input.layout = PixelLayout::Planar16;
        cfg.input.raster = ImageSize::HD_1080;
        cfg.input.audio_channels = 2;
        cfg.output.kind = OutputKind::Null;
        cfg.layers.source = LayerSource::None;
        cfg.validate("alloc").unwrap();
        let (input, handle) = LiveInput::new(
            None,
            LiveOptions {
                audio_channels: 2,
                ..LiveOptions::default()
            },
        );
        handle
            .select_test(&format!(
                "videotestsrc is-live=true pattern=smpte ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001,interlace-mode=progressive,colorimetry=bt709 ! {TEST_SINK_VIDEO} \
                 audiotestsrc is-live=true wave=sine samplesperbuffer=800 ! audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2 ! {TEST_SINK_AUDIO}"
            ))
            .unwrap();
        // The receiver opens on its own (non-RT) worker thread.
        std::thread::sleep(Duration::from_millis(500));
        let sink = NdiSink::create_test(
            OutputOptions {
                ndi_name: "alloc test (not NDI)".into(),
                audio_channels: 2,
                queue_frames: 4,
            },
            cfg.output.lead_frames,
        )
        .unwrap();
        let io = CoreIo {
            input: Box::new(input),
            sink: Sink::Ndi(sink),
            source: Some(Arc::new(handle.clone())),
            trace: None,
        };
        let before = counts();
        let s = VideoCore::start(&cfg, io).unwrap().wait().unwrap();
        let after = counts();
        eprintln!("{}", s.text());
        eprintln!("live counts: {:?}", handle.counts());
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 300, "{}", s.text());
        // The paths under test ran: 8-bit pictures with audio in, frames out.
        let c = handle.counts();
        assert!(c.frames_8bit >= 200, "{c:?}");
        assert!(c.audio_buffers > 0, "{c:?}");
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains("ndi sender") && n.contains("0 dropped (sender behind)")),
            "{:?}",
            s.notes
        );
        assert_eq!(
            after.0 - before.0,
            0,
            "allocations on real-time threads (SPEC §3.4)"
        );
        assert_eq!(
            after.1 - before.1,
            0,
            "deallocations on real-time threads (SPEC §3.4)"
        );
    }
}
