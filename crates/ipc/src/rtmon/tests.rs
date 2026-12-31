use super::fake::FakeRt;
use super::*;
use crate::wire::{from_slice, to_vec};

const PID: u64 = 100;
const ME: u64 = 101;

fn core_cfg(required: bool, external: &[&str]) -> MonitorConfig {
    MonitorConfig {
        prefix: "notele-video",
        thread_name: "notele-rtw".into(),
        policy: Policy::Rtkit,
        required,
        own: ["notele-cap", "notele-mix", "notele-out"]
            .iter()
            .map(|n| OwnSpec {
                name: (*n).into(),
                want: 20,
            })
            .collect(),
        external: external.iter().map(|s| (*s).to_owned()).collect(),
        external_want: 19,
        fault: None,
    }
}

/// Own threads 1..=3 registered as granted (tids 201..=203, running RR 20).
fn regs_granted(fake: &FakeRt) -> Vec<OnceLock<OwnReg>> {
    (0..3u64)
        .map(|i| {
            let tid = 201 + i;
            fake.spawn(tid, ["notele-cap", "notele-mix", "notele-out"][i as usize]);
            fake.with(|s| s.sched.insert(tid, (SCHED_RR, 20)));
            let l = OnceLock::new();
            let _ = l.set(OwnReg {
                tid,
                sched_ok: true,
                others_ok: true,
                detail: "rtkit rr ok; pin not requested; lock_memory not requested".into(),
            });
            l
        })
        .collect()
}

fn outcome(r: &RtReport, name: &str, tid: u64) -> Option<Outcome> {
    r.threads
        .iter()
        .find(|t| t.name == name && t.tid == tid)
        .map(|t| t.outcome)
}

/// R1: the core's own grants hold and an input grant is refused: the
/// report is `incomplete` whether or not `require` is set; `required`
/// only says what control does with it.
#[test]
fn own_granted_and_input_refused_is_incomplete_in_both_modes() {
    for required in [true, false] {
        let fake = FakeRt::new(PID);
        let regs = regs_granted(&fake);
        fake.spawn(501, "ndir:video");
        fake.with(|s| {
            s.refuse.insert(501);
        });
        let mut m = Monitor::new(
            core_cfg(required, &["ndir:video"]),
            PID,
            Some(ME),
            fake.now(),
        );
        let r = m.pass(&*fake, &regs).clone();
        assert_eq!(r.state, State::Incomplete, "{r:?}");
        assert_eq!(r.required, required);
        assert_eq!(outcome(&r, "notele-cap", 201), Some(Outcome::Granted));
        assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Refused));
        let lines = fake.take_lines();
        assert!(
            lines
                .iter()
                .any(|l| l
                    .starts_with("notele-video: rt: thread ndir:video tid 501 refused - rtkit:")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("notele-video: rt: state incomplete - policy rtkit")),
            "{lines:?}"
        );
        assert!(
            !lines.iter().any(|l| l.contains("state complete")),
            "{lines:?}"
        );
    }
}

/// The three own outcomes are logged on the first pass after they
/// register, not at stop (the review's 3.092 s proof).
#[test]
fn own_outcomes_are_logged_as_soon_as_they_register() {
    let fake = FakeRt::new(PID);
    let regs: Vec<OnceLock<OwnReg>> = (0..3).map(|_| OnceLock::new()).collect();
    let mut m = Monitor::new(core_cfg(false, &[]), PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &regs).state, State::Starting);
    let lines = fake.take_lines();
    assert_eq!(
        lines,
        vec![
            "notele-video: rt: state starting - policy rtkit, not required; 0 granted, 3 pending"
                .to_owned()
        ]
    );
    let _ = regs[0].set(OwnReg {
        tid: 201,
        sched_ok: false,
        others_ok: true,
        detail: "rtkit rr unsupported; pin not requested; lock_memory not requested".into(),
    });
    fake.spawn(201, "notele-cap");
    fake.advance(PERIOD);
    m.pass(&*fake, &regs);
    let lines = fake.take_lines();
    assert!(
        lines.contains(
            &"notele-video: rt: thread notele-cap tid 201 refused - rtkit rr unsupported; pin not requested; lock_memory not requested"
                .to_owned()
        ),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("notele-video: rt: state incomplete")),
        "{lines:?}"
    );
}

/// A thread that ends while it is being asked is `exited`, not refused,
/// and does not make the process incomplete by itself.
#[test]
fn a_thread_that_exits_mid_request_is_exited_not_refused() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    fake.spawn(502, "ndir:video");
    fake.with(|s| {
        s.vanish_on_request.insert(502);
    });
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Granted));
    assert_eq!(outcome(&r, "ndir:video", 502), Some(Outcome::Exited));
    assert_eq!(r.state, State::Complete, "{r:?}");
    let lines = fake.take_lines();
    assert!(
        lines.iter().any(|l| l.starts_with(
            "notele-video: rt: thread ndir:video tid 502 exited - ended during the request"
        )),
        "{lines:?}"
    );
    // Gone from the next report; not asked again.
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(outcome(&r, "ndir:video", 502), None);
    assert_eq!(
        fake.with(|s| s.requests.iter().filter(|(t, _)| *t == 502).count()),
        1
    );
}

