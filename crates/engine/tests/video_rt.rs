//! End-to-end runs of the video core (DESIGN §13): a sim input, the test
//! render where configured, and the check sink judging every presented
//! frame. Counts and content are exact. Anything that can only fail through
//! host scheduling (a late mix, a late present, a slow checker) is reported
//! with `eprintln!`, not asserted: CI runs on a shared, loaded box. The
//! tests run one engine at a time (`SERIAL`): nine 60 fps engines of six or
//! seven threads each on four vCPUs is a scheduling test, not a video test.

#[cfg(test)]
mod video {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::path::{Path, PathBuf};
    use std::sync::{Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use notele_core::geometry::ImageSize;
    use notele_core::time::{MAX_LATENCY_FRAMES, MIN_LATENCY_FRAMES, OutputLatency};
    use notele_core::video::PixelLayout;
    use notele_engine::video::config::{Config, LayerSource, Mode, OutputKind};
    use notele_engine::video::control::{self, Reply, command, result};
    use notele_engine::video::core::{CoreError, VideoCore, counter, io_with_check_copies, state};
    use notele_engine::video::events::{flags, layer_result, signal};
    use notele_engine::video::report::RunSummary;
    use notele_io::sim::FaultScript;
    use notele_ipc::msg::Msg;
    use notele_ipc::{Conn, MsgKind};

    pub const SMALL: ImageSize = ImageSize {
        width: 384,
        height: 288,
    };

    /// One engine at a time in this binary (cargo runs the tests of a binary
    /// in parallel threads).
    static SERIAL: Mutex<()> = Mutex::new(());

    /// Takes the serial guard; a test that panicked does not poison the
    /// rest.
    pub fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A prefix unique to this test and process: `t` + 4 digits of the
    /// test name's hash + 3 digits of the pid (8 characters at most).
    pub fn prefix(test: &str) -> String {
        let mut h = DefaultHasher::new();
        test.hash(&mut h);
        format!(
            "t{:04}{:03}",
            h.finish() % 10_000,
            std::process::id() % 1000
        )
    }

    pub fn socket_path(test: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ntl-{}-{}.sock", prefix(test), std::process::id()))
    }

    /// A small RealTime run with the check sink; callers adjust it.
    pub fn base(test: &str, layout: PixelLayout, frames: u64) -> Config {
        let mut c = Config {
            shm_prefix: prefix(test),
            frames,
            ..Config::default()
        };
        c.input.layout = layout;
        c.input.raster = SMALL;
        c.output.kind = OutputKind::Check;
        c.layers.source = LayerSource::None;
        c
    }

    /// Copy slots for the check sink: one per tick of the run, so a checker
    /// that falls behind on a slow host can never leave a frame unchecked
    /// and `frames_unchecked == 0` is a timing-independent assertion.
    pub fn check_copies(cfg: &Config) -> usize {
        usize::try_from(cfg.frames + cfg.handoff_ticks() + 1).unwrap()
    }

    pub fn start(cfg: &Config) -> VideoCore {
        cfg.validate("test").unwrap();
        let io = io_with_check_copies(cfg, check_copies(cfg)).unwrap();
        VideoCore::start(cfg, io).unwrap()
    }

    pub fn run(cfg: &Config) -> RunSummary {
        let s = start(cfg).wait().unwrap();
        // Visible with `--nocapture`: the numbers behind a failure.
        eprintln!("{}", s.text());
        s
    }

    fn assert_clean_passthrough(s: &RunSummary, frames: u64) {
        let c = s.check.as_ref().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], frames, "{}", s.text());
        assert_eq!(s.frames_in, frames);
        assert_eq!(c.frames_unchecked, 0, "{c}");
        assert_eq!(c.frames_clean, frames, "{c}");
        assert_eq!(c.frames_bad, 0, "{c}");
        assert_eq!(
            c.frames_black, s.info.handoff_ticks,
            "only the lead-in is black"
        );
        assert_eq!(c.changed_outside, 0);
        assert_eq!(c.written_illegal, 0);
        assert_eq!(c.audio_mismatch_frames, 0);
        assert_eq!(c.anc_mismatch_frames, 0);
        assert_eq!(c.timecode_breaks, 0);
        assert_eq!(s.latency_min, Some(s.info.handoff_ticks), "{}", s.text());
        assert_eq!(s.latency_max, Some(s.info.handoff_ticks));
        assert_eq!((s.dropped, s.repeated), (0, 0));
        assert_eq!(s.records.len() as u64, frames);
        // Host scheduling, reported not asserted: a late mix still goes out
        // clean from the delay line, which the content checks above prove.
        eprintln!(
            "clean passthrough: mix_late {} present_late {} of {frames}",
            s.counters[counter::MIX_LATE],
            s.counters[counter::PRESENT_LATE]
        );
        assert!(s.passed());
    }

    #[test]
    fn realtime_clean_passthrough_planar16() {
        let _g = serial();
        let cfg = base(
            "realtime_clean_passthrough_planar16",
            PixelLayout::Planar16,
            120,
        );
        assert_eq!(cfg.mode, Mode::RealTime);
        let s = run(&cfg);
        assert_clean_passthrough(&s, 120);
    }

    #[test]
    fn realtime_clean_passthrough_v210() {
        let _g = serial();
        let cfg = base("realtime_clean_passthrough_v210", PixelLayout::V210, 120);
        let s = run(&cfg);
        assert_clean_passthrough(&s, 120);
    }

    fn assert_mixed(s: &RunSummary, frames: u64) {
        let c = s.check.as_ref().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], frames, "{}", s.text());
        assert_eq!(c.frames_unchecked, 0, "{c}");
        // The mixed path ran; how often it made the layer deadline is host
        // scheduling, reported not asserted.
        assert!(c.frames_mixed >= 1, "{c}");
        eprintln!(
            "mixed/clean/frames: {}/{}/{frames} (mix_late {} present_late {})",
            c.frames_mixed,
            c.frames_clean,
            s.counters[counter::MIX_LATE],
            s.counters[counter::PRESENT_LATE]
        );
        // Every miss is clean, never bad.
        assert_eq!(c.frames_mixed + c.frames_clean, frames, "{c}");
        assert_eq!(c.frames_bad, 0, "{c}");
        assert_eq!(c.changed_outside, 0);
        assert_eq!(c.written_illegal, 0);
        assert_eq!(c.audio_mismatch_frames, 0);
        assert_eq!(c.anc_mismatch_frames, 0);
        assert_eq!((s.latency_min, s.latency_max), (Some(3), Some(3)));
        assert_eq!((s.dropped, s.repeated), (0, 0));
        assert!(s.passed());
    }

    #[test]
    fn realtime_mixed_planar16() {
        let _g = serial();
        let mut cfg = base("realtime_mixed_planar16", PixelLayout::Planar16, 120);
        cfg.layers.source = LayerSource::Test;
        assert_mixed(&run(&cfg), 120);
    }

    #[test]
    fn realtime_mixed_v210() {
        let _g = serial();
        let mut cfg = base("realtime_mixed_v210", PixelLayout::V210, 120);
        cfg.layers.source = LayerSource::Test;
        assert_mixed(&run(&cfg), 120);
    }

    #[test]
    fn realtime_render_late_and_dead_go_clean() {
        let _g = serial();
        let mut cfg = base(
            "realtime_render_late_and_dead_go_clean",
            PixelLayout::Planar16,
            120,
        );
        cfg.layers.source = LayerSource::Test;
        cfg.test_render.late_every = 4;
        cfg.test_render.die_at_frame = Some(60);
        let s = run(&cfg);
        let c = s.check.as_ref().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 120, "{}", s.text());
        assert_eq!(
            s.records.len(),
            120,
            "frames_out == ticks presenting frames"
        );
        assert_eq!(c.frames_bad, 0, "{c}");
        assert_eq!(c.frames_black_unexpected, 0, "{c}");
        assert_eq!(c.frames_unchecked, 0, "{c}");
        let mut used = 0u64;
        for r in &s.records {
            let n = r.frame;
            // A commit after the deadline is seen as the open slot (Busy) or
            // a slot not yet committed (NotYet) at the deadline, as Late when
            // the read happens after the late commit, or as Torn when the
            // slot changed under the last read at the deadline; never
            // applied. A frame the mixer never reached by its tick (flag
            // MIX_LATE, host scheduling) went out clean from the delay line
            // and reads NOT_MIXED (review round 4, F2), so it was not applied
            // either.
            let late_or_missing = matches!(
                r.layer_result,
                layer_result::LATE
                    | layer_result::BUSY
                    | layer_result::NOT_YET
                    | layer_result::TORN
                    | layer_result::NOT_MIXED
            ) || r.flags & flags::MIX_LATE != 0;
            // A mix-late tick presented the clean frame: its record can
            // never claim the layer was used.
            if r.flags & flags::MIX_LATE != 0 {
                assert_ne!(
                    r.layer_result,
                    layer_result::USED,
                    "frame {n}: mix late at the tick but recorded as used"
                );
            }
            if n % 4 == 3 && n < 60 {
                assert!(late_or_missing, "frame {n}: {}", r.layer_result);
            } else if n >= 60 {
                assert!(
                    late_or_missing,
                    "frame {n} after the render died: {}",
                    r.layer_result
                );
            }
            if r.layer_result == layer_result::USED {
                used += 1;
            }
        }
        // The output presented what the mixer made, except where the mix
        // was late at the tick (clean fallback, counted).
        let mix_late = s.counters[counter::MIX_LATE];
        assert!(c.frames_mixed <= used, "{c}");
        assert!(c.frames_mixed + mix_late >= used, "{c} mix_late {mix_late}");
        assert_eq!(c.frames_mixed + c.frames_clean, 120, "{c}");
        // How many of the on-time frames below 60 made the deadline is host
        // scheduling: the path ran, the count is reported.
        assert!(used >= 1, "no frame below 60 was mixed: {used}");
        eprintln!(
            "late/dead render: used {used} of 45 on-time frames below 60; mixed/clean/frames {}/{}/120 (mix_late {mix_late})",
            c.frames_mixed, c.frames_clean
        );
        assert!(s.passed());
    }

    /// Every legal `(latency_frames, lead_frames)` pair, from the same rule
    /// as `config.rs` (`3..=5`, `lead + 1 < latency`): 3/0, 3/1, 4/0, 4/1,
    /// 4/2, 5/0, 5/1, 5/2, 5/3.
    fn legal_latency_lead_pairs() -> Vec<(u32, u32)> {
        (MIN_LATENCY_FRAMES..=MAX_LATENCY_FRAMES)
            .flat_map(|l| {
                (0..l)
                    .filter(move |lead| lead + 1 < l)
                    .map(move |lead| (l, lead))
            })
            .collect()
    }

    /// Review round 4, F1: with four output buffers the handoff of 5 ticks
    /// (L5/lead0) made the mixer write the buffer the output was presenting;
    /// the frame was skipped (`MIX_BUFFER_BUSY`) and went out clean. Now
    /// every legal pair mixes with no claim collision, and every clean frame
    /// is explained by a verdict in its record.
    #[test]
    fn realtime_every_legal_latency_lead_pair_mixes() {
        let _g = serial();
        let pairs = legal_latency_lead_pairs();
        assert_eq!(pairs.len(), 9, "{pairs:?}");
        for (l, lead) in pairs {
            let mut cfg = base(
                &format!("realtime_every_legal_latency_lead_pair_mixes_{l}_{lead}"),
                PixelLayout::Planar16,
                120,
            );
            cfg.latency = OutputLatency::new(l).unwrap();
            cfg.output.lead_frames = lead;
            cfg.layers.source = LayerSource::Test;
            cfg.test_render.late_every = 0;
            cfg.test_render.die_at_frame = None;
            assert_eq!(cfg.handoff_ticks(), u64::from(l - lead));
            let s = run(&cfg);
            let c = s.check.as_ref().unwrap();
            let tag = format!("L{l}/lead{lead}: {}", s.text());
            assert_eq!(s.mix_buffer_busy, 0, "{tag}");
            assert_eq!(s.out_buffer_claimed, 0, "{tag}");
            assert_eq!(s.counters[counter::FRAMES_OUTPUT], 120, "{tag}");
            assert_eq!(c.frames_bad, 0, "{tag}");
            assert_eq!(c.frames_unchecked, 0, "{tag}");
            assert_eq!(c.frames_mixed + c.frames_clean, 120, "{tag}");
            assert_eq!(
                (s.latency_min, s.latency_max),
                (Some(u64::from(l - lead)), Some(u64::from(l - lead))),
                "{tag}"
            );
            assert_eq!((s.dropped, s.repeated), (0, 0), "{tag}");
            // Every clean frame has a reason in its record: the mix was
            // late at the tick (flag MIX_LATE, code NOT_MIXED) or the layer
            // missed its deadline (a miss code); nothing is unexplained. The
            // split between mixed and clean is host scheduling (the 4-vCPU
            // debug CI runner misses the 20 ms layer deadline), reported.
            let mix_late = s.counters[counter::MIX_LATE];
            let late_records = s
                .records
                .iter()
                .filter(|r| r.flags & flags::MIX_LATE != 0)
                .count() as u64;
            assert_eq!(late_records, mix_late, "{tag}");
            let explained_clean = s
                .records
                .iter()
                .filter(|r| r.flags & flags::MIX_LATE != 0 || layer_result::is_miss(r.layer_result))
                .count() as u64;
            assert_eq!(c.frames_clean, explained_clean, "{tag}");
            let used = s
                .records
                .iter()
                .filter(|r| r.layer_result == layer_result::USED)
                .count() as u64;
            assert_eq!(c.frames_mixed, used, "{tag}");
            assert!(c.frames_mixed >= 1, "{tag}");
            assert!(s.passed(), "{tag}");
            eprintln!(
                "L{l}/lead{lead} (D={}): mixed/clean/frames {}/{}/120 (mix_late {mix_late}, busy {}, claimed {})",
                l - lead,
                c.frames_mixed,
                c.frames_clean,
                s.mix_buffer_busy,
                s.out_buffer_claimed
            );
        }
    }

    #[test]
    fn realtime_input_loss_goes_black_and_recovers() {
        let _g = serial();
        let mut cfg = base(
            "realtime_input_loss_goes_black_and_recovers",
            PixelLayout::Planar16,
            120,
        );
        cfg.layers.source = LayerSource::Test;
        cfg.input.faults = Some(FaultScript {
            no_signal: vec![(30, 40)],
            wrong_format: vec![(60, 65)],
            timeout: vec![(80, 82)],
            end_at: None,
        });
        let s = run(&cfg);
        let c = s.check.as_ref().unwrap();
        let d = s.info.handoff_ticks;
        assert_eq!(
            s.counters[counter::FRAMES_OUTPUT],
            120,
            "output kept ticking"
        );
        assert_eq!(c.frames_unchecked, 0, "{c}");
        assert_eq!(c.frames_black, 17 + d, "{c}");
        assert_eq!(c.frames_black_unexpected, 0, "{c}");
        assert_eq!(c.frames_bad, 0, "{c}");
        assert_eq!(c.audio_mismatch_frames, 0, "black frames carry no audio");
        assert_eq!(
            c.anc_mismatch_frames, 0,
            "black frames carry no ancillary data"
        );
        assert_eq!(c.frames_mixed + c.frames_clean, 120 - 17, "{c}");
        eprintln!(
            "input loss: mixed/clean/frames {}/{}/120 (mix_late {})",
            c.frames_mixed,
            c.frames_clean,
            s.counters[counter::MIX_LATE]
        );
        assert_eq!(s.counters[counter::INPUT_NO_SIGNAL], 10);
        assert_eq!(s.counters[counter::INPUT_WRONG_FORMAT], 5);
        assert_eq!(s.counters[counter::INPUT_TIMEOUTS], 2);
        assert_eq!(s.black_ticks, 17);
        let faulted =
            |n: u64| (30..40).contains(&n) || (60..65).contains(&n) || (80..82).contains(&n);
        for r in &s.records {
            if faulted(r.frame) {
                assert_ne!(r.signal, signal::VALID, "frame {}", r.frame);
                assert_ne!(r.flags & flags::INPUT_BLACK, 0, "frame {}", r.frame);
            } else {
                assert_eq!(r.signal, signal::VALID, "frame {}", r.frame);
                assert_eq!(r.flags & flags::INPUT_BLACK, 0, "frame {}", r.frame);
            }
        }
        // Graphics cut on the first bad frame and come back right after.
        for n in [40u64, 65, 82] {
            let r = s.records.iter().find(|r| r.frame == n).unwrap();
            assert_eq!(r.signal, signal::VALID);
            assert_eq!(r.flags & (flags::INPUT_BLACK | flags::RING_MISS), 0);
        }
        assert!(s.passed());
    }

    #[test]
    fn offline_is_deterministic() {
        let _g = serial();
        let mut cfg = base("offline_is_deterministic", PixelLayout::Planar16, 60);
        cfg.mode = Mode::Offline;
        cfg.layers.source = LayerSource::Test;
        // Three runs: the same records and the same picture hash every time.
        // Offline has no output clock, so no timing verdict (mix late,
        // present late) can enter the key, and a torn layer read is retried,
        // never final.
        let runs = [run(&cfg), run(&cfg), run(&cfg)];
        let key = |s: &RunSummary| -> Vec<(u64, u64, u64, u64)> {
            s.records
                .iter()
                .map(|r| (r.frame, r.layer_result, r.flags, r.signal))
                .collect()
        };
        // The CSV carries the same columns.
        let cols = |s: &RunSummary| -> Vec<String> {
            s.csv()
                .lines()
                .skip(1)
                .map(|l| {
                    let f: Vec<&str> = l.split(',').collect();
                    format!("{},{},{},{}", f[0], f[4], f[10], f[11])
                })
                .collect()
        };
        let a = &runs[0];
        let ca = a.check.as_ref().unwrap();
        assert_eq!(key(a).len(), 60);
        assert_eq!(ca.frames_mixed, 60, "{ca}");
        assert_eq!(ca.frames_unchecked, 0);
        assert_ne!(ca.picture_hash, 0);
        assert_eq!(a.frames_out, 60, "no lead-in: output count = input count");
        assert_eq!((a.dropped, a.repeated), (0, 0));
        assert_eq!(
            a.counters[counter::MIX_LATE],
            0,
            "no timing verdicts offline"
        );
        assert_eq!(a.counters[counter::PRESENT_LATE], 0);
        for (i, b) in runs.iter().enumerate().skip(1) {
            let cb = b.check.as_ref().unwrap();
            assert_eq!(key(a), key(b), "run {} differs from run 1", i + 1);
            assert_eq!(cols(a), cols(b), "run {} csv differs from run 1", i + 1);
            assert_eq!(
                ca.picture_hash,
                cb.picture_hash,
                "run {} picture hash",
                i + 1
            );
            assert_eq!(cb.frames_mixed, 60, "{cb}");
            assert_eq!(b.counters[counter::MIX_LATE], 0);
            assert_eq!(b.counters[counter::PRESENT_LATE], 0);
        }
        for r in &runs {
            assert!(r.passed());
            assert!(
                r.records
                    .iter()
                    .all(|r| r.flags & (flags::MIX_LATE | flags::PRESENT_LATE) == 0),
                "offline records carry no timing flags"
            );
        }
        eprintln!(
            "offline: torn layer reads retried {} / {} / {}",
            runs[0].counters[counter::LAYER_TORN],
            runs[1].counters[counter::LAYER_TORN],
            runs[2].counters[counter::LAYER_TORN]
        );
    }

    #[test]
    fn offline_layer_timeout_fails_the_run() {
        let _g = serial();
        let mut cfg = base(
            "offline_layer_timeout_fails_the_run",
            PixelLayout::Planar16,
            10,
        );
        cfg.mode = Mode::Offline;
        cfg.layers.source = LayerSource::Ring;
        cfg.layers.offline_wait_ms = 200;
        let core = start(&cfg);
        let t = Instant::now();
        let e = core.wait().unwrap_err();
        assert!(
            matches!(e, CoreError::OfflineLayerTimeout { frame: 0 }),
            "{e}"
        );
        assert!(t.elapsed() < Duration::from_secs(5), "{:?}", t.elapsed());
    }

    // ---- control socket helpers ----------------------------------------------

    pub fn connect_retry(path: &Path) -> Conn {
        let t = Instant::now();
        loop {
            match Conn::connect(path) {
                Ok(c) => return c,
                Err(e) => {
                    assert!(t.elapsed() < Duration::from_secs(5), "{e}");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        }
    }

    /// Sends one request and waits for its reply (collecting counters
    /// pushes on the way).
    pub fn request(
        conn: &mut Conn,
        id: u32,
        cmd: u8,
        arg: Option<&str>,
        pushes: &mut u64,
    ) -> Reply {
        conn.send(
            MsgKind::VCORE_REQUEST,
            &control::encode_request(id, cmd, arg),
        )
        .unwrap();
        let t = Instant::now();
        let mut msgs: Vec<Msg> = Vec::new();
        loop {
            conn.flush().unwrap();
            msgs.clear();
            conn.recv(&mut msgs).unwrap();
            for m in &msgs {
                match m.kind {
                    MsgKind::VCORE_REPLY => {
                        let r = control::decode_reply(&m.payload).unwrap();
                        assert_eq!(r.request_id, id);
                        return r;
                    }
                    MsgKind::VIDEO_COUNTERS => {
                        control::decode_counters(&m.payload).unwrap();
                        *pushes += 1;
                    }
                    k => panic!("unexpected message kind {k:?}"),
                }
            }
            assert!(t.elapsed() < Duration::from_secs(3), "no reply to {id}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn control_socket_status_and_mix_toggle() {
        let _g = serial();
        let name = "control_socket_status_and_mix_toggle";
        let mut cfg = base(name, PixelLayout::Planar16, 240);
        cfg.layers.source = LayerSource::Test;
        let sock = socket_path(name);
        cfg.control.socket = Some(sock.clone());
        let core = start(&cfg);
        let handle = core.control();
        let client = {
            let sock = sock.clone();
            std::thread::spawn(move || {
                let mut c = connect_retry(&sock);
                let mut pushes = 0u64;
                // Let the clock start and some frames go out.
                std::thread::sleep(Duration::from_millis(400));
                let r = request(&mut c, 1, command::STATUS, None, &mut pushes);
                assert_eq!(r.result, result::OK);
                let st = r.status.unwrap();
                assert_eq!(st.state as u64, state::RUNNING);
                assert_eq!(st.latency_frames, 4);
                assert!(st.mix_enabled);
                assert!(st.last_frame_plus_1 > 0);
                let disabled_at = handle.last_frame_plus_1();
                let r = request(&mut c, 2, command::MIX_DISABLE, None, &mut pushes);
                assert_eq!(r.result, result::OK);
                assert!(!r.status.unwrap().mix_enabled);
                std::thread::sleep(Duration::from_millis(1000));
                let enabled_at = handle.last_frame_plus_1();
                let r = request(&mut c, 3, command::MIX_ENABLE, None, &mut pushes);
                assert_eq!(r.result, result::OK);
                assert!(r.status.unwrap().mix_enabled);
                let r = request(&mut c, 4, command::SELECT_SOURCE, Some("cam"), &mut pushes);
                assert_eq!(r.result, result::NOT_AVAILABLE);
                let r = request(&mut c, 5, command::LIST_SOURCES, None, &mut pushes);
                assert_eq!(r.result, result::NOT_AVAILABLE);
                let r = request(&mut c, 6, 77, None, &mut pushes);
                assert_eq!(r.result, result::BAD_REQUEST);
                // Counters are pushed at 10 Hz to a client that asked
                // something; a second of waiting sees several.
                let t = Instant::now();
                while pushes < 3 && t.elapsed() < Duration::from_secs(2) {
                    let mut msgs = Vec::new();
                    c.recv(&mut msgs).unwrap();
                    pushes += msgs
                        .iter()
                        .filter(|m| m.kind == MsgKind::VIDEO_COUNTERS)
                        .count() as u64;
                    std::thread::sleep(Duration::from_millis(20));
                }
                assert!(pushes >= 3, "counters pushes: {pushes}");
                // A client that never reads: the core replies until its
                // ordered queue is full, then closes the connection and
                // counts it (never waits, never drops a reply silently).
                let mut deaf = connect_retry(&sock);
                let mut sent = 0u32;
                for id in 100..5100u32 {
                    let payload = control::encode_request(id, command::STATUS, None);
                    match deaf.send(MsgKind::VCORE_REQUEST, &payload) {
                        Ok(_) => sent += 1,
                        Err(notele_ipc::Error::Full { .. }) => {
                            // Our own queue is full: let the core take some.
                            std::thread::sleep(Duration::from_millis(5));
                            if deaf.flush().is_err() {
                                break;
                            }
                        }
                        Err(_) => break,
                    }
                    if id % 64 == 0 {
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
                assert!(sent >= 40, "sent {sent}");
                // The core closes the deaf client when its replies no
                // longer fit; give it a moment to get there.
                let t = Instant::now();
                while handle.counters()[counter::CONTROL_REFUSED] == 0
                    && t.elapsed() < Duration::from_secs(3)
                {
                    let _ = deaf.flush();
                    std::thread::sleep(Duration::from_millis(10));
                }
                (disabled_at, enabled_at)
            })
        };
        let (disabled_at, enabled_at) = client.join().unwrap();
        let s = core.wait().unwrap();
        eprintln!("{}", s.text());
        let c = s.check.as_ref().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 240, "{}", s.text());
        assert_eq!(c.frames_bad, 0, "{c}");
        assert!(s.counters[counter::CONTROL_REFUSED] >= 1, "{}", s.text());
        // Mixing off: records in the window show layer_result 9 and the
        // frames went out clean; on again: mixed again.
        let in_window: Vec<_> = s
            .records
            .iter()
            .filter(|r| r.frame > disabled_at + 2 && r.frame + 2 < enabled_at)
            .collect();
        assert!(in_window.len() >= 20, "{}", in_window.len());
        assert!(
            in_window
                .iter()
                .all(|r| r.layer_result == layer_result::MIX_DISABLED),
            "{:?}",
            in_window.iter().map(|r| r.layer_result).collect::<Vec<_>>()
        );
        // Mixing happened before the disable and again after the enable;
        // how many frames made the layer deadline is host scheduling,
        // reported not asserted.
        let after = s
            .records
            .iter()
            .filter(|r| r.frame > enabled_at + 2 && r.layer_result == layer_result::USED)
            .count();
        assert!(after >= 1, "mixed again after enable: {after}");
        let before = s
            .records
            .iter()
            .filter(|r| r.frame + 2 < disabled_at && r.layer_result == layer_result::USED)
            .count();
        assert!(before >= 1, "mixed before disable: {before}");
        eprintln!(
            "control: used before disable {before}, in window {}, after enable {after}; mixed/clean/frames {}/{}/240",
            in_window.len(),
            c.frames_mixed,
            c.frames_clean
        );
        assert!(c.frames_clean >= in_window.len() as u64, "{c}");
        assert!(!sock.exists(), "socket removed at clean shutdown");
        assert!(s.passed());
    }

    /// Stands in for NDI discovery (card M4-07 review F2): starts on the
    /// first call, never waits, knows one sender.
    struct FakeDiscovery {
        started: Mutex<Option<Instant>>,
        selected: Mutex<Option<String>>,
    }

    impl notele_engine::video::core::SourceControl for FakeDiscovery {
        fn discover(&self) -> Result<(Vec<(String, String)>, Duration), notele_io::IoError> {
            let mut g = self.started.lock().unwrap_or_else(|e| e.into_inner());
            let t = *g.get_or_insert_with(Instant::now);
            Ok((
                vec![("CAM 1".to_string(), "cam1.example:5961".to_string())],
                t.elapsed(),
            ))
        }
        fn select(&self, source: Option<&str>) -> Result<(), notele_io::IoError> {
            if source == Some("refuse me") {
                return Err(notele_io::IoError::Device("NDI unavailable: test".into()));
            }
            *self.selected.lock().unwrap_or_else(|e| e.into_inner()) = source.map(str::to_owned);
            Ok(())
        }
        fn selected(&self) -> (Option<String>, bool) {
            (
                self.selected
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone(),
                false,
            )
        }
        fn notes(&self) -> Vec<String> {
            Vec::new()
        }
    }

    fn send_request(conn: &mut Conn, id: u32, cmd: u8) {
        conn.send(
            MsgKind::VCORE_REQUEST,
            &control::encode_request(id, cmd, None),
        )
        .unwrap();
        conn.flush().unwrap();
    }

    /// Waits for the reply to `id`, keeping any other replies in `seen`
    /// (in arrival order).
    fn wait_for(conn: &mut Conn, id: u32, seen: &mut Vec<u32>) -> Reply {
        let t = Instant::now();
        let mut msgs: Vec<Msg> = Vec::new();
        loop {
            conn.flush().unwrap();
            msgs.clear();
            conn.recv(&mut msgs).unwrap();
            let mut found = None;
            for m in &msgs {
                if m.kind == MsgKind::VCORE_REPLY {
                    let r = control::decode_reply(&m.payload).unwrap();
                    seen.push(r.request_id);
                    if r.request_id == id {
                        found = Some(r);
                    }
                }
            }
            if let Some(r) = found {
                return r;
            }
            assert!(t.elapsed() < Duration::from_secs(5), "no reply to {id}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Emergency clean is never held behind source discovery (card M4-07
    /// review F2; SPEC §13.4): a `MIX_DISABLE` from one client while
    /// another client's `LIST_SOURCES` is waiting for discovery is answered
    /// within 50 ms on Linux release (250 ms elsewhere; 16ce52e: about
    /// 1.5 s, the control thread slept in discovery). The list still gets
    /// its full discovery time, and the listing client's own later requests
    /// are not held behind it either.
    #[test]
    fn mix_disable_is_not_held_behind_a_list_in_discovery() {
        let _g = serial();
        let name = "mix_disable_is_not_held_behind_a_list";
        let mut cfg = base(name, PixelLayout::Planar16, 240);
        let sock = socket_path(name);
        cfg.control.socket = Some(sock.clone());
        cfg.validate("test").unwrap();
        let mut io = io_with_check_copies(&cfg, check_copies(&cfg)).unwrap();
        io.source = Some(std::sync::Arc::new(FakeDiscovery {
            started: Mutex::new(None),
            selected: Mutex::new(None),
        }));
        let core = VideoCore::start(&cfg, io).unwrap();
        let mut a = connect_retry(&sock);
        let mut b = connect_retry(&sock);
        std::thread::sleep(Duration::from_millis(200));
        let mut seen_a = Vec::new();
        let mut seen_b = Vec::new();
        let listed_at = Instant::now();
        send_request(&mut a, 10, command::LIST_SOURCES);
        std::thread::sleep(Duration::from_millis(50));
        // Client B: emergency clean while A's list is in discovery.
        let t = Instant::now();
        send_request(&mut b, 2, command::MIX_DISABLE);
        let r = wait_for(&mut b, 2, &mut seen_b);
        let behind = t.elapsed();
        assert_eq!(r.result, result::OK);
        assert!(!r.status.unwrap().mix_enabled);
        // 50 ms where timing is asserted exactly (Linux release); 250 ms on
        // a debug or shared host, still a sixth of the 1.5 s it took when
        // discovery slept on the control thread.
        let strict = cfg!(target_os = "linux") && !cfg!(debug_assertions);
        let bound = Duration::from_millis(if strict { 50 } else { 250 });
        assert!(behind < bound, "MIX_DISABLE behind a list took {behind:?}");
        // Client A's own STATUS, sent after its list, is not held either.
        let t = Instant::now();
        send_request(&mut a, 11, command::STATUS);
        let r = wait_for(&mut a, 11, &mut seen_a);
        let own = t.elapsed();
        assert_eq!(r.result, result::OK);
        assert_eq!(seen_a, vec![11], "the STATUS reply came before the list's");
        // The list is answered once discovery has had LIST_WAIT.
        let r = wait_for(&mut a, 10, &mut seen_a);
        let list_took = listed_at.elapsed();
        assert_eq!(r.result, result::OK);
        assert_eq!(
            r.sources.as_deref(),
            Some(&[("CAM 1".to_string(), "cam1.example:5961".to_string())][..])
        );
        // A later list is answered at once: discovery keeps running.
        let t = Instant::now();
        send_request(&mut a, 12, command::LIST_SOURCES);
        let r = wait_for(&mut a, 12, &mut seen_a);
        let again = t.elapsed();
        assert_eq!(r.result, result::OK);
        eprintln!(
            "F2: MIX_DISABLE behind a list {behind:?}; own STATUS {own:?}; first list {list_took:?}; second list {again:?}"
        );
        assert!(own < bound, "STATUS behind the list took {own:?}");
        assert!(again < bound, "second list took {again:?}");
        assert!(
            list_took >= control::LIST_WAIT - Duration::from_millis(60),
            "the list got its discovery time: {list_took:?}"
        );
        drop(a);
        drop(b);
        let s = core.wait().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 240, "{}", s.text());
    }

    /// Runs `notele-video --control <sock> <words>`: (exit code, stdout,
    /// stderr).
    fn cli(sock: &Path, words: &[&str]) -> (i32, String, String) {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_notele-video"))
            .arg("--control")
            .arg(sock)
            .args(words)
            .output()
            .unwrap();
        (
            out.status.code().unwrap_or(-1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )
    }

    /// The control client Caleb runs against a live core (card M4-07 review
    /// F6): status, list, select and deselect without restarting the core
    /// (same run id), mix-off, a refusal, and a core without selectable
    /// sources.
    #[test]
    fn control_cli_status_list_select_against_a_running_core() {
        let _g = serial();
        let name = "control_cli_status_list_select";
        let mut cfg = base(name, PixelLayout::Planar16, 600);
        let sock = socket_path(name);
        cfg.control.socket = Some(sock.clone());
        cfg.validate("test").unwrap();
        let mut io = io_with_check_copies(&cfg, check_copies(&cfg)).unwrap();
        let fake = std::sync::Arc::new(FakeDiscovery {
            started: Mutex::new(None),
            selected: Mutex::new(None),
        });
        io.source = Some(fake.clone());
        let core = VideoCore::start(&cfg, io).unwrap();
        drop(connect_retry(&sock));
        let field = |out: &str, key: &str| -> String {
            out.lines()
                .find_map(|l| l.strip_prefix(&format!("{key}=")))
                .unwrap_or_default()
                .to_owned()
        };
        let (rc, out, err) = cli(&sock, &["status"]);
        assert_eq!(rc, 0, "{out}{err}");
        let run = field(&out, "run");
        assert!(!run.is_empty() && run != "0", "{out}");
        assert_eq!(field(&out, "mix_enabled"), "true", "{out}");
        assert!(out.contains("frames_output="), "{out}");
        let (rc, out, err) = cli(&sock, &["list"]);
        assert_eq!(rc, 0, "{out}{err}");
        assert_eq!(out, "CAM 1\tcam1.example:5961\n");
        let (rc, out, err) = cli(&sock, &["select", "CAM 2"]);
        assert_eq!(rc, 0, "{out}{err}");
        assert_eq!(field(&out, "run"), run, "re-select keeps the run");
        assert_eq!(
            notele_engine::video::core::SourceControl::selected(&*fake)
                .0
                .as_deref(),
            Some("CAM 2")
        );
        let (rc, out, err) = cli(&sock, &["deselect"]);
        assert_eq!(rc, 0, "{out}{err}");
        assert_eq!(
            notele_engine::video::core::SourceControl::selected(&*fake).0,
            None
        );
        let (rc, out, err) = cli(&sock, &["select", "refuse me"]);
        assert_eq!(rc, 1, "{out}{err}");
        assert!(
            err.contains("refused: ") && err.contains("NDI unavailable: test"),
            "{err}"
        );
        let (rc, out, err) = cli(&sock, &["mix-off"]);
        assert_eq!(rc, 0, "{out}{err}");
        assert_eq!(field(&out, "mix_enabled"), "false", "{out}");
        let (rc, _, err) = cli(&sock, &["select"]);
        assert_eq!(rc, 2, "{err}");
        let (rc, _, err) = cli(&sock.with_extension("absent"), &["status"]);
        assert_eq!(rc, 2, "{err}");
        let s = core.wait().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 600, "{}", s.text());

        // A core whose input has no selectable sources (the sim).
        let name = "control_cli_not_available";
        let mut cfg = base(name, PixelLayout::Planar16, 120);
        let sock = socket_path(name);
        cfg.control.socket = Some(sock.clone());
        let core = start(&cfg);
        drop(connect_retry(&sock));
        let (rc, _, err) = cli(&sock, &["select", "CAM 1"]);
        assert_eq!(rc, 1, "{err}");
        assert!(err.contains("not available"), "{err}");
        let _ = core.wait().unwrap();
    }
}
