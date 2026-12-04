//! End-to-end runs of the video core (DESIGN §13): a sim input, the test
//! render where configured, and the check sink judging every presented
//! frame. Timing assertions are loose on purpose (a loaded CI box); counts
//! and content are exact.

#[cfg(test)]
mod video {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use notele_core::geometry::ImageSize;
    use notele_core::video::PixelLayout;
    use notele_engine::video::config::{Config, LayerSource, Mode, OutputKind};
    use notele_engine::video::control::{self, Reply, command, result};
    use notele_engine::video::core::{CoreError, VideoCore, counter, io_from_config, state};
    use notele_engine::video::events::{flags, layer_result, signal};
    use notele_engine::video::report::RunSummary;
    use notele_io::sim::FaultScript;
    use notele_ipc::msg::Msg;
    use notele_ipc::{Conn, MsgKind};

    pub const SMALL: ImageSize = ImageSize {
        width: 384,
        height: 288,
    };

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

    pub fn start(cfg: &Config) -> VideoCore {
        cfg.validate("test").unwrap();
        let io = io_from_config(cfg).unwrap();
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
        assert_eq!(s.counters[counter::MIX_LATE], 0, "{}", s.text());
        assert!(s.passed());
    }

    #[test]
    fn realtime_clean_passthrough_planar16() {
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
        let cfg = base("realtime_clean_passthrough_v210", PixelLayout::V210, 120);
        let s = run(&cfg);
        assert_clean_passthrough(&s, 120);
    }

    fn assert_mixed(s: &RunSummary, frames: u64) {
        let c = s.check.as_ref().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], frames, "{}", s.text());
        assert_eq!(c.frames_unchecked, 0, "{c}");
        assert!(c.frames_mixed >= 100, "{c}");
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
        let mut cfg = base("realtime_mixed_planar16", PixelLayout::Planar16, 120);
        cfg.layers.source = LayerSource::Test;
        assert_mixed(&run(&cfg), 120);
    }

    #[test]
    fn realtime_mixed_v210() {
        let mut cfg = base("realtime_mixed_v210", PixelLayout::V210, 120);
        cfg.layers.source = LayerSource::Test;
        assert_mixed(&run(&cfg), 120);
    }

    #[test]
    fn realtime_render_late_and_dead_go_clean() {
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
            // a slot not yet committed (NotYet) at the deadline, or as Late
            // when the read happens after the late commit; never applied.
            let late_or_missing = matches!(
                r.layer_result,
                layer_result::LATE | layer_result::BUSY | layer_result::NOT_YET
            );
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
        assert!(used >= 30, "most frames below 60 are mixed: {used}");
        assert!(s.passed());
    }

    #[test]
    fn realtime_input_loss_goes_black_and_recovers() {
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
        let mut cfg = base("offline_is_deterministic", PixelLayout::Planar16, 60);
        cfg.mode = Mode::Offline;
        cfg.layers.source = LayerSource::Test;
        let a = run(&cfg);
        let b = run(&cfg);
        let key = |s: &RunSummary| -> Vec<(u64, u64, u64, u64)> {
            s.records
                .iter()
                .map(|r| (r.frame, r.layer_result, r.flags, r.signal))
                .collect()
        };
        assert_eq!(key(&a).len(), 60);
        assert_eq!(key(&a), key(&b));
        let (ca, cb) = (a.check.as_ref().unwrap(), b.check.as_ref().unwrap());
        assert_eq!(ca.frames_mixed, 60, "{ca}");
        assert_eq!(cb.frames_mixed, 60, "{cb}");
        assert_eq!(ca.frames_unchecked, 0);
        assert_eq!(ca.picture_hash, cb.picture_hash);
        assert_ne!(ca.picture_hash, 0);
        assert_eq!(a.frames_out, 60, "no lead-in: output count = input count");
        assert_eq!((a.dropped, a.repeated), (0, 0));
        assert!(a.passed() && b.passed());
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
        assert_eq!(cols(&a), cols(&b));
    }

    #[test]
    fn offline_layer_timeout_fails_the_run() {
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
        let after = s
            .records
            .iter()
            .filter(|r| r.frame > enabled_at + 2 && r.layer_result == layer_result::USED)
            .count();
        assert!(after >= 20, "mixed again after enable: {after}");
        let before = s
            .records
            .iter()
            .filter(|r| r.frame + 2 < disabled_at && r.layer_result == layer_result::USED)
            .count();
        assert!(before >= 5, "mixed before disable: {before}");
        assert!(c.frames_clean >= in_window.len() as u64, "{c}");
        assert!(!sock.exists(), "socket removed at clean shutdown");
        assert!(s.passed());
    }
}