/// R3: the monitor's own thread and the main thread are never selected,
/// even when their names match; nor is any `notele*` thread.
#[test]
fn own_tid_main_thread_and_reserved_names_are_never_selected() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(ME, "ndir:video");
    fake.spawn(PID, "ndir:video");
    fake.spawn(600, "notele-rtw");
    let mut cfg = core_cfg(false, &["ndir:video", "notele-rtw"]);
    cfg.own.clear();
    let mut m = Monitor::new(cfg, PID, Some(ME), fake.now());
    for _ in 0..3 {
        m.pass(&*fake, &[]);
        fake.advance(PERIOD);
    }
    assert!(
        fake.with(|s| s.requests.is_empty()),
        "{:?}",
        fake.with(|s| s.requests.clone())
    );
    let r = m.report();
    // The reserved name was dropped from the request; the other is pending.
    assert!(r.threads.iter().all(|t| t.name != "notele-rtw"), "{r:?}");
    assert_eq!(outcome(r, "ndir:video", 0), Some(Outcome::Pending));
    drop(regs);
}

#[test]
fn only_allowlisted_names_are_eligible() {
    for n in CORE_INPUT_THREADS {
        assert_eq!(check_eligible(n, CORE_INPUT_THREADS), Ok(()));
    }
    for n in RENDER_DRIVER_THREADS {
        assert_eq!(check_eligible(n, RENDER_DRIVER_THREADS), Ok(()));
    }
    let e = check_eligible("notele-rtw", CORE_INPUT_THREADS).unwrap_err();
    assert!(e.contains("reserved"), "{e}");
    let e = check_eligible("notele-render-i", RENDER_DRIVER_THREADS).unwrap_err();
    assert!(e.contains("reserved"), "{e}");
    let e = check_eligible("gst-worker", CORE_INPUT_THREADS).unwrap_err();
    assert!(
        e.contains("\"ndir:video\", \"ndisrc:src\", \"ndir:conn\"")
            && e.contains("needs a measurement and a code change"),
        "{e}"
    );
    assert!(check_eligible("[vkps] Update", CORE_INPUT_THREADS).is_err());
}

/// Names: missing when never seen within 10 s; pending (starting) before.
/// Never complete while one is missing.
#[test]
fn a_name_never_seen_is_missing_after_10_s() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    let mut t = Duration::ZERO;
    while t < FIRST_SEEN_WITHIN {
        let r = m.pass(&*fake, &regs);
        assert_eq!(r.state, State::Starting, "at {t:?}");
        assert_ne!(r.state, State::Complete);
        fake.advance(PERIOD);
        t += PERIOD;
    }
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Incomplete);
    assert_eq!(outcome(&r, "ndir:video", 0), Some(Outcome::Missing));
    let lines = fake.take_lines();
    assert_eq!(
        lines
            .iter()
            .filter(|l| l.contains("thread ndir:video tid 0 missing"))
            .count(),
        1,
        "{lines:?}"
    );
}

/// A name seen, granted, then gone (an NDI source outage removes
/// `ndir:conn`): no thread runs unprotected, so it is one `exited` entry
/// (tid 0) that leaves the process complete however long it lasts, logged
/// once; a new thread of the name is asked at once and granted.
#[test]
fn a_seen_name_that_is_gone_is_exited_and_stays_complete() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:conn");
    let mut m = Monitor::new(core_cfg(true, &["ndir:conn"]), PID, Some(ME), fake.now());
    fake.advance(Duration::from_secs(12));
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.take_lines();
    let transitions = m.report().transitions;
    fake.end(501);
    for _ in 0..60 {
        fake.advance(PERIOD);
        let r = m.pass(&*fake, &regs);
        assert_eq!(r.state, State::Complete);
    }
    let r = m.report().clone();
    let e = r.threads.iter().find(|t| t.name == "ndir:conn").unwrap();
    assert_eq!((e.tid, e.outcome), (0, Outcome::Exited), "{r:?}");
    assert_eq!(e.detail, "gone since 12.0 s; asked again when it reappears");
    assert_eq!(r.transitions, transitions, "no state change");
    let lines = fake.take_lines();
    assert_eq!(
        lines,
        vec![
            "notele-video: rt: thread ndir:conn tid 0 exited - gone since 12.0 s; asked again when it reappears".to_owned(),
            "notele-video: rt: thread ndir:conn tid 501 exited - the thread ended (was granted)".to_owned(),
        ]
    );
    // Back with a new thread: asked at once, granted, still complete.
    fake.spawn(502, "ndir:conn");
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(outcome(&r, "ndir:conn", 502), Some(Outcome::Granted));
    assert_eq!(outcome(&r, "ndir:conn", 0), None);
    assert_eq!(r.state, State::Complete);
    assert!(fake.with(|s| s.requests.contains(&(502, 19))));
    assert_eq!(
        fake.take_lines(),
        vec!["notele-video: rt: thread ndir:conn tid 502 granted - rr 19".to_owned()]
    );
}

