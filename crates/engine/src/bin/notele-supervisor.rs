//! `notele-supervisor`: spawns, watches and restarts control and the
//! renders; watches the video cores (SPEC §3.3, card M4-05, D-068).
//!
//! ```text
//! notele-supervisor --config <path> [--check] [--seconds <n>]
//! notele-supervisor clock
//! notele-supervisor sample --prefix <p> --channel <c> --out <file.csv>
//!                          [--period-ms 10] [--seconds <n>]
//! notele-supervisor stand-in --role render|control --prefix <p> [--channel <c>]
//!                            [--beat-ms 10] [--silent] [--exit-after-ms <n>]
//! ```
//!
//! Run under `notele-supervisor.service` (`Type=notify`, `WatchdogSec=3`):
//! it runs until killed; `--seconds` ends it after that long, killing its
//! children (tests). `--check` reads the configuration, checks that every
//! program it names is executable, prints what it found and exits.
//!
//! `clock` prints `CLOCK_MONOTONIC` in nanoseconds, the clock of every
//! heartbeat and event (the crash test stamps its signals with it).
//! `sample` records the channel's heartbeats ([`notele_engine::supervisor::sample`]).
//! `stand-in` is a fake child for the supervisor's tests and drills
//! ([`notele_engine::supervisor::standin`]).
//!
//! Exit 0 on a normal end; 2 on a usage or configuration error.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use notele_core::ChannelId;
use notele_engine::supervisor::config::SupervisorConfig;
use notele_engine::supervisor::standin::{self, StandIn};
use notele_engine::supervisor::{run, sample};
use notele_ipc::ProcessRole;

const USAGE: &str = "usage: notele-supervisor --config <path> [--check] [--seconds <n>]\n       notele-supervisor clock\n       notele-supervisor sample --prefix <p> --channel <c> --out <file.csv> [--period-ms 10] [--seconds <n>]\n       notele-supervisor stand-in --role render|control --prefix <p> [--channel <c>] [--beat-ms 10] [--silent] [--exit-after-ms <n>]";

fn number(flag: &str, v: Option<String>) -> Result<u64, String> {
    let v = v.ok_or(format!("{flag} needs a number"))?;
    v.parse::<u64>().map_err(|e| format!("{flag} {v}: {e}"))
}

fn channel(v: u64) -> Result<ChannelId, String> {
    u16::try_from(v)
        .map(ChannelId)
        .map_err(|_| format!("--channel {v}: 0 to 65535"))
}

fn supervise(args: &[String]) -> Result<(), String> {
    let mut config = None;
    let mut check = false;
    let mut seconds = None;
    let mut it = args.iter().cloned();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config = Some(PathBuf::from(it.next().ok_or("--config needs a path")?)),
            "--check" => check = true,
            "--seconds" => seconds = Some(number("--seconds", it.next())?),
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    let path = config.ok_or_else(|| format!("--config is required\n{USAGE}"))?;
    let cfg = SupervisorConfig::load(&path).map_err(|e| e.to_string())?;
    if check {
        let problems = cfg.check_programs();
        println!(
            "config ok: shm prefix {}, channels {:?}, start grace {} ms, events file {}, control {}, render {}",
            cfg.shm_prefix,
            cfg.channels.iter().map(|c| c.0).collect::<Vec<_>>(),
            cfg.start_grace_ms,
            cfg.events_file
                .as_ref()
                .map_or("none".to_owned(), |p| p.display().to_string()),
            cfg.control_argv.join(" "),
            cfg.render_argv
                .as_ref()
                .map_or("none".to_owned(), |a| a.join(" "))
        );
        if !problems.is_empty() {
            return Err(problems.join("\n"));
        }
        return Ok(());
    }
    run(cfg, seconds)
}

fn sample_cmd(args: &[String]) -> Result<(), String> {
    let (mut prefix, mut ch, mut out, mut period, mut seconds) = (None, None, None, 10, None);
    let mut it = args.iter().cloned();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--prefix" => prefix = Some(it.next().ok_or("--prefix needs a value")?),
            "--channel" => ch = Some(channel(number("--channel", it.next())?)?),
            "--out" => out = Some(PathBuf::from(it.next().ok_or("--out needs a path")?)),
            "--period-ms" => period = number("--period-ms", it.next())?.max(1),
            "--seconds" => seconds = Some(number("--seconds", it.next())?),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    sample::sample(
        &prefix.ok_or("sample: --prefix is required")?,
        ch.ok_or("sample: --channel is required")?,
        Duration::from_millis(period),
        &out.ok_or("sample: --out is required")?,
        seconds,
    )
}

fn stand_in(args: &[String]) -> Result<(), String> {
    let mut s = StandIn {
        role: ProcessRole::Render,
        prefix: String::new(),
        channel: None,
        beat: Duration::from_millis(10),
        silent: false,
        exit_after: None,
    };
    let mut it = args.iter().cloned();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--role" => {
                s.role = match it.next().as_deref() {
                    Some("render") => ProcessRole::Render,
                    Some("control") => ProcessRole::Control,
                    _ => return Err("--role: render or control".to_owned()),
                }
            }
            "--prefix" => s.prefix = it.next().ok_or("--prefix needs a value")?,
            "--channel" => s.channel = Some(channel(number("--channel", it.next())?)?),
            "--beat-ms" => s.beat = Duration::from_millis(number("--beat-ms", it.next())?.max(1)),
            "--silent" => s.silent = true,
            "--exit-after-ms" => {
                s.exit_after = Some(Duration::from_millis(number("--exit-after-ms", it.next())?))
            }
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if s.role == ProcessRole::Control {
        s.channel = None;
    }
    standin::run(&s)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = match args.first().map(String::as_str) {
        Some("clock") if args.len() == 1 => {
            println!("{}", notele_ipc::now().0);
            Ok(())
        }
        Some("sample") => sample_cmd(&args[1..]),
        Some("stand-in") => match stand_in(&args[1..]) {
            // A stand-in that ran out its time exits 3, like a crash.
            Ok(()) => return ExitCode::from(3),
            Err(e) => Err(e),
        },
        _ => supervise(&args),
    };
    match r {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("notele-supervisor: {e}");
            ExitCode::from(2)
        }
    }
}
