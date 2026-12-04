//! End-to-end runs of the video core (DESIGN §13): a sim input, the test
//! render where configured, and the check sink judging every presented
//! frame. Timing assertions are loose on purpose (a loaded CI box); counts
//! and content are exact.

#[cfg(test)]
mod video {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    use notele_core::geometry::ImageSize;
    use notele_core::video::PixelLayout;
    use notele_engine::video::config::{Config, LayerSource, Mode, OutputKind};
    use notele_engine::video::core::{VideoCore, counter, io_from_config};
    use notele_engine::video::report::RunSummary;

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

    pub fn run(cfg: &Config) -> RunSummary {
        cfg.validate("test").unwrap();
        let io = io_from_config(cfg).unwrap();
        let core = VideoCore::start(cfg, io).unwrap();
        let s = core.wait().unwrap();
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
}