/// Verification: a granted thread that no longer runs its grant is lost
/// (external and own); the process is incomplete until the regrant, which
/// comes 20 s later (rtkit's canary demotes every real-time thread and
/// keeps granting afterwards) and is logged as a transition.
#[test]
fn a_lost_grant_is_asked_again_after_20_s_and_regranted() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.take_lines();
    // rtkit's canary demotes every real-time thread.
    fake.with(|s| {
        s.sched.insert(501, (0, 0));
        s.sched.insert(202, (0, 0));
    });
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Lost));
    assert_eq!(outcome(&r, "notele-mix", 202), Some(Outcome::Lost));
    assert_eq!(r.state, State::Incomplete);
    let lines = fake.take_lines();
    assert!(
        lines.iter().any(|l| l.starts_with(
            "notele-video: rt: thread ndir:video tid 501 lost - now runs policy 0 priority 0"
        )),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("notele-video: rt: thread notele-mix tid 202 lost - ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("notele-video: rt: state incomplete - ")),
        "{lines:?}"
    );
    let asked = |t: u64| fake.with(|s| s.requests.iter().filter(|(x, _)| *x == t).count());
    let (a501, a202) = (asked(501), asked(202));
    // Not before 20 s: still incomplete, nothing asked, nothing logged.
    let mut t = Duration::ZERO;
    while t + PERIOD < RETRY_AFTER {
        fake.advance(PERIOD);
        t += PERIOD;
        assert_eq!(m.pass(&*fake, &regs).state, State::Incomplete, "at {t:?}");
    }
    assert_eq!((asked(501), asked(202)), (a501, a202));
    assert!(fake.take_lines().is_empty());
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!((asked(501), asked(202)), (a501 + 1, a202 + 1));
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Granted));
    assert_eq!(outcome(&r, "notele-mix", 202), Some(Outcome::Granted));
    assert_eq!(r.state, State::Complete);
    let lines = fake.take_lines();
    assert_eq!(
        lines,
        vec![
            "notele-video: rt: thread notele-mix tid 202 granted - rr 20 (asked again by the monitor)".to_owned(),
            "notele-video: rt: thread ndir:video tid 501 granted - rr 19".to_owned(),
            "notele-video: rt: state complete - policy rtkit, required; 4 granted".to_owned(),
        ]
    );
}

/// A lost grant asked again and refused stays incomplete (refused), and is
/// asked again 20 s later.
#[test]
fn a_lost_grant_refused_again_stays_incomplete() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:conn");
    let mut m = Monitor::new(core_cfg(true, &["ndir:conn"]), PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.with(|s| {
        s.sched.insert(501, (0, 0));
        s.sched.insert(203, (0, 0));
        s.refuse_all = true;
    });
    fake.advance(PERIOD);
    assert_eq!(m.pass(&*fake, &regs).state, State::Incomplete);
    fake.advance(RETRY_AFTER);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Incomplete);
    assert_eq!(outcome(&r, "ndir:conn", 501), Some(Outcome::Refused));
    assert_eq!(outcome(&r, "notele-out", 203), Some(Outcome::Refused));
    let n = fake.with(|s| s.requests.len());
    fake.advance(RETRY_AFTER);
    assert_eq!(m.pass(&*fake, &regs).state, State::Incomplete);
    assert_eq!(fake.with(|s| s.requests.len()), n + 2, "asked again, both");
}

