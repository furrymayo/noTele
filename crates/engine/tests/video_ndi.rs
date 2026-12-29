//! The video core on the NDI backend (card M4-07, feature `ndi`) on a host
//! **without** the NDI runtime: the core starts, runs at house timing on
//! `NoSignal`, the control socket answers the source commands with the
//! reason, the summary says "NDI unavailable", and an NDI output is a start
//! error. One run also feeds the live input from a GStreamer test source
//! (no NDI involved) to prove the engine-side loopback: pictures reach the
//! output at host ticks and the 8-bit label is in the summary (D-017).
//!
//! With the runtime installed these tests skip themselves: the live-sender
//! rows of the HIL script (`scripts/hil/ndi-loop.sh`) take over.

#![cfg(feature = "ndi")]

#[cfg(test)]
mod ndi {

    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use notele_core::geometry::ImageSize;
    use notele_core::video::PixelLayout;
    use notele_engine::video::config::{Config, InputKind, LayerSource, OutputKind};
    use notele_engine::video::control::{self, Reply, command, result};
    use notele_engine::video::core::{
        CoreError, CoreIo, VideoCore, counter, io_from_config, state,
    };
    use notele_engine::video::events::flags;
    use notele_engine::video::sink::{NullSink, Sink};
    use notele_io::ndi::live::{LiveInput, LiveOptions, TEST_SINK_AUDIO, TEST_SINK_VIDEO};
    use notele_io::ndi::{Availability, availability};
    use notele_ipc::msg::Msg;
    use notele_ipc::{Conn, MsgKind};

    static SERIAL: Mutex<()> = Mutex::new(());

    fn serial() -> MutexGuard<'static, ()> {
        SERIAL.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn prefix(test: &str) -> String {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        test.hash(&mut h);
        format!(
            "n{:04}{:03}",
            h.finish() % 10_000,
            std::process::id() % 1000
        )
    }

    fn socket_path(test: &str) -> PathBuf {
        std::env::temp_dir().join(format!("ntl-{}-{}.sock", prefix(test), std::process::id()))
    }

    /// `true` when the runtime is here: these tests are for the host without it.
    fn runtime_present() -> bool {
        match availability() {
            Availability::Available { plugin_version } => {
                eprintln!(
                    "NDI runtime present (plugin {plugin_version}): skipping the no-runtime test"
                );
                true
            }
            Availability::Unavailable(why) => {
                eprintln!("NDI unavailable on this host: {why}");
                false
            }
        }
    }

    /// A 1080p Planar16 RealTime run on the NDI input, null output.
    fn ndi_cfg(test: &str, frames: u64) -> Config {
        let mut c = Config {
            shm_prefix: prefix(test),
            frames,
            ..Config::default()
        };
        c.input.kind = InputKind::Ndi;
        c.input.layout = PixelLayout::Planar16;
        c.input.raster = ImageSize::HD_1080;
        c.input.audio_channels = 2;
        c.output.kind = OutputKind::Null;
        c.layers.source = LayerSource::None;
        c
    }

