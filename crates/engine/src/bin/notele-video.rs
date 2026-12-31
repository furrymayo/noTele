//! `notele-video`: the video core process (SPEC §3.2, card M4-02).
//!
//! ```text
//! notele-video --config <path> [--frames <n>] [--report-dir <dir>]
//!              [--ndi-source <name or ndi://host:port>]
//! notele-video --ndi-list [--wait-ms <n>]
//! notele-video --control <socket> status|rt|list|select <source>|deselect|mix-on|mix-off
//! ```
//!
//! `--ndi-source` selects the live input's first sender (`input.kind =
//! "ndi"`; SPEC §12.3), overriding `input.source`. `--ndi-list` prints the
//! senders discovery finds and exits (card M4-07); without the NDI runtime
//! it prints why and exits 2. Both need a build with `--features ndi`.
//!
//! `--control` is a one-shot client of a running core's control socket
//! (SPEC §13.4): `status` prints `key=value` lines (run, state, mix,
//! input signal, the counters); `list` prints the senders discovery found
//! (`name<TAB>address`, one per line); `select` re-selects the live input's
//! sender without restarting the core and prints the status; `deselect`
//! closes the receiver (no signal); `mix-on`/`mix-off` toggle the layer
//! mix (`mix-off` is emergency clean). Exit 0 when the core answered OK,
//! 1 when it refused (the reason is printed), 2 on a usage or connect error.
//!
//! A run exits 0 when it completed and, if a check sink ran, every frame
//! passed; 1 when a check failed; 2 on a configuration or start error.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use notele_engine::video::config::Config;
use notele_engine::video::control::{self, command, result};
use notele_engine::video::core::{VideoCore, io_from_config};

struct Args {
    config: Option<PathBuf>,
    frames: Option<u64>,
    report_dir: Option<PathBuf>,
    ndi_source: Option<String>,
    ndi_list: bool,
    wait_ms: u64,
    control: Option<(PathBuf, Vec<String>)>,
}

const USAGE: &str = "usage: notele-video --config <path> [--frames <n>] [--report-dir <dir>] [--ndi-source <name or ndi://host:port>]\n       notele-video --ndi-list [--wait-ms <n>]\n       notele-video --control <socket> status|rt|list|select <source>|deselect|mix-on|mix-off";

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        config: None,
        frames: None,
        report_dir: None,
        ndi_source: None,
        ndi_list: false,
        wait_ms: 3000,
        control: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => {
                args.config = Some(PathBuf::from(it.next().ok_or("--config needs a path")?))
            }
            "--frames" => {
                let v = it.next().ok_or("--frames needs a number")?;
                args.frames = Some(v.parse::<u64>().map_err(|e| format!("--frames {v}: {e}"))?);
            }
            "--report-dir" => {
                args.report_dir = Some(PathBuf::from(
                    it.next().ok_or("--report-dir needs a directory")?,
                ))
            }
            "--ndi-source" => {
                args.ndi_source = Some(
                    it.next()
                        .ok_or("--ndi-source needs a sender name or ndi://host:port")?,
                )
            }
            "--ndi-list" => args.ndi_list = true,
            "--wait-ms" => {
                let v = it.next().ok_or("--wait-ms needs a number")?;
                args.wait_ms = v
                    .parse::<u64>()
                    .map_err(|e| format!("--wait-ms {v}: {e}"))?;
            }
            "--control" => {
                let sock = it.next().ok_or("--control needs a socket path")?;
                // The rest of the line is the command.
                let rest: Vec<String> = it.by_ref().collect();
                args.control = Some((PathBuf::from(sock), rest));
            }
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if !args.ndi_list && args.control.is_none() && args.config.is_none() {
        return Err(format!("--config is required\n{USAGE}"));
    }
    Ok(args)
}