/// An own thread that ends while the process runs is a lost protected
/// thread: incomplete, logged once. One that marked the end of its run
/// first is not.
#[test]
fn an_own_thread_that_exits_is_incomplete() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    let ended: Vec<AtomicBool> = (0..3).map(|_| AtomicBool::new(false)).collect();
    let mut m = Monitor::new(core_cfg(true, &[]), PID, Some(ME), fake.now());
    assert_eq!(m.pass_with(&*fake, &regs, &ended).state, State::Complete);
    fake.take_lines();
    fake.end(202);
    fake.advance(PERIOD);
    let r = m.pass_with(&*fake, &regs, &ended).clone();
    assert_eq!(outcome(&r, "notele-mix", 202), Some(Outcome::Exited));
    assert_eq!(r.state, State::Incomplete);
    assert!(
        r.summary().contains("notele-mix tid 202 exited"),
        "{}",
        r.summary()
    );
    for _ in 0..4 {
        fake.advance(PERIOD);
        assert_eq!(m.pass_with(&*fake, &regs, &ended).state, State::Incomplete);
    }
    let lines = fake.take_lines();
    assert_eq!(
        lines,
        vec![
            "notele-video: rt: thread notele-mix tid 202 exited - the thread ended while the process runs: a protected thread is gone".to_owned(),
            "notele-video: rt: state incomplete - policy rtkit, required; 2 granted, 1 exited (notele-mix tid 202 exited)".to_owned(),
        ]
    );
    // The end of a run: each thread marks it, then exits.
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    let mut m = Monitor::new(core_cfg(true, &[]), PID, Some(ME), fake.now());
    assert_eq!(m.pass_with(&*fake, &regs, &ended).state, State::Complete);
    for (i, tid) in [201, 202, 203].into_iter().enumerate() {
        ended[i].store(true, Ordering::Release);
        fake.end(tid);
    }
    fake.advance(PERIOD);
    let r = m.pass_with(&*fake, &regs, &ended).clone();
    assert!(
        r.threads.iter().all(|t| t.outcome == Outcome::Exited),
        "{r:?}"
    );
    assert_ne!(r.state, State::Incomplete);
}

/// A refused thread that still exists is asked again after 20 s, not
/// before; the own threads' refused scheduling too (rtkit only).
#[test]
fn a_refused_thread_is_asked_again_after_20_s() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    // Own notele-out was refused at its own request.
    let mut regs = regs;
    regs[2] = OnceLock::new();
    let _ = regs[2].set(OwnReg {
        tid: 203,
        sched_ok: false,
        others_ok: true,
        detail: "rtkit rr denied: rate limit".into(),
    });
    fake.with(|s| {
        s.sched.remove(&203);
        s.refuse_all = true;
    });
    fake.spawn(501, "ndisrc:src");
    let mut m = Monitor::new(core_cfg(true, &["ndisrc:src"]), PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &regs).state, State::Incomplete);
    let asked = |t: u64| fake.with(|s| s.requests.iter().filter(|(x, _)| *x == t).count());
    assert_eq!((asked(501), asked(203)), (1, 0));
    let mut t = Duration::ZERO;
    while t + PERIOD < RETRY_AFTER {
        fake.advance(PERIOD);
        t += PERIOD;
        m.pass(&*fake, &regs);
    }
    assert_eq!((asked(501), asked(203)), (1, 0), "not before 20 s");
    fake.with(|s| s.refuse_all = false);
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!((asked(501), asked(203)), (2, 1));
    assert_eq!(outcome(&r, "ndisrc:src", 501), Some(Outcome::Granted));
    assert_eq!(outcome(&r, "notele-out", 203), Some(Outcome::Granted));
    assert_eq!(r.state, State::Complete);
}

/// One line per transition; a persisting incomplete state is repeated
/// every 60 s, and nothing else is.
#[test]
fn transitions_are_logged_once_and_reminded_every_60_s() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    fake.with(|s| {
        s.refuse.insert(501);
    });
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    m.pass(&*fake, &regs);
    let first = fake.take_lines();
    // Three own granted, one refused, the state.
    assert_eq!(first.len(), 5, "{first:?}");
    let mut lines = Vec::new();
    for _ in 0..(150_000 / PERIOD.as_millis() as u64) {
        fake.advance(PERIOD);
        m.pass(&*fake, &regs);
        lines.extend(fake.take_lines());
    }
    // 150 s: retries at 20 s steps stay refused (no new line), reminders at
    // 60 s and 120 s.
    let reminders: Vec<&String> = lines.iter().filter(|l| l.contains("reminder")).collect();
    assert_eq!(reminders.len(), 2, "{lines:?}");
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(
        reminders[0].starts_with("notele-video: rt: state incomplete - reminder, for 60 s"),
        "{}",
        reminders[0]
    );
}

#[test]
fn nothing_requested_is_off() {
    let fake = FakeRt::new(PID);
    let mut cfg = core_cfg(false, &[]);
    cfg.own.clear();
    cfg.policy = Policy::None;
    let mut m = Monitor::new(cfg, PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &[]).state, State::Off);
}

/// An own thread that never registers is missing after 10 s.
#[test]
fn an_own_thread_that_never_registers_is_missing() {
    let fake = FakeRt::new(PID);
    let regs: Vec<OnceLock<OwnReg>> = (0..3).map(|_| OnceLock::new()).collect();
    let mut m = Monitor::new(core_cfg(false, &[]), PID, Some(ME), fake.now());
    fake.advance(FIRST_SEEN_WITHIN);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Incomplete);
    assert!(
        r.threads.iter().all(|t| t.outcome == Outcome::Missing),
        "{r:?}"
    );
}

