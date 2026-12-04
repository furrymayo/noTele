//! `notele-video`: the video core process (SPEC §3.2, card M4-02).
//!
//! ```text
//! notele-video --config <path> [--frames <n>] [--report-dir <dir>]
//! ```
//!
//! Exit 0 when the run completed and, if a check sink ran, every frame
//! passed; 1 when a check failed; 2 on a configuration or start error.

use std::path::PathBuf;
use std::process::ExitCode;

use notele_engine::video::config::Config;
use notele_engine::video::core::{VideoCore, io_from_config};

struct Args {
    config: PathBuf,
    frames: Option<u64>,
    report_dir: Option<PathBuf>,
}

const USAGE: &str = "usage: notele-video --config <path> [--frames <n>] [--report-dir <dir>]";

fn parse_args() -> Result<Args, String> {
    let mut config = None;
    let mut frames = None;
    let mut report_dir = None;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config = Some(PathBuf::from(it.next().ok_or("--config needs a path")?)),
            "--frames" => {
                let v = it.next().ok_or("--frames needs a number")?;
                frames = Some(v.parse::<u64>().map_err(|e| format!("--frames {v}: {e}"))?);
            }
            "--report-dir" => {
                report_dir = Some(PathBuf::from(
                    it.next().ok_or("--report-dir needs a directory")?,
                ))
            }
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(Args {
        config: config.ok_or_else(|| format!("--config is required\n{USAGE}"))?,
        frames,
        report_dir,
    })
}

fn run() -> Result<bool, String> {
    let args = parse_args()?;
    let mut cfg = Config::load(&args.config).map_err(|e| e.to_string())?;
    if let Some(f) = args.frames {
        cfg.frames = f;
    }
    if let Some(d) = args.report_dir {
        cfg.report.dir = Some(d);
    }
    cfg.validate(&args.config.to_string_lossy())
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
