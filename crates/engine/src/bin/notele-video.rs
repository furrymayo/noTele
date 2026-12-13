//! `notele-video`: the video core process (SPEC §3.2, card M4-02).
//!
//! ```text
//! notele-video --config <path> [--frames <n>] [--report-dir <dir>]
//!              [--ndi-source <name or ndi://host:port>]
//! notele-video --ndi-list [--wait-ms <n>]
//! ```
//!
//! `--ndi-source` selects the live input's first sender (`input.kind =
//! "ndi"`; SPEC §12.3), overriding `input.source`. `--ndi-list` prints the
//! senders discovery finds and exits (card M4-07); without the NDI runtime
//! it prints why and exits 2. Both need a build with `--features ndi`.
//!
//! Exit 0 when the run completed and, if a check sink ran, every frame
//! passed; 1 when a check failed; 2 on a configuration or start error.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

use notele_engine::video::config::Config;
use notele_engine::video::core::{VideoCore, io_from_config};

struct Args {
    config: Option<PathBuf>,
    frames: Option<u64>,
    report_dir: Option<PathBuf>,
    ndi_source: Option<String>,
    ndi_list: bool,
    wait_ms: u64,
}

const USAGE: &str = "usage: notele-video --config <path> [--frames <n>] [--report-dir <dir>] [--ndi-source <name or ndi://host:port>]\n       notele-video --ndi-list [--wait-ms <n>]";

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        config: None,
        frames: None,
        report_dir: None,
        ndi_source: None,
        ndi_list: false,
        wait_ms: 3000,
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
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    if !args.ndi_list && args.config.is_none() {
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

fn run() -> Result<bool, String> {
    let args = parse_args()?;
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
            eprintln!("notele-video: a check failed");
            ExitCode::from(1)
        }
        Err(e) => {
            eprintln!("notele-video: {e}");
            ExitCode::from(2)
        }
    }
}