/// The SIGXCPU count is reported and logged when it changes; the limit is
/// ensured every pass.
#[test]
fn xcpu_is_reported_and_the_limit_ensured_every_pass() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    let mut m = Monitor::new(core_cfg(false, &[]), PID, Some(ME), fake.now());
    m.pass(&*fake, &regs);
    fake.take_lines();
    fake.with(|s| s.xcpu = 2);
    fake.advance(PERIOD);
    assert_eq!(m.pass(&*fake, &regs).xcpu, 2);
    let lines = fake.take_lines();
    assert!(
        lines[0].starts_with("notele-video: rt: xcpu count 2: a real-time thread ran 100 ms"),
        "{lines:?}"
    );
    assert_eq!(fake.with(|s| s.ensures), 2);
}

#[test]
fn report_round_trips_and_is_bounded() {
    let r = RtReport {
        policy: Policy::Rtkit,
        required: true,
        state: State::Incomplete,
        threads: vec![
            ThreadReport {
                name: "notele-cap".into(),
                tid: 7,
                want: 20,
                outcome: Outcome::Granted,
                detail: "rtkit rr ok".into(),
            },
            ThreadReport {
                name: "[vkps] Update".into(),
                tid: 0,
                want: 9,
                outcome: Outcome::Missing,
                detail: String::new(),
            },
        ],
        xcpu: 3,
        transitions: 4,
    };
    assert_eq!(from_slice::<RtReport>(&to_vec(&r)).unwrap(), r);
    for o in [
        Outcome::Granted,
        Outcome::Refused,
        Outcome::Missing,
        Outcome::Lost,
        Outcome::Exited,
        Outcome::Pending,
    ] {
        assert_eq!(Outcome::from_code(o.code()), Some(o));
    }
    assert_eq!(
        from_slice::<RtReport>(&to_vec(&RtReport::off())).unwrap(),
        RtReport::off()
    );
    // Encoding clips: 40 threads go out as 32, a long detail as 200 bytes
    // (at a character boundary).
    let mut big = r.clone();
    big.threads = (0..40)
        .map(|i| ThreadReport {
            name: format!("t{i}"),
            tid: i,
            want: 1,
            outcome: Outcome::Pending,
            detail: "é".repeat(150),
        })
        .collect();
    let back = from_slice::<RtReport>(&to_vec(&big)).unwrap();
    assert_eq!(back.threads.len(), MAX_THREADS);
    assert!(back.threads[0].detail.len() <= MAX_DETAIL);
    assert_eq!(back.threads[0].detail.len(), 200);
    // Decoding refuses what the encoder never sends.
    let mut w = Writer::new();
    w.u8(2).bool(true).u8(9).count(0).u64(0).u64(0);
    assert!(from_slice::<RtReport>(w.as_bytes()).is_err());
    let mut w = Writer::new();
    w.u8(2).bool(true).u8(0).count(1);
    w.str("x").u64(1).u32(1).u8(0).str(&"d".repeat(201));
    w.u64(0).u64(0);
    assert!(matches!(
        from_slice::<RtReport>(w.as_bytes()),
        Err(WireError::TooLong(201))
    ));
}

#[test]
fn fault_specs_parse() {
    assert_eq!(
        FaultSpec::parse("spin:150").unwrap(),
        FaultSpec {
            mode: FaultMode::Spin,
            ms: 150,
            for_ms: None
        }
    );
    assert_eq!(
        FaultSpec::parse("sleep:300").unwrap().mode,
        FaultMode::Sleep
    );
    let d = FaultSpec::parse("duty:5:2000").unwrap();
    assert_eq!((d.mode, d.ms, d.for_ms), (FaultMode::Duty, 5, Some(2000)));
    assert_eq!(d.to_string(), "duty:5:2000");
    for bad in [
        "",
        "spin",
        "spin:0",
        "spin:x",
        "spin:10001",
        "duty:5",
        "spin:5:10",
        "burn:5",
        "duty:5:1:2",
    ] {
        assert!(FaultSpec::parse(bad).is_err(), "{bad}");
    }
    assert_eq!(parse_core_fault("mix:spin:50").unwrap().0, "notele-mix");
    assert!(parse_core_fault("render:spin:50").is_err());
    assert!(parse_core_fault("spin").is_err());
    assert!(check_trigger(Path::new("/tmp/x")).is_ok());
    assert!(check_trigger(Path::new("x")).is_err());
}

