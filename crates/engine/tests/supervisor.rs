//! The supervisor over real child processes (card M4-05, D-067 b, c): GPU
//! free, with `notele-supervisor stand-in` children that write the status
//! block a render or control would, and a video-core status block beaten
//! from the test. Proves: an exit is restarted (at once, then with the
//! back-off, and without it when the core restarted); a frozen child
//! (`SIGSTOP`) is killed as hung and restarted; a child that never beats is
//! killed at the end of its start grace and restarted.

#[cfg(test)]
mod supervisor_processes {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::time::{Duration, Instant};

    use notele_core::ChannelId;
    use notele_core::time::{FrameId, RunId};
    use notele_engine::supervisor::config::SupervisorConfig;
    use notele_engine::supervisor::events::EventLog;
    use notele_engine::supervisor::notify::Notifier;
    use notele_engine::supervisor::run::Supervisor;
    use notele_ipc::status::STATUS_COUNTERS;
    use notele_ipc::{ProcessRole, ShmNames, StatusWriter, now};

    const BIN: &str = env!("CARGO_BIN_EXE_notele-supervisor");

    fn prefix(tag: char) -> String {
        format!("s{tag}{}", std::process::id() % 1_000_000)
    }

    /// A video-core heartbeat every 10 ms with the run in `run`, from a
    /// thread, until dropped.
    struct FakeCore {
        stop: Arc<AtomicBool>,
        run: Arc<AtomicU64>,
        thread: Option<std::thread::JoinHandle<()>>,
    }

    impl FakeCore {
        fn start(prefix: &str) -> FakeCore {
            let names = ShmNames::new(prefix).unwrap();
            let name = names.status(ProcessRole::VideoCore, Some(ChannelId(1)));
            let (mut w, _) =
                StatusWriter::open_or_create(&name, ProcessRole::VideoCore, Some(ChannelId(1)))
                    .unwrap();
            w.set_unlink_on_drop(true);
            let stop = Arc::new(AtomicBool::new(false));
            let run = Arc::new(AtomicU64::new(77));
            let (s, r) = (stop.clone(), run.clone());
            let thread = std::thread::spawn(move || {
                let mut f = 0u64;
                while !s.load(Ordering::Relaxed) {
                    f += 1;
                    let _ = w.beat(
                        RunId(r.load(Ordering::Relaxed)),
                        2,
                        Some(FrameId(f)),
                        &[0; STATUS_COUNTERS],
                    );
                    std::thread::sleep(Duration::from_millis(10));
                }
            });
            FakeCore {
                stop,
                run,
                thread: Some(thread),
            }
        }
    }

