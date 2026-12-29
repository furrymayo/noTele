//! `notele-control`: the control process (SPEC §3.1, §14; card M5-10).
//!
//! ```text
//! notele-control --config <path> [--seconds <n>] [--check]
//! ```
//!
//! Serves the control API until killed (`SIGINT`/`SIGTERM`; the Unix socket
//! file is reclaimed at the next start) or, with `--seconds`, for that long.
//! `--check` loads the config, the token file and the autoload show (if
//! any), prints what it found and exits without binding anything.
//!
//! With `[state] file` (D-068 i) it restores the live take state after the
//! autoload show, only when the commit token (`[state] token`, on tmpfs)
//! vouches for the file and the show's name and digest match the saved
//! ones; otherwise it says why, raises `state_not_restored` and starts with
//! every graphic out. A token on the state file's file system or off tmpfs
//! disables restoring for the run (`state_restore_disabled`). A restored CLEAN is sent to the video core again
//! (MIX_DISABLE), in a core turn reserved before the server takes any
//! request (review r3 F2).
//!
//! Exit 0 when the run ended normally; 2 on a configuration or start error.

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use notele_api::api::Hub;
use notele_api::config::{ControlConfig, read_token};
use notele_api::gpu::{GpuSampler, read_nvidia_smi};
use notele_api::live::{CommitGuard, LiveState, LiveTrack, Restore, StateSaver, restore_at_start};
use notele_api::render_link::RenderLink;
use notele_api::server::{Server, ServerConfig, log};
use notele_api::show::load_show;
use notele_api::state::{Control, OutputMode};
use notele_api::vcore::VcoreClient;

struct Args {
    config: PathBuf,
    seconds: Option<u64>,
    check: bool,
}

const USAGE: &str = "usage: notele-control --config <path> [--seconds <n>] [--check]";

