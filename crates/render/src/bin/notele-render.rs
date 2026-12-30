//! `notele-render`: the render process of one channel on the fixed-pose path
//! (card M4-04, docs/SPEC.md §3.1, §5.3, §7.6). See
//! `notele_render::process`.
//!
//! ```text
//! notele-render --venue <venue.toml> --shot <id> --keyer <preset.toml>
//!               [--control <socket>] [--graphics <file.toml>] [--prefix ntl]
//!               [--channel 0] [--frames N] [--records <out.csv>]
//!               [--rt-priority <1..99>]
//! ```
//!
//! `--rt-priority`: the render thread asks `rtkit` for `SCHED_RR` at that
//! priority (SPEC §3.4, D-075); refused, it runs at normal priority.
//!
//! Exit status: 0 when the video core stopped (or `--frames` was reached),
//! 1 on a setup or ring error, 2 on a usage error.

use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::AtomicBool;

use notele_core::ChannelId;
use notele_core::venue::file::VenueFile;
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
[--records <out.csv>] [--rt-priority <1..99>]";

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
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument {other}\n{USAGE}")),
        }
    }
    a.venue = venue.ok_or("--venue is required")?;
    a.shot = shot.ok_or("--shot is required")?;
    a.keyer = keyer.ok_or("--keyer is required")?;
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
    // The render thread's scheduling (SPEC §3.4, D-075): SCHED_RR through
    // rtkit, below the video core's threads, so CPU load beside the live
    // path does not take the render's frame window. Never fatal: a render
    // that did not get it runs at normal priority and may be late, which
    // the core absorbs (§5.4).
    if let Some(p) = a.rt_priority {
        match notele_ipc::rtkit::make_current_thread_realtime(p) {
            Ok(()) => eprintln!("notele-render: real-time: rtkit rr {p} ok"),
            Err(e) => eprintln!(
                "notele-render: real-time: rtkit rr {p} refused ({e}); running at normal priority"
            ),
        }
    }
    let s = run(&mut pipeline, opts, &stop)?;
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