/// The trigger arms the fault once (the file is removed); the run is
/// logged with its monotonic times.
#[test]
fn a_trigger_arms_the_fault_once_and_the_run_is_logged() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    let cell = FaultCell::new(FaultSpec::parse("sleep:2").unwrap());
    let mut cfg = core_cfg(false, &[]);
    cfg.fault = Some(Fault {
        cell: Arc::clone(&cell),
        thread: "notele-out".into(),
        trigger: PathBuf::from("/run/t"),
    });
    let mut m = Monitor::new(cfg, PID, Some(ME), fake.now());
    m.pass(&*fake, &regs);
    cell.poll();
    assert_eq!(cell.last_run().1, 0, "not armed: nothing runs");
    fake.with(|s| s.triggers.insert(PathBuf::from("/run/t")));
    fake.take_lines();
    m.pass(&*fake, &regs);
    assert!(fake.with(|s| s.triggers.is_empty()), "one shot: removed");
    let lines = fake.take_lines();
    assert_eq!(
        lines,
        vec![
            "notele-video: rt: fault: armed sleep:2 on notele-out (trigger /run/t removed)"
                .to_owned()
        ]
    );
    cell.poll();
    let (start, end) = cell.last_run();
    assert!(end >= start + 2_000_000, "{start} {end}");
    cell.poll();
    assert_eq!(cell.last_run(), (start, end), "runs once per arming");
    m.pass(&*fake, &regs);
    m.pass(&*fake, &regs);
    let lines = fake.take_lines();
    assert_eq!(
        lines,
        vec![format!(
            "notele-video: rt: fault: ran sleep 2 ms on notele-out: start_ns {start} end_ns {end}"
        )]
    );
    // Spin and duty run for their time too.
    for (s, at_least) in [("spin:3", 3_000_000), ("duty:1:4", 4_000_000)] {
        let c = FaultCell::new(FaultSpec::parse(s).unwrap());
        c.arm();
        c.poll();
        let (a, b) = c.last_run();
        assert!(b >= a + at_least, "{s}: {a} {b}");
    }
}

/// The thread: own threads register through the slots, the report reaches
/// the readers and the subscriber, and stop joins.
#[test]
fn the_monitor_thread_reports_to_readers_and_the_subscriber() {
    let fake = FakeRt::new(PID);
    fake.with(|s| s.now = None);
    let (tx, rx) = mpsc::channel();
    let sys: Arc<dyn RtSys> = fake.clone();
    let mut cfg = core_cfg(true, &["ndir:video"]);
    cfg.own.truncate(1);
    let mon = RtMonitor::start(cfg, sys, Some(tx)).unwrap();
    let slots = mon.slots();
    assert_eq!(slots.latest().state, State::Starting);
    let s2 = slots.clone();
    std::thread::Builder::new()
        .name("notele-cap".into())
        .spawn(move || {
            let r = s2.sys().make_current_realtime(20);
            s2.register(0, r.is_ok(), true, "rtkit rr ok".into());
        })
        .unwrap()
        .join()
        .unwrap();
    fake.spawn(501, "ndir:video");
    let t0 = std::time::Instant::now();
    while slots.latest().state != State::Complete {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "{:?}",
            slots.latest()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let got = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(got.required);
    mon.stop();
    // The monitor's own thread was never asked for.
    let me = fake.with(|s| {
        s.tasks
            .iter()
            .find(|t| t.name == "notele-rtw")
            .map(|t| t.tid)
    });
    let requests = fake.with(|s| s.requests.clone());
    assert!(
        me.is_some_and(|me| requests.iter().all(|(t, _)| *t != me)),
        "{requests:?}"
    );
    assert_eq!(requests, vec![(501, 19)]);
}

// ---- F1 (PR #59 re-review): a failed observation never clears the gate ----

const EMFILE: i32 = 24;
const EIO: i32 = 5;
const ESRCH: i32 = 3;

fn count(lines: &[String], pat: &str) -> usize {
    lines.iter().filter(|l| l.contains(pat)).count()
}

/// The reviewer's first reproduction: a refused input thread, then a
/// thread listing that fails (`EMFILE`). The refusal is kept, nothing is
/// taken as ended and the process stays `incomplete` for as long as the
/// listing fails; the error is logged once. When the listing works again
/// the thread is still there and still refused. Positive control: the
/// thread really ending (a listing that was read and lacks it) is `exited`
/// and the process complete.
#[test]
fn a_failed_listing_keeps_a_refused_thread_and_never_completes() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    fake.with(|s| {
        s.refuse.insert(501);
    });
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Incomplete);
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Refused));
    fake.take_lines();
    let transitions = m.report().transitions;
    fake.with(|s| s.tasks_error = Some(EMFILE));
    for _ in 0..(2 * RETRY_AFTER.as_millis() / PERIOD.as_millis()) {
        fake.advance(PERIOD);
        let r = m.pass(&*fake, &regs).clone();
        assert_eq!(r.state, State::Incomplete, "{r:?}");
        assert_eq!(
            outcome(&r, "ndir:video", 501),
            Some(Outcome::Refused),
            "{r:?}"
        );
        assert!(
            r.threads.iter().all(|t| t.outcome != Outcome::Exited),
            "{r:?}"
        );
    }
    assert_eq!(m.report().transitions, transitions, "never left incomplete");
    let requests = fake.with(|s| s.requests.len());
    let lines = fake.take_lines();
    assert_eq!(count(&lines, "rt: thread listing failed: "), 1, "{lines:?}");
    assert!(
        lines.iter().any(|l| l.contains("thread listing failed: ")
            && l.contains(&io::Error::from_raw_os_error(EMFILE).to_string())),
        "{lines:?}"
    );
    // Back: still there, still refused (asked again, it was 40 s).
    fake.with(|s| s.tasks_error = None);
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Incomplete);
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Refused));
    assert_eq!(fake.with(|s| s.requests.len()), requests + 1);
    let lines = fake.take_lines();
    assert_eq!(
        count(&lines, "rt: thread listing works again"),
        1,
        "{lines:?}"
    );
    // Positive control: it really ends.
    fake.end(501);
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Exited));
    assert_eq!(r.state, State::Complete, "{r:?}");
}