    fn connect_retry(path: &Path) -> Conn {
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

    fn request(conn: &mut Conn, id: u32, cmd: u8, arg: Option<&str>) -> Reply {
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
                if m.kind == MsgKind::VCORE_REPLY {
                    let r = control::decode_reply(&m.payload).unwrap();
                    assert_eq!(r.request_id, id);
                    return r;
                }
            }
            assert!(t.elapsed() < Duration::from_secs(5), "no reply to {id}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// No runtime, a source given by address: the core starts and runs its
    /// frames at house timing, every one `NoSignal` (black out, SPEC §15 V2);
    /// the socket's list and select say why; the summary says "NDI unavailable".
    #[test]
    fn without_runtime_the_core_runs_no_signal_and_reports_it() {
        let _g = serial();
        if runtime_present() {
            return;
        }
        let name = "without_runtime_the_core_runs_no_signal_and_reports_it";
        let mut cfg = ndi_cfg(name, 90);
        cfg.input.source = Some("ndi://cam1.example:5961".to_owned());
        let sock = socket_path(name);
        cfg.control.socket = Some(sock.clone());
        cfg.validate("test").unwrap();
        let io = io_from_config(&cfg).unwrap();
        assert!(io.source.is_some(), "the NDI input has a source control");
        let core = VideoCore::start(&cfg, io).unwrap();

        let client = {
            let sock = sock.clone();
            std::thread::spawn(move || {
                let mut c = connect_retry(&sock);
                std::thread::sleep(Duration::from_millis(300));
                let r = request(&mut c, 1, command::STATUS, None);
                assert_eq!(r.result, result::OK);
                let st = r.status.unwrap();
                assert_eq!(st.state as u64, state::RUNNING);
                assert_eq!(st.input_signal, 1, "no signal");
                let r = request(&mut c, 2, command::LIST_SOURCES, None);
                assert_eq!(r.result, result::FAILED, "{r:?}");
                let why = r.text.unwrap();
                assert!(why.contains("NDI unavailable"), "{why}");
                let r = request(&mut c, 3, command::SELECT_SOURCE, Some("HOST (Cam 1)"));
                assert_eq!(r.result, result::FAILED, "{r:?}");
                assert!(r.text.unwrap().contains("NDI unavailable"));
                let r = request(
                    &mut c,
                    4,
                    command::SELECT_SOURCE,
                    Some("not a valid ref://"),
                );
                assert_eq!(r.result, result::FAILED, "{r:?}");
                // Status still answers; the core is still running.
                let r = request(&mut c, 5, command::STATUS, None);
                assert_eq!(r.result, result::OK);
                assert_eq!(r.status.unwrap().state as u64, state::RUNNING);
            })
        };
        client.join().unwrap();
        let s = core.wait().unwrap();
        eprintln!("{}", s.text());
        assert_eq!(s.info.input_kind, "ndi");
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 90, "{}", s.text());
        assert_eq!(s.counters[counter::INPUT_NO_SIGNAL], 90, "{}", s.text());
        assert!(
            s.notes.iter().any(|n| n.contains("NDI unavailable")),
            "{:?}",
            s.notes
        );
    }

    /// No runtime and no source either: same, and the selection stays empty.
    #[test]
    fn without_runtime_and_without_source_the_core_still_runs() {
        let _g = serial();
        if runtime_present() {
            return;
        }
        let name = "without_runtime_and_without_source_the_core_still_runs";
        let cfg = ndi_cfg(name, 30);
        cfg.validate("test").unwrap();
        let io = io_from_config(&cfg).unwrap();
        let (selected, receiving) = io.source.as_ref().unwrap().selected();
        assert_eq!((selected, receiving), (None, false));
        let s = VideoCore::start(&cfg, io).unwrap().wait().unwrap();
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], 30, "{}", s.text());
        assert_eq!(s.counters[counter::INPUT_NO_SIGNAL], 30, "{}", s.text());
        assert!(s.notes.iter().any(|n| n.contains("NDI unavailable")));
    }

    /// An NDI output without the runtime is a start error naming the cause,
    /// never a silent sender.
    #[test]
    fn ndi_output_without_runtime_is_a_start_error() {
        if runtime_present() {
            return;
        }
        let mut cfg = Config {
            shm_prefix: prefix("ndi_output_without_runtime_is_a_start_error"),
            frames: 10,
            ..Config::default()
        };
        cfg.input.layout = PixelLayout::Planar16;
        cfg.input.raster = ImageSize::HD_1080;
        cfg.output.kind = OutputKind::Ndi;
        cfg.output.name = "noTele test".to_owned();
        cfg.layers.source = LayerSource::None;
        cfg.validate("test").unwrap();
        match io_from_config(&cfg) {
            Err(CoreError::Io(e)) => assert!(e.to_string().contains("NDI unavailable"), "{e}"),
            Err(e) => panic!("wrong error: {e}"),
            Ok(_) => panic!("an NDI output started without the runtime"),
        }
    }

    /// Engine-side loopback without NDI: the live input on a GStreamer test
    /// source (UYVY 1080p59.94 + 48 kHz stereo), the core at house timing.
    /// Pictures reach the output, the control socket keeps answering and a
    /// select of a real sender fails cleanly without disturbing the run; the
    /// summary labels the 8-bit source (D-017).
    #[test]
    fn test_source_loopback_through_the_core() {
        let _g = serial();
        if runtime_present() {
            return;
        }
        let name = "test_source_loopback_through_the_core";
        let frames = 120u64;
        let mut cfg = ndi_cfg(name, frames);
        let sock = socket_path(name);
        cfg.control.socket = Some(sock.clone());
        cfg.validate("test").unwrap();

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
             audiotestsrc is-live=true wave=sine freq=1000 samplesperbuffer=800 ! audio/x-raw,format=F32LE,layout=interleaved,rate=48000,channels=2 ! {TEST_SINK_AUDIO}"
        ))
        .unwrap();
        let io = CoreIo {
            input: Box::new(input),
            sink: Sink::Null(NullSink::new(
                PixelLayout::Planar16,
                ImageSize::HD_1080,
                cfg.output.lead_frames,
            )),
            source: Some(Arc::new(handle.clone())),
            trace: None,
        };
        let core = VideoCore::start(&cfg, io).unwrap();
        let client = {
            let sock = sock.clone();
            std::thread::spawn(move || {
                let mut c = connect_retry(&sock);
                std::thread::sleep(Duration::from_millis(600));
                let r = request(&mut c, 1, command::STATUS, None);
                assert_eq!(r.result, result::OK);
                let st = r.status.unwrap();
                assert_eq!(st.state as u64, state::RUNNING);
                // A real sender cannot be selected without the runtime; the
                // test source keeps running (asserted on the counts below).
                let r = request(&mut c, 2, command::SELECT_SOURCE, Some("HOST (Cam 1)"));
                assert_eq!(r.result, result::FAILED, "{r:?}");
                let r = request(&mut c, 3, command::STATUS, None);
                assert_eq!(r.result, result::OK);
                r.status.unwrap().input_signal
            })
        };
        let mid_signal = client.join().unwrap();
        let s = core.wait().unwrap();
        eprintln!("{}", s.text());
        let c = handle.counts();
        eprintln!("live counts: {c:?}");
        assert_eq!(s.counters[counter::FRAMES_OUTPUT], frames, "{}", s.text());
        assert_eq!(mid_signal, 0, "valid signal mid-run");
        // Priming and the host's own scheduling cost a few ticks; the rest are
        // pictures (the strict count is the io crate's own test on Linux).
        assert!(c.frames_8bit >= frames * 3 / 4, "{c:?}");
        assert_eq!(c.frames_10bit, 0);
        assert!(
            s.counters[counter::INPUT_NO_SIGNAL] <= frames / 4,
            "{}",
            s.text()
        );
        assert!(
            s.notes.iter().any(|n| n.contains("8-bit source")),
            "{:?}",
            s.notes
        );
        // The label reaches the frame ring (FrameMeta::source_bit_depth = 8)
        // and so every picture that went out carries it (review F3).
        let pictures = s
            .records
            .iter()
            .filter(|r| r.flags & flags::INPUT_BLACK == 0 && r.flags & flags::RING_MISS == 0)
            .count();
        let labelled = s
            .records
            .iter()
            .filter(|r| r.flags & flags::SOURCE_8BIT != 0)
            .count();
        assert!(pictures as u64 >= frames * 3 / 4, "{}", s.text());
        assert_eq!(labelled, pictures, "8-bit label on every picture out");
        assert!(
            s.notes
                .iter()
                .any(|n| n.contains("no ancillary data") || n.contains("ancillary")),
            "{:?}",
            s.notes
        );
    }
}