fn parse_args() -> Result<Args, String> {
    let mut config = None;
    let mut seconds = None;
    let mut check = false;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        match a.as_str() {
            "--config" => config = Some(PathBuf::from(it.next().ok_or("--config needs a path")?)),
            "--seconds" => {
                let v = it.next().ok_or("--seconds needs a number")?;
                seconds = Some(
                    v.parse::<u64>()
                        .map_err(|e| format!("--seconds {v}: {e}"))?,
                );
            }
            "--check" => check = true,
            "-h" | "--help" => return Err(USAGE.to_owned()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    Ok(Args {
        config: config.ok_or_else(|| format!("--config is required\n{USAGE}"))?,
        seconds,
        check,
    })
}

fn run() -> Result<(), String> {
    let args = parse_args()?;
    let cfg = ControlConfig::load(&args.config).map_err(|e| e.to_string())?;
    let token = match &cfg.token_file {
        Some(p) => Some(read_token(p)?),
        None => None,
    };
    let now = notele_api::now_ms();
    let mut control = Control::new(now);
    control.set_gpu_watch(cfg.gpu.clone());
    if let (Some(dir), Some(name)) = (&cfg.shows_dir, &cfg.autoload) {
        let path = dir.join(format!("{name}.toml"));
        match load_show(&path) {
            Ok(show) => {
                log(&format!(
                    "autoload: show `{}` ({} graphics, {} images)",
                    show.name,
                    show.graphics.len(),
                    show.images.len()
                ));
                control
                    .load_show(now, show, None)
                    .map_err(|e| e.message())?;
            }
            // A refused show is not a start failure: the process serves the
            // API with no show and the alarm `no_show` (SPEC §15 S4).
            Err(e) => log(&format!("autoload: show `{name}` refused:\n{e}")),
        }
    }
    // The live take state (D-068 i), after the autoload show. `--check`
    // only reports what a start would do.
    let mut restored = false;
    let mut refused = false;
    let mut write_tokens = true;
    if let (Some(p), Some(token)) = (&cfg.state_file, cfg.token()) {
        match restore_at_start(&mut control, p, &token, now) {
            Restore::NoFile => log(&format!(
                "live state: no file at {} yet; every graphic starts out",
                p.display()
            )),
            Restore::Restored(what) => {
                restored = true;
                log(&format!("live state: {what} (from {})", p.display()));
            }
            Restore::Refused(why) => {
                refused = true;
                log(&format!(
                    "live state NOT restored ({why}); every graphic starts out (alarm state_not_restored)"
                ));
            }
            Restore::Disabled(why) => {
                refused = true;
                write_tokens = false;
                log(&format!(
                    "live state restore DISABLED for this run ({why}); every graphic starts out (alarm state_restore_disabled)"
                ));
            }
        }
    }
    if args.check {
        println!(
            "config ok: bind {}, token {}, video core socket {}, render socket {}, shows dir {}, show {}",
            cfg.bind,
            if token.is_some() {
                "set"
            } else {
                "none (loopback only)"
            },
            cfg.video_core_socket
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "none".into()),
            cfg.render_socket
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "none".into()),
            cfg.shows_dir
                .as_ref()
                .map(|p| p.display().to_string())
                .unwrap_or_else(|| "none".into()),
            control
                .show()
                .map(|s| s.name.clone())
                .unwrap_or_else(|| "none".into()),
        );
        if let Some(g) = &cfg.gpu {
            let GpuSampler::NvidiaSmi { gpu } = g.sampler else {
                return Ok(());
            };
            println!(
                "gpu watch: nvidia-smi on GPU {gpu}, every {} ms, slow below {} MHz memory clock, TAKE {}; now: {}",
                g.period.as_millis(),
                g.min_mem_clock_mhz,
                if g.refuse_take {
                    format!(
                        "refused while slow and until the clock has held for {} ms with the render running",
                        g.settle.as_millis()
                    )
                } else {
                    "allowed while slow".to_owned()
                },
                match read_nvidia_smi(gpu) {
                    Ok(s) => format!(
                        "{} MHz ({}){}",
                        s.mem_clock_mhz,
                        s.pstate,
                        if s.mem_clock_mhz < g.min_mem_clock_mhz {
                            ", BELOW the threshold"
                        } else {
                            ""
                        }
                    ),
                    Err(e) => e,
                }
            );
        }
        return Ok(());
    }
    // A refused restore is written over at once with a tombstone (no show,
    // nothing taken, the output mode), committed to the token, so the
    // refused state can never come back at a later start (review r3 F9).
    if let (true, Some(p), Some(token)) = (refused, &cfg.state_file, cfg.token()) {
        let tomb = LiveState::tombstone(control.output());
        let guard = std::sync::Arc::new(CommitGuard::new(p, token, write_tokens));
        match StateSaver::new(p.clone(), Some(guard)).save_now(&tomb) {
            Ok(()) => log(&format!(
                "live state: the refused state was replaced by an empty one in {}",
                p.display()
            )),
            Err(e) => {
                log(&format!(
                    "live state: the refused state could not be replaced: {e}"
                ));
                // Generation 0: before anything is published this run, so
                // the run's first commit clears it.
                control.note_save_failed(now, 0, e);
            }
        }
    }
    let vcore = cfg.video_core_socket.as_deref().map(VcoreClient::new);
    let render = match &cfg.render_socket {
        Some(p) => {
            Some(RenderLink::bind(p).map_err(|e| format!("render socket {}: {e}", p.display()))?)
        }
        None => None,
    };
    let restored_clean = restored && control.output() == OutputMode::Clean;
    let mut hub = Hub::new(control, vcore, render, cfg.shows_dir.clone());
    if cfg.state_file.is_some() && restored {
        // The file already holds this state: nothing to write until it
        // changes.
        let mut track = LiveTrack::default();
        track.settle(&hub.control);
        hub.live = Some(track);
    }
    let mut server = Server::start(
        ServerConfig {
            bind: cfg.bind,
            token,
            cors_origins: cfg.cors_origins.clone(),
            shm_prefix: cfg.shm_prefix.clone(),
            state_file: cfg.state_file.clone(),
            state_token: cfg.token(),
            state_write_tokens: write_tokens,
            reassert_clean: restored_clean,
        },
        hub,
    )?;
    log(&format!(
        "listening on http://{}/api/v1 (openapi: /api/v1/openapi.json)",
        server.local_addr
    ));
    match args.seconds {
        Some(s) => {
            let end = Instant::now() + Duration::from_secs(s);
            while Instant::now() < end {
                std::thread::sleep(Duration::from_millis(50));
            }
            server.stop();
        }
        None => server.wait(),
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::from(0),
        Err(e) => {
            eprintln!("notele-control: {e}");
            ExitCode::from(2)
        }
    }
}