/// A grant is not claimed while the listing fails: `unverified`, the
/// process `incomplete`; a listing that works again and a read-back that
/// shows the grant make it `granted` again. A name gone (`exited`, tid 0)
/// is `unverified` while no listing can show it is still gone.
#[test]
fn a_failed_listing_unverifies_grants_until_a_listing_proves_them() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    fake.spawn(601, "ndir:conn");
    let mut m = Monitor::new(
        core_cfg(true, &["ndir:video", "ndir:conn"]),
        PID,
        Some(ME),
        fake.now(),
    );
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.end(601);
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Complete);
    assert_eq!(outcome(&r, "ndir:conn", 0), Some(Outcome::Exited));
    fake.take_lines();
    fake.with(|s| s.tasks_error = Some(EMFILE));
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Incomplete, "{r:?}");
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Unverified));
    assert_eq!(outcome(&r, "ndir:conn", 0), Some(Outcome::Unverified));
    // The own threads' own checks did not fail.
    assert_eq!(outcome(&r, "notele-cap", 201), Some(Outcome::Granted));
    let lines = fake.take_lines();
    assert!(
        lines.iter().any(|l| l.starts_with(
            "notele-video: rt: thread ndir:video tid 501 unverified - the thread listing failed ("
        )),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("notele-video: rt: state incomplete - ")
                && l.contains("2 unverified")),
        "{lines:?}"
    );
    fake.with(|s| s.tasks_error = None);
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Complete, "{r:?}");
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Granted));
    assert_eq!(outcome(&r, "ndir:conn", 0), Some(Outcome::Exited));
    let lines = fake.take_lines();
    assert!(
        lines.contains(
            &"notele-video: rt: thread ndir:video tid 501 granted - rr 19 (verified again)"
                .to_owned()
        ),
        "{lines:?}"
    );
}

/// The reviewer's second reproduction: an own thread granted, then
/// demoted, with its scheduling read-back failing (`EIO`). It is
/// `unverified`, never still `granted`, and the process `incomplete`; the
/// same for an input thread. Positive control: once the read works it
/// shows the loss (`lost`), which is asked again like any loss.
#[test]
fn a_failed_scheduling_read_back_never_keeps_a_grant() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.take_lines();
    fake.with(|s| {
        s.sched.insert(202, (0, 0));
        s.sched.insert(501, (0, 0));
        s.sched_error.insert(202, EIO);
        s.sched_error.insert(501, EIO);
    });
    for _ in 0..10 {
        fake.advance(PERIOD);
        let r = m.pass(&*fake, &regs).clone();
        assert_eq!(r.state, State::Incomplete, "{r:?}");
        assert_eq!(outcome(&r, "notele-mix", 202), Some(Outcome::Unverified));
        assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Unverified));
    }
    let lines = fake.take_lines();
    assert_eq!(
        count(
            &lines,
            "notele-mix tid 202 unverified - the scheduling read-back failed ("
        ),
        1,
        "{lines:?}"
    );
    assert_eq!(
        count(
            &lines,
            "ndir:video tid 501 unverified - the scheduling read-back failed ("
        ),
        1,
        "{lines:?}"
    );
    assert_eq!(
        count(&lines, "rt: scheduling read-back failed: "),
        1,
        "{lines:?}"
    );
    // The read works again and shows the demotion.
    fake.with(|s| s.sched_error.clear());
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Incomplete);
    assert_eq!(outcome(&r, "notele-mix", 202), Some(Outcome::Lost));
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Lost));
    fake.advance(RETRY_AFTER);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Complete, "regranted: {r:?}");
}

