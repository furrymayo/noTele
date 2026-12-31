//! `notele-render`: the render process of one channel on the fixed-pose path
//! (card M4-04, docs/SPEC.md §3.1, §5.3, §7.6). See
//! `notele_render::process`.
//!
//! ```text
//! notele-render --venue <venue.toml> --shot <id> --keyer <preset.toml>
//!               [--control <socket>] [--graphics <file.toml>] [--prefix ntl]
//!               [--channel 0] [--frames N] [--records <out.csv>]
//!               [--rt-priority <1..99>] [--rt-thread <name>]... [--rt-require]
//!               [--fault-rt <spin|sleep|duty>:<ms>[:<for_ms>] --fault-trigger <path>]
//! ```
//!
//! `--rt-priority`: the frame thread asks `rtkit` for `SCHED_RR` at that
//! priority (SPEC §3.4, D-075); refused, it runs at normal priority.
//! `--rt-thread` (repeatable; needs `--rt-priority` of at least 2): the
//! NVIDIA Vulkan driver threads the frame loop waits on, `[vkps] Update`
//! and `[vkrt] Analysis` (no other name is accepted; adding one needs a
//! measurement and a code change, D-075), get `SCHED_RR` at that priority
//! minus one from the non-real-time RT monitor (`notele-render-w`). The
//! render's own threads (`notele*`, the image loader among them) are never
//! accepted: a long decode would trip rtkit's CPU limit. The monitor logs
//! every grant and refusal as it happens (`notele-render: rt: ...`) and
//! sends its report to control (`RENDER_RT`). `--rt-require` (needs
//! `--rt-priority`) is the go-live posture: control refuses TAKE, and takes
//! every graphic out, while the report is not `complete`. The render never
//! exits because of real-time scheduling.
//!
//! `--fault-rt`, `--fault-trigger` (qualification only, a build with
//! `--features fault-inject`): when the trigger file appears the monitor
//! removes it and the frame thread runs the fault once.
//!
//! Exit status: 0 when the video core stopped (or `--frames` was reached),
//! 1 on a setup or ring error, 2 on a usage error.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use notele_core::ChannelId;
use notele_core::venue::file::VenueFile;
use notele_ipc::rtmon::{
    self, FaultSpec, MonitorConfig, OsRt, OwnSpec, Policy, RtMonitor, RtReport, RtSys,
};
use notele_render::GpuContext;
use notele_render::process::fixed::{FixedShot, venue_sport};
use notele_render::process::images::ImageLoader;
use notele_render::process::pipeline::{MatteSource, Pipeline};
use notele_render::process::records::{
    FrameRecord, outcome, outcomes, substage_table, substages, summarize, table,
};
use notele_render::process::show::scene_from_graphics;
use notele_render::process::{RunOptions, run};

const USAGE: &str = "usage: notele-render --venue <venue.toml> --shot <id> --keyer <preset.toml> \
[--control <socket>] [--graphics <file.toml>] [--prefix ntl] [--channel 0] [--frames N] \
[--records <out.csv>] [--rt-priority <1..99>] [--rt-thread <name>]... [--rt-require] \
[--fault-rt <spin|sleep|duty>:<ms>[:<for_ms>] --fault-trigger <path>]";

/// What the `SIGXCPU` handler writes (D-075; the stable prefix the crash
/// harness reads).
const XCPU_LINE: &[u8] =
    b"notele-render: rt: SIGXCPU: a real-time thread ran 100 ms without blocking \
(soft RLIMIT_RTTIME); at 200 ms the kernel kills the render\n";
/// The frame thread's name in the RT report: the main thread's.
const FRAME_THREAD: &str = "notele-render";

