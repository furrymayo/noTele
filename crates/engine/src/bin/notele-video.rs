//! `notele-video`: the video-core binary (SPEC §3.2). The command line and
//! the run loop arrive with the video core's later steps; until then the
//! binary refuses to run (exit 2, configuration or start error).

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("notele-video: not built yet");
    ExitCode::from(2)
}