/// A failed read-back of a grant that still holds is `unverified` until
/// the next read proves it: then `granted` again and complete.
#[test]
fn an_unverified_grant_proved_again_is_granted() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.with(|s| {
        s.sched_error.insert(203, EMFILE);
        s.sched_error.insert(501, EMFILE);
    });
    fake.advance(PERIOD);
    assert_eq!(m.pass(&*fake, &regs).state, State::Incomplete);
    fake.with(|s| s.sched_error.clear());
    fake.take_lines();
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(r.state, State::Complete, "{r:?}");
    assert_eq!(outcome(&r, "notele-out", 203), Some(Outcome::Granted));
    let lines = fake.take_lines();
    assert!(
        lines.iter().any(|l| l.starts_with(
            "notele-video: rt: thread notele-out tid 203 granted - rtkit rr ok; pin not requested; lock_memory not requested (verified again)"
        )),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("notele-video: rt: state complete")),
        "{lines:?}"
    );
    assert_eq!(
        fake.with(|s| s.requests.len()),
        1,
        "no request: only read again"
    );
}

/// A failed own-thread existence check is `unverified`, not an exit, and
/// not a grant; it is `granted` again when the check and the read work.
#[test]
fn a_failed_own_thread_check_is_unverified_not_exited() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    let ended: Vec<AtomicBool> = (0..3).map(|_| AtomicBool::new(true)).collect();
    let mut m = Monitor::new(core_cfg(true, &[]), PID, Some(ME), fake.now());
    assert_eq!(m.pass_with(&*fake, &regs, &ended).state, State::Complete);
    fake.with(|s| {
        s.exists_error.insert(201, EMFILE);
    });
    fake.advance(PERIOD);
    let r = m.pass_with(&*fake, &regs, &ended).clone();
    assert_eq!(r.state, State::Incomplete, "{r:?}");
    assert_eq!(outcome(&r, "notele-cap", 201), Some(Outcome::Unverified));
    fake.with(|s| s.exists_error.clear());
    fake.advance(PERIOD);
    let r = m.pass_with(&*fake, &regs, &ended).clone();
    assert_eq!(r.state, State::Complete, "{r:?}");
    assert_eq!(outcome(&r, "notele-cap", 201), Some(Outcome::Granted));
}

/// Positive controls: a read-back that finds the thread gone (`ENOENT`, or
/// `ESRCH` for a thread that ended between the open and the read) is an
/// exit: an input thread's leaves the process complete, an own thread's
/// (not marked ended) makes it incomplete as before.
#[test]
fn a_read_back_that_finds_the_thread_gone_is_an_exit() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    fake.spawn(502, "ndir:video");
    let mut m = Monitor::new(core_cfg(true, &["ndir:video"]), PID, Some(ME), fake.now());
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.with(|s| {
        s.sched_error.insert(501, ESRCH);
    });
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(outcome(&r, "ndir:video", 501), Some(Outcome::Exited));
    assert_eq!(r.state, State::Complete, "{r:?}");
    fake.with(|s| {
        s.sched_error.insert(202, ESRCH);
    });
    fake.advance(PERIOD);
    let r = m.pass(&*fake, &regs).clone();
    assert_eq!(outcome(&r, "notele-mix", 202), Some(Outcome::Exited));
    assert_eq!(r.state, State::Incomplete, "{r:?}");
}

/// Bounded logging: a listing failing for 100 s logs its error once, each
/// thread's change once, the state once and the 60 s reminder.
#[test]
fn a_persisting_listing_failure_is_logged_a_bounded_number_of_times() {
    let fake = FakeRt::new(PID);
    let regs = regs_granted(&fake);
    fake.spawn(501, "ndir:video");
    fake.spawn(502, "ndir:conn");
    let mut m = Monitor::new(
        core_cfg(true, &["ndir:video", "ndir:conn"]),
        PID,
        Some(ME),
        fake.now(),
    );
    assert_eq!(m.pass(&*fake, &regs).state, State::Complete);
    fake.take_lines();
    fake.with(|s| s.tasks_error = Some(EMFILE));
    for _ in 0..200 {
        fake.advance(PERIOD);
        assert_eq!(m.pass(&*fake, &regs).state, State::Incomplete);
    }
    let lines = fake.take_lines();
    assert_eq!(lines.len(), 5, "{lines:?}");
    assert_eq!(count(&lines, "rt: thread listing failed: "), 1);
    assert_eq!(count(&lines, " unverified - "), 2);
    assert_eq!(count(&lines, "rt: state incomplete - policy"), 1);
    assert_eq!(count(&lines, "rt: state incomplete - reminder"), 1);
}

/// `unverified` crosses the wire.
#[test]
fn unverified_round_trips() {
    let r = RtReport {
        policy: Policy::Rtkit,
        required: true,
        state: State::Incomplete,
        threads: vec![ThreadReport {
            name: "ndir:video".into(),
            tid: 501,
            want: 19,
            outcome: Outcome::Unverified,
            detail: "the thread listing failed".into(),
        }],
        xcpu: 0,
        transitions: 2,
    };
    assert_eq!(from_slice::<RtReport>(&to_vec(&r)).unwrap(), r);
    assert_eq!(Outcome::Unverified.as_str(), "unverified");
    assert!(Outcome::Unverified.is_bad());
}