struct Args {
    venue: PathBuf,
    shot: String,
    keyer: PathBuf,
    control: Option<PathBuf>,
    graphics: Option<PathBuf>,
    prefix: String,
    channel: u16,
    frames: Option<u64>,
    records: Option<PathBuf>,
    rt_priority: Option<u32>,
    rt_threads: Vec<String>,
    rt_require: bool,
    fault_rt: Option<FaultSpec>,
    fault_trigger: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut venue, mut shot, mut keyer) = (None, None, None);
    let mut a = Args {
        venue: PathBuf::new(),
        shot: String::new(),
        keyer: PathBuf::new(),
        control: None,
        graphics: None,
        prefix: "ntl".into(),
        channel: 0,
        frames: None,
        records: None,
        rt_priority: None,
        rt_threads: Vec::new(),
        rt_require: false,
        fault_rt: None,
        fault_trigger: None,
    };
    let mut it = args.iter();
    while let Some(k) = it.next() {
        let mut v = || it.next().cloned().ok_or(format!("{k} needs a value"));
        match k.as_str() {
            "--venue" => venue = Some(PathBuf::from(v()?)),
            "--shot" => shot = Some(v()?),
            "--keyer" => keyer = Some(PathBuf::from(v()?)),
            "--control" => a.control = Some(PathBuf::from(v()?)),
            "--graphics" => a.graphics = Some(PathBuf::from(v()?)),
            "--prefix" => a.prefix = v()?,
            "--channel" => a.channel = v()?.parse().map_err(|_| "--channel: not a number")?,
            "--frames" => a.frames = Some(v()?.parse().map_err(|_| "--frames: not a number")?),
            "--records" => a.records = Some(PathBuf::from(v()?)),
            "--rt-priority" => {
                let n: u32 = v()?.parse().map_err(|_| "--rt-priority: not a number")?;
                if !(1..=99).contains(&n) {
                    return Err(format!("--rt-priority: {n} is outside 1..=99"));
                }
                a.rt_priority = Some(n);
            }
            "--rt-thread" => {
                let n = v()?;
                // Only the measured driver threads; never the render's own
                // (the frame thread is `--rt-priority`'s, the image loader
                // stays normal), D-075.
                rtmon::check_eligible(&n, rtmon::RENDER_DRIVER_THREADS)
                    .map_err(|e| format!("--rt-thread: {e}"))?;
                a.rt_threads.push(n);
            }
            "--rt-require" => a.rt_require = true,
            "--fault-rt" => {
                a.fault_rt = Some(FaultSpec::parse(&v()?).map_err(|e| format!("--fault-rt: {e}"))?);
            }
            "--fault-trigger" => {
                let p = PathBuf::from(v()?);
                rtmon::check_trigger(&p).map_err(|e| format!("--fault-trigger: {e}"))?;
                a.fault_trigger = Some(p);
            }
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    a.venue = venue.ok_or("--venue is required")?;
    a.shot = shot.ok_or("--shot is required")?;
    a.keyer = keyer.ok_or("--keyer is required")?;
    if !a.rt_threads.is_empty() && a.rt_priority.is_none_or(|p| p < 2) {
        return Err("--rt-thread needs --rt-priority of at least 2".into());
    }
    if a.rt_require && a.rt_priority.is_none() {
        return Err("--rt-require needs --rt-priority".into());
    }
    if a.fault_rt.is_some() != a.fault_trigger.is_some() {
        return Err("--fault-rt and --fault-trigger go together".into());
    }
    if a.fault_rt.is_some() && !cfg!(feature = "fault-inject") {
        return Err(format!("--fault-rt: {}", rtmon::FAULT_FEATURE_REFUSAL));
    }
    Ok(a)
}

fn write_records(path: &Path, records: &[FrameRecord]) -> Result<(), String> {
    let mut s = String::from(FrameRecord::CSV_HEADER);
    s.push('\n');
    for r in records {
        s.push_str(&r.csv());
        s.push('\n');
    }
    std::fs::write(path, s).map_err(|e| format!("{}: {e}", path.display()))
}

fn main_inner(a: Args) -> Result<(), String> {
    let pose = FixedShot::from_venue(&a.venue, &a.shot)?;
    let preset = notele_matte::preset::load_file(&a.keyer).map_err(|e| e.to_string())?;
    let scene = match &a.graphics {
        Some(g) => {
            let dir = a.venue.parent().unwrap_or(Path::new("."));
            let text = std::fs::read_to_string(&a.venue)
                .map_err(|e| format!("{}: {e}", a.venue.display()))?;
            let venue = VenueFile::parse(&text).map_err(|e| e.to_string())?;
            let sport = venue_sport(&venue, dir)?;
            Some(scene_from_graphics(g, &sport, 1, true)?)
        }
        None => None,
    };
    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    eprintln!(
        "notele-render: {} shot {} revision {:016x}, floor e95 map {}, gate at the sport's limit \
         (show e95 <= {:.2} in), GPU {}",
        a.venue.display(),
        a.shot,
        pose.revision,
        if pose.floor_e95.is_some() {
            "present"
        } else {
            "absent (no graphic will show)"
        },
        pose.limit.show_e95_m / 0.0254,
        gpu.describe()
    );
    let loader = ImageLoader::new(
        a.graphics
            .as_ref()
            .and_then(|g| g.parent().map(Path::to_path_buf)),
    )?;
    // The gate starts at the venue sport's thresholds (`pose.limit`, from
    // the sport file the venue names); control can only make it stricter.
    let mut pipeline = Pipeline::new(gpu, pose, MatteSource::Keyer(preset), loader)?;
    let mut opts = RunOptions::new(&a.prefix, ChannelId(a.channel));
    opts.control_socket = a.control.clone();
    opts.scene = scene;
    opts.frames = a.frames;
    let stop = AtomicBool::new(false);
    // Real-time scheduling (SPEC §3.4, D-075): the frame thread (this one)
    // and the driver threads it waits on, below the video core's threads,
    // so CPU load beside the live path does not take the render's frame
    // window. Never fatal: a render that did not get it runs at normal
    // priority and may be late, which the core absorbs (§5.4); the RT
    // monitor says so at once and control decides about TAKE.
    let monitor = match a.rt_priority {
        Some(p) => Some(start_rt(&a, p, &mut opts)?),
        None => {
            opts.rt_initial = Some(RtReport::off());
            None
        }
    };
    let s = run(&mut pipeline, opts, &stop);
    if let Some(m) = monitor {
        m.stop();
    }
    let s = s?;
    let o = outcomes(&s.records);
    println!(
        "frames taken {} not taken {}; committed {} committed_late {} skipped_late {} read_miss {} failed {} degraded {} (entered {}); images loaded {} refused {}; stopped: {}",
        s.frames_taken,
        s.frames_not_taken,
        o[outcome::COMMITTED as usize],
        o[outcome::COMMITTED_LATE as usize],
        o[outcome::SKIPPED_LATE as usize],
        o[outcome::READ_MISS as usize],
        o[outcome::FAILED as usize],
        o[outcome::DEGRADED as usize],
        s.degraded_entries,
        s.counters.images_loaded,
        s.counters.images_refused,
        s.why_stopped
    );
    print!("{}", table(&summarize(&s.records)));
    print!("{}", substage_table(&substages(&s.records)));
    for al in &s.alarms {
        println!("ALARM {al}");
    }
    if let Some(p) = &a.records {
        write_records(p, &s.records)?;
    }
    Ok(())
}

/// Starts the RT monitor, then asks for the frame thread (the calling
/// thread) and registers the outcome; the monitor's reports go to the
/// frame loop for `RENDER_RT`.
fn start_rt(a: &Args, p: u32, opts: &mut RunOptions) -> Result<RtMonitor, String> {
    notele_ipc::sys::install_xcpu_handler(XCPU_LINE)
        .map_err(|e| format!("installing the SIGXCPU handler: {e}"))?;
    let fault = match (a.fault_rt, &a.fault_trigger) {
        (Some(spec), Some(trigger)) => {
            let cell = rtmon::FaultCell::new(spec);
            opts.rt_fault = Some(Arc::clone(&cell));
            Some(rtmon::Fault {
                cell,
                thread: FRAME_THREAD.to_owned(),
                trigger: trigger.clone(),
            })
        }
        _ => None,
    };
    let cfg = MonitorConfig {
        prefix: "notele-render",
        thread_name: "notele-render-w".to_owned(),
        policy: Policy::Rtkit,
        required: a.rt_require,
        own: vec![OwnSpec {
            name: FRAME_THREAD.to_owned(),
            want: p,
        }],
        external: a.rt_threads.clone(),
        external_want: p.saturating_sub(1).max(1),
        fault,
    };
    let (tx, rx) = std::sync::mpsc::channel();
    let sys: Arc<dyn RtSys> = Arc::new(OsRt);
    let monitor = RtMonitor::start(cfg, sys, Some(tx))
        .map_err(|e| format!("spawning the RT monitor: {e}"))?;
    let slots = monitor.slots();
    let r = slots.sys().make_current_realtime(p);
    let detail = match &r {
        Ok(()) => format!("rtkit rr {p} ok"),
        Err(e) => format!("rtkit rr {p} refused: {e}"),
    };
    slots.register(0, r.is_ok(), true, detail);
    opts.rt_initial = Some(slots.latest());
    opts.rt_reports = Some(rx);
    Ok(monitor)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let a = match parse(&args) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("{e}");
            return ExitCode::from(2);
        }
    };
    match main_inner(a) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("notele-render: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse;

    fn args(extra: &[&str]) -> Vec<String> {
        ["--venue", "v.toml", "--shot", "a", "--keyer", "k.toml"]
            .iter()
            .chain(extra)
            .map(|s| (*s).to_owned())
            .collect()
    }

    #[test]
    fn rt_flags() {
        let a = parse(&args(&[])).unwrap();
        assert_eq!((a.rt_priority, a.rt_threads.len()), (None, 0));
        let a = parse(&args(&[
            "--rt-priority",
            "10",
            "--rt-thread",
            "[vkps] Update",
            "--rt-thread",
            "[vkrt] Analysis",
            "--rt-require",
        ]))
        .unwrap();
        assert_eq!(a.rt_priority, Some(10));
        assert_eq!(a.rt_threads, vec!["[vkps] Update", "[vkrt] Analysis"]);
        assert!(a.rt_require);
        for (bad, want) in [
            (vec!["--rt-priority", "0"], "outside 1..=99"),
            (vec!["--rt-priority", "100"], "outside 1..=99"),
            (
                vec!["--rt-thread", "[vkps] Update"],
                "needs --rt-priority of at least 2",
            ),
            (
                vec!["--rt-priority", "1", "--rt-thread", "[vkps] Update"],
                "at least 2",
            ),
            // The image loader (`notele-render-images`, truncated to 15
            // bytes) and every other own thread are reserved.
            (
                vec!["--rt-priority", "10", "--rt-thread", "notele-render-i"],
                "is reserved",
            ),
            (
                vec!["--rt-priority", "10", "--rt-thread", "notele-render-w"],
                "is reserved",
            ),
            (
                vec!["--rt-priority", "10", "--rt-thread", "x"],
                "eligible: \"[vkps] Update\", \"[vkrt] Analysis\"",
            ),
            (
                vec!["--rt-priority", "10", "--rt-thread", "ndir:video"],
                "needs a measurement and a code change",
            ),
            (
                vec!["--rt-priority", "10", "--rt-thread", ""],
                "not an eligible",
            ),
            (vec!["--rt-require"], "--rt-require needs --rt-priority"),
            (
                vec!["--fault-rt", "spin:5"],
                "--fault-rt and --fault-trigger go together",
            ),
            (
                vec!["--fault-rt", "spin:0", "--fault-trigger", "/t"],
                "--fault-rt:",
            ),
            (
                vec!["--fault-rt", "spin:5", "--fault-trigger", "t"],
                "absolute path",
            ),
        ] {
            let e = parse(&args(&bad)).err().unwrap();
            assert!(e.contains(want), "{bad:?}: {e}");
        }
    }

    /// A build without `fault-inject` refuses the fault flags with the
    /// contract's words; a qualification build takes them.
    #[test]
    fn fault_flags_need_the_feature() {
        let r = parse(&args(&[
            "--rt-priority",
            "10",
            "--fault-rt",
            "duty:5:1000",
            "--fault-trigger",
            "/run/t",
        ]));
        if cfg!(feature = "fault-inject") {
            let a = r.unwrap();
            assert_eq!(
                a.fault_rt.map(|f| f.to_string()).as_deref(),
                Some("duty:5:1000")
            );
        } else {
            let e = r.err().unwrap();
            assert!(
                e.contains(
                    "needs a build with --features fault-inject (qualification only, never a show build)"
                ),
                "{e}"
            );
        }
    }
}