/// `--ndi-list`: discovery, printed one sender per line as `name\taddress`.
#[cfg(feature = "ndi")]
fn ndi_list(wait: Duration) -> Result<(), String> {
    use notele_io::ndi::{Availability, availability, list_senders};
    match availability() {
        Availability::Unavailable(why) => return Err(format!("NDI unavailable: {why}")),
        Availability::Available { plugin_version } => {
            eprintln!(
                "NDI available (GStreamer plugin {plugin_version}); discovering for {wait:?}"
            );
        }
    }
    let senders = list_senders(wait).map_err(|e| e.to_string())?;
    if senders.is_empty() {
        eprintln!(
            "no NDI senders found (discovery may not cross subnets: give --ndi-source ndi://host:port by hand)"
        );
    }
    for s in &senders {
        println!("{}\t{}", s.name, s.address);
    }
    Ok(())
}

#[cfg(not(feature = "ndi"))]
fn ndi_list(_wait: Duration) -> Result<(), String> {
    Err("--ndi-list: built without the `ndi` feature (cargo ... --features ndi)".to_owned())
}

/// `--control`: one request to a running core. `Ok(false)` = the core
/// refused it.
fn control_client(sock: &std::path::Path, words: &[String]) -> Result<bool, String> {
    let usage = || format!("--control: expected a command\n{USAGE}");
    let (cmd, arg): (u8, Option<&str>) = match words {
        [c] if c == "status" => (command::STATUS, None),
        [c] if c == "rt" => (command::RT_STATUS, None),
        [c] if c == "list" => (command::LIST_SOURCES, None),
        [c, s] if c == "select" => (command::SELECT_SOURCE, Some(s.as_str())),
        [c] if c == "deselect" => (command::SELECT_SOURCE, Some("")),
        [c] if c == "mix-on" => (command::MIX_ENABLE, None),
        [c] if c == "mix-off" => (command::MIX_DISABLE, None),
        _ => return Err(usage()),
    };
    // A list may wait for discovery (LIST_WAIT) on a core that has not
    // listed yet.
    let timeout = control::LIST_WAIT + Duration::from_secs(3);
    let r = control::request_once(sock, cmd, arg, timeout)?;
    match r.result {
        result::OK => {
            if let Some(list) = &r.sources {
                if list.is_empty() {
                    eprintln!("no senders found");
                }
                for (name, address) in list {
                    println!("{name}\t{address}");
                }
            }
            if let Some(s) = &r.status {
                print!("{}", control::status_text(s));
            }
            if let Some(rt) = &r.rt {
                print!("{}", control::rt_text(rt));
            }
            Ok(true)
        }
        result::NOT_AVAILABLE => {
            eprintln!("not available: this core's input has no selectable sources");
            Ok(false)
        }
        result::BAD_REQUEST => {
            eprintln!("the core did not understand the request");
            Ok(false)
        }
        _ => {
            eprintln!(
                "refused: {}",
                r.text.as_deref().unwrap_or("(no reason given)")
            );
            Ok(false)
        }
    }
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    if let Some((sock, words)) = &args.control {
        return control_client(sock, words);
    }
    if args.ndi_list {
        ndi_list(Duration::from_millis(args.wait_ms))?;
        return Ok(true);
    }
    let path = args.config.ok_or(USAGE)?;
    let mut cfg = Config::load(&path).map_err(|e| e.to_string())?;
    if let Some(f) = args.frames {
        cfg.frames = f;
    }
    if let Some(d) = args.report_dir {
        cfg.report.dir = Some(d);
    }
    if let Some(s) = args.ndi_source {
        cfg.input.source = Some(s);
    }
    cfg.validate(&path.to_string_lossy())
        .map_err(|e| e.to_string())?;
    let io = io_from_config(&cfg).map_err(|e| e.to_string())?;
    let core = VideoCore::start(&cfg, io).map_err(|e| e.to_string())?;
    let summary = core.wait().map_err(|e| e.to_string())?;
    if let Some(dir) = &cfg.report.dir {
        summary
            .write_files(dir)
            .map_err(|e| format!("writing the report to {}: {e}", dir.display()))?;
        println!("report: {}", dir.display());
    }
    print!("{}", summary.text());
    Ok(summary.passed())
}

fn main() -> ExitCode {
    match run() {
        Ok(true) => ExitCode::from(0),
        Ok(false) => {
            eprintln!("notele-video: a check failed or the core refused the command");
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("notele-video: {e}");
            ExitCode::from(2)
        }
    }
}