    impl Drop for FakeCore {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(t) = self.thread.take() {
                let _ = t.join();
            }
        }
    }

    fn config(prefix: &str, render_extra: &[&str], grace_ms: u64) -> SupervisorConfig {
        let mut render: Vec<String> = [
            BIN,
            "stand-in",
            "--role",
            "render",
            "--prefix",
            "{prefix}",
            "--channel",
            "{channel}",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        render.extend(render_extra.iter().map(|s| s.to_string()));
        SupervisorConfig {
            shm_prefix: prefix.to_owned(),
            channels: vec![ChannelId(1)],
            start_grace_ms: grace_ms,
            events_file: None,
            control_argv: [BIN, "stand-in", "--role", "control", "--prefix", "{prefix}"]
                .iter()
                .map(|s| s.to_string())
                .collect(),
            render_argv: Some(render),
        }
    }

    fn supervisor(cfg: SupervisorConfig) -> Supervisor {
        Supervisor::new(cfg, EventLog::memory(), Notifier::new(None)).unwrap()
    }

    fn events(s: &Supervisor) -> Vec<String> {
        s.log.kept.clone().unwrap_or_default()
    }

    fn of<'a>(ev: &'a [String], event: &str, role: &str) -> Vec<&'a String> {
        let e = format!("\"event\":\"{event}\"");
        let r = format!("\"role\":\"{role}\"");
        ev.iter()
            .filter(|l| l.contains(&e) && l.contains(&r))
            .collect()
    }

    /// Ticks every 5 ms until `done` holds or `limit` passes.
    fn run_until(s: &mut Supervisor, limit: Duration, done: impl Fn(&[String]) -> bool) -> bool {
        let t0 = Instant::now();
        while t0.elapsed() < limit {
            s.tick(now().0);
            if done(&events(s)) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn cleanup(s: &mut Supervisor, prefix: &str) {
        s.stop();
        let names = ShmNames::new(prefix).unwrap();
        for n in [
            names.status(ProcessRole::Render, Some(ChannelId(1))),
            names.status(ProcessRole::Control, None),
            names.status(ProcessRole::Supervisor, None),
        ] {
            let _ = notele_ipc::sys::unlink(&n);
        }
    }

    fn ms_field(line: &str, key: &str) -> f64 {
        let k = format!("\"{key}\":");
        let rest = &line[line.find(&k).map(|i| i + k.len()).unwrap_or(line.len())..];
        rest.split([',', '}'])
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(f64::NAN)
    }

    #[test]
    fn an_exit_is_restarted_with_the_backoff_and_without_it_after_a_core_restart() {
        let p = prefix('x');
        let core = FakeCore::start(&p);
        let mut s = supervisor(config(&p, &["--exit-after-ms", "300"], 20_000));
        // The render starts only once the core is live; both children beat.
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| {
            of(ev, "ready", "render").len() == 1 && of(ev, "ready", "control").len() == 1
        }));
        let ev = events(&s);
        let core_live = ev
            .iter()
            .position(|l| l.contains("\"event\":\"core_live\""));
        let spawn = ev
            .iter()
            .position(|l| l.contains("\"event\":\"spawn\"") && l.contains("\"role\":\"render\""));
        assert!(core_live < spawn, "{ev:#?}");
        // First exit (code 3): restarted at once.
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev, "exit", "render"
        )
        .len()
            == 1));
        let first = of(&events(&s), "exit", "render")[0].clone();
        assert!(first.contains("\"exit\":\"code 3\""), "{first}");
        assert_eq!(ms_field(&first, "next_start_ms"), 0.0, "{first}");
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev, "ready", "render"
        )
        .len()
            == 2));
        let ready = of(&events(&s), "ready", "render")[1].clone();
        assert!(ms_field(&ready, "restart_ms") < 5_000.0, "{ready}");
        // The core restarts (a new run): the render's next exit is not its
        // fault, so no back-off.
        core.run.store(78, Ordering::Relaxed);
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev, "exit", "render"
        )
        .len()
            == 2));
        let second = of(&events(&s), "exit", "render")[1].clone();
        assert!(second.contains("\"core\":\"restarted\""), "{second}");
        assert_eq!(ms_field(&second, "next_start_ms"), 0.0, "{second}");
        assert!(
            events(&s)
                .iter()
                .any(|l| l.contains("\"alarm\":\"vcore_restarted\""))
        );
        // A quick exit with the core unchanged: 0.5 s back-off.
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev, "exit", "render"
        )
        .len()
            == 3));
        let third = of(&events(&s), "exit", "render")[2].clone();
        assert_eq!(ms_field(&third, "next_start_ms"), 500.0, "{third}");
        // Third restart within 60 s: restart_storm.
        assert!(
            events(&s)
                .iter()
                .any(|l| l.contains("\"alarm\":\"restart_storm\"") && l.contains("render")),
            "{:#?}",
            events(&s)
        );
        let c = s.counters();
        assert_eq!(
            c[notele_engine::supervisor::run::counter::RESTARTS_RENDER],
            3
        );
        cleanup(&mut s, &p);
        drop(core);
    }

    #[test]
    fn a_frozen_child_is_killed_as_hung_and_restarted() {
        let p = prefix('h');
        let core = FakeCore::start(&p);
        let mut s = supervisor(config(&p, &[], 20_000));
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev, "ready", "render"
        )
        .len()
            == 1));
        let pid = s
            .child_pids()
            .into_iter()
            .find(|(r, _, _)| r.name() == "render")
            .map(|(_, _, p)| p)
            .unwrap();
        let t_stop = now().0;
        let st = std::process::Command::new("kill")
            .args(["-STOP", &pid.to_string()])
            .status()
            .unwrap();
        assert!(st.success());
        assert!(run_until(&mut s, Duration::from_secs(5), |ev| of(
            ev,
            "hung_kill",
            "render"
        )
        .len()
            == 1));
        let ev = events(&s);
        let kill = of(&ev, "hung_kill", "render")[0];
        // The rule is the beat's age: over 250 ms. The last beat came up to
        // one beat period (10 ms, plus the host's sleep jitter) before the
        // freeze, so the kill lands 200 to about 300 ms after it (slack for
        // a loaded host above).
        let t_kill: u64 = kill[8..kill.find(',').unwrap()].parse().unwrap();
        let after_ms = (t_kill - t_stop) as f64 / 1e6;
        assert!(
            (200.0..800.0).contains(&after_ms),
            "killed {after_ms} ms after SIGSTOP: {kill}"
        );
        assert!(ms_field(kill, "age_ms") > 250.0, "{kill}");
        // Restarted (a long-enough first run: at once) and beating again.
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev, "ready", "render"
        )
        .len()
            == 2));
        let exit = of(&events(&s), "exit", "render")[0].clone();
        assert!(exit.contains("\"reason\":\"hung\""), "{exit}");
        assert!(run_until(&mut s, Duration::from_secs(5), |ev| of(
            ev, "reaped", "render"
        )
        .len()
            == 1));
        assert!(of(&events(&s), "reaped", "render")[0].contains("signal 9"));
        let c = s.counters();
        assert_eq!(c[notele_engine::supervisor::run::counter::HUNG_KILLS], 1);
        cleanup(&mut s, &p);
        drop(core);
    }

    #[test]
    fn a_child_that_never_beats_is_killed_after_the_start_grace() {
        let p = prefix('g');
        let core = FakeCore::start(&p);
        let mut s = supervisor(config(&p, &["--silent"], 1_000));
        let t0 = Instant::now();
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev,
            "grace_kill",
            "render"
        )
        .len()
            == 1));
        let took = t0.elapsed();
        assert!(
            took >= Duration::from_millis(1_000) && took < Duration::from_secs(4),
            "{took:?}"
        );
        // Control beats: it is never killed.
        assert!(of(&events(&s), "grace_kill", "control").is_empty());
        assert_eq!(of(&events(&s), "ready", "control").len(), 1);
        // Restarted, and killed again at its grace: the loop never stops.
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev,
            "grace_kill",
            "render"
        )
        .len()
            == 2));
        let spawns = of(&events(&s), "spawn", "render").len();
        assert!(spawns >= 2, "{spawns}");
        let c = s.counters();
        assert_eq!(c[notele_engine::supervisor::run::counter::GRACE_KILLS], 2);
        cleanup(&mut s, &p);
        drop(core);
    }

    #[test]
    fn renders_wait_for_a_live_core() {
        let p = prefix('w');
        let mut s = supervisor(config(&p, &[], 20_000));
        // No core: control runs, the render waits, vcore_absent after 1 s.
        assert!(run_until(&mut s, Duration::from_secs(5), |ev| {
            ev.iter().any(|l| l.contains("\"alarm\":\"vcore_absent\""))
        }));
        let ev = events(&s);
        assert_eq!(of(&ev, "spawn", "render").len(), 0, "{ev:#?}");
        assert_eq!(of(&ev, "waiting_for_core", "render").len(), 1);
        assert_eq!(of(&ev, "spawn", "control").len(), 1);
        let core = FakeCore::start(&p);
        assert!(run_until(&mut s, Duration::from_secs(10), |ev| of(
            ev, "ready", "render"
        )
        .len()
            == 1));
        // The core freezes: vcore_stale, and the render is left alone.
        drop(core);
        assert!(run_until(&mut s, Duration::from_secs(5), |ev| {
            ev.iter().any(|l| l.contains("\"alarm\":\"vcore_stale\""))
        }));
        cleanup(&mut s, &p);
    }
}
