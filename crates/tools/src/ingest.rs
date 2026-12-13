//! `ingest` (card M2-13a; D-009, D-012, D-026, D-029, D-031 j): brings a
//! camera file into the real-footage set in the pipeline's internal format
//! (SPEC §6.1, §12.3: 1920x1080, 60000/1001, progressive, Y'CbCr 4:2:2
//! 10-bit, BT.709 limited range, ProRes 422 HQ in QuickTime).
//!
//! `ingest check <file>...` is the one classifier of camera files
//! ([`classify`]): ACCEPT or REFUSE, every refusal phrased as what to change
//! at the camera. `scripts/check-testdata.sh` calls it for the clips it
//! probes, so the rules live in one place.
//!
//! `ingest <in> --out <out.mov>` runs the classifier (a refusal writes
//! nothing), then remuxes a ProRes 422 HQ file (no re-encode, BT.709 tags
//! set) or transcodes any other accepted file to ProRes 422 HQ
//! ([`convert`]), writing `<out>.ingesting` and renaming it into place only
//! when every check passes: the decoded frame count equals the input's,
//! a remux decodes bit-identically to its input (`framemd5`), the ffprobe
//! stream checks of T-FILEIO, and, built with `--features fileio`,
//! T-FILEIO's `check_written` (FFmpeg's decode against the GStreamer file
//! backend's, frame by frame). It prints the `SHA256SUMS` line and a
//! `MANIFEST.md` row and writes `<out>.ingest.json`.
//!
//! The original stays with the user, outside the footage set; only the
//! ingested `.mov` goes into `$NOTELE_DATA/real/` and the manifest.

pub mod classify;
pub mod convert;
pub mod probe;

#[cfg(test)]
mod tests;

use crate::fileio::{prores_profile, sha256};
use crate::report::utc;
use crate::synth::fileio as ff;
use classify::{Verdict, classify};
use convert::{Plan, command_line, ffmpeg_args, run_ffmpeg};
use probe::{MediaProbe, framemd5, is_tool_missing, probe};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Instant;

pub const USAGE: &str = "\
usage: notele-tools ingest check <file>...
       notele-tools ingest <in> --out <out.mov> [--overwrite] [--keep-failed]

ingest check   probe each camera file with ffprobe and print ACCEPT or REFUSE
               with every reason, each phrased as the camera setting to change;
               exit 0 all accepted, 1 any refused, 2 usage or tool error
ingest <in>    bring one accepted camera file to the internal format
               (1920x1080p59.94, ProRes 422 HQ 10-bit 4:2:2, BT.709 limited):
               a ProRes 422 HQ file is remuxed with BT.709 tags, no re-encode;
               H.264, HEVC and HQX are transcoded to ProRes 422 HQ (8-bit codes
               c10 = c8 * 4, 4:2:0 chroma lines doubled). Written as
               <out>.ingesting and renamed into place only when every check
               passes (frame count equals the input's decoded count, a remux
               decodes bit-identically, T-FILEIO's stream checks and, built with
               --features fileio, its FFmpeg-vs-GStreamer decode). Prints the
               SHA256SUMS line and a MANIFEST.md row; writes <out>.ingest.json.
  --out        the clip to write (.mov, letters, digits, '.', '_', '-');
               never the input itself, never overwritten without --overwrite
  --keep-failed  keep <out>.ingesting when a check fails, for inspection

Accepted camera files (everything else is refused with the setting to change):
  1920x1080, exactly 59.94 fps (60000/1001), progressive; ProRes 422 HQ, HQX
  4:2:2, or H.264/HEVC 8- or 10-bit 4:2:0 or 4:2:2 at 50 Mb/s or more;
  legal/video range; Rec.709 SDR (untagged colour is assumed BT.709 and said
  so). Audio is ignored, never refused.

Where files go: the original stays with you, outside the footage set. Only
the ingested .mov goes into the footage directory ($NOTELE_DATA/real/) and
its SHA256SUMS line and MANIFEST.md row into testdata/real/ (D-029).
exit status: 0 ingested and checked, 1 refused or a check failed (nothing
left behind unless --keep-failed), 2 usage error or a tool missing
";

/// How `ingest` names things in its output.
const TAG: &str = "ingest";

#[derive(Clone, Debug, PartialEq, Eq)]
struct IngestArgs {
    input: PathBuf,
    out: PathBuf,
    overwrite: bool,
    keep_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Cmd {
    Check(Vec<PathBuf>),
    Ingest(IngestArgs),
}

fn parse(args: &[String]) -> Result<Cmd, String> {
    match args.first().map(String::as_str) {
        None => return Err(format!("ingest: name a file or 'check'\n{USAGE}")),
        Some("-h" | "--help") => return Err(USAGE.into()),
        Some("check") => {
            let files: Vec<PathBuf> = args[1..].iter().map(PathBuf::from).collect();
            if files.is_empty() || files.iter().any(|f| f.to_string_lossy().starts_with('-')) {
                return Err(format!("ingest check: name the files to check\n{USAGE}"));
            }
            return Ok(Cmd::Check(files));
        }
        Some(_) => {}
    }
    let mut input = None;
    let mut out = None;
    let (mut overwrite, mut keep_failed) = (false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--out" => {
                out = Some(PathBuf::from(
                    it.next()
                        .ok_or_else(|| format!("--out needs a file\n{USAGE}"))?,
                ));
            }
            "--overwrite" => overwrite = true,
            "--keep-failed" => keep_failed = true,
            other if other.starts_with('-') => {
                return Err(format!("ingest: unknown argument '{other}'\n{USAGE}"));
            }
            other => {
                if input.is_some() {
                    return Err(format!(
                        "ingest: one input file at a time (got {other:?} too)\n{USAGE}"
                    ));
                }
                input = Some(PathBuf::from(other));
            }
        }
    }
    let input = input.ok_or_else(|| format!("ingest: name the input file\n{USAGE}"))?;
    let out = out.ok_or_else(|| format!("ingest: --out is required\n{USAGE}"))?;
    Ok(Cmd::Ingest(IngestArgs {
        input,
        out,
        overwrite,
        keep_failed,
    }))
}

pub fn main(args: &[String]) -> Result<bool, String> {
    match parse(args)? {
        Cmd::Check(files) => check(&files),
        Cmd::Ingest(a) => ingest(&a),
    }
}

fn display_name(p: &Path) -> String {
    p.file_name().map_or_else(
        || p.display().to_string(),
        |n| n.to_string_lossy().into_owned(),
    )
}

/// Prints one file's verdict in the form `scripts/check-testdata.sh` reads.
fn print_verdict(name: &str, v: &Verdict, plan: Option<Plan>) {
    if v.accepted() {
        let how = plan.map_or(String::new(), |p| format!("; ingest: {}", p.label()));
        println!("{name}: ACCEPT: {}{how}", v.format);
    } else {
        for r in &v.refusals {
            println!("{name}: REFUSE: {r}");
        }
    }
    for n in &v.notes {
        println!("{name}: note: {n}");
    }
}

fn probe_and_classify(path: &Path) -> Result<(Option<MediaProbe>, Verdict), String> {
    match probe(path) {
        Ok(p) => {
            let v = classify(&p);
            Ok((Some(p), v))
        }
        Err(e) if is_tool_missing(&e) => Err(e),
        Err(e) => Ok((
            None,
            Verdict {
                refusals: vec![format!(
                    "cannot be read ({e}): copy the file again from the card; a complete file ffprobe cannot read is not a format the intake takes"
                )],
                format: "unreadable".into(),
                ..Verdict::default()
            },
        )),
    }
}

fn check(files: &[PathBuf]) -> Result<bool, String> {
    let mut accepted = 0usize;
    for f in files {
        if !f.is_file() {
            return Err(format!("{}: no such file", f.display()));
        }
        let name = display_name(f);
        let (p, v) = probe_and_classify(f)?;
        let plan = p
            .as_ref()
            .and_then(|p| p.video.as_ref())
            .map(|s| Plan::for_codec(&s.codec_name, &s.profile));
        print_verdict(&name, &v, plan);
        if v.accepted() {
            accepted += 1;
        }
    }
    println!(
        "ingest check: {accepted} accepted, {} refused of {} file(s)",
        files.len() - accepted,
        files.len()
    );
    Ok(accepted == files.len())
}

/// The temporary name a clip is written under until it passes.
fn ingesting_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".ingesting");
    PathBuf::from(s)
}

fn sidecar_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".ingest.json");
    PathBuf::from(s)
}

/// The checks on the written file; `problems` empty means it passed.
struct OutputChecks {
    problems: Vec<String>,
    /// What was checked, one line, for the log and the sidecar.
    line: String,
    gstreamer_checked: bool,
}

#[cfg(feature = "fileio")]
fn output_checks(tmp: &Path, frames: u64) -> OutputChecks {
    use crate::fileio::imp::{Case, Reference, check_written};
    let mut case = Case {
        name: "ingest",
        codec: "prores",
        frames,
        tags_judged: true,
        ..Case::default()
    };
    let t0 = Instant::now();
    check_written(tmp, Reference::Ffmpeg, &mut case);
    case.millis = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut problems = case.probe_problems.clone();
    problems.extend(case.errors.iter().cloned());
    for m in case.metrics() {
        if m.pass() == Some(false) && !problems.iter().any(|p| p.contains(&m.name)) {
            problems.push(format!("T-FILEIO metric {} failed", m.name));
        }
    }
    OutputChecks {
        problems,
        line: format!("T-FILEIO {}", case.line()),
        gstreamer_checked: true,
    }
}

#[cfg(not(feature = "fileio"))]
fn output_checks(tmp: &Path, frames: u64) -> OutputChecks {
    match ff::ffprobe(tmp) {
        Ok(p) => {
            let problems = ff::probe_problems_for(&p, "prores", frames, 1920, 1080);
            OutputChecks {
                problems,
                line: format!(
                    "ffprobe: codec {} pix_fmt {} {}x{} r {} avg {} nb_read_frames {} of {frames}; range {} space {} transfer {} primaries {} field_order {}",
                    p.codec_name,
                    p.pix_fmt,
                    p.width,
                    p.height,
                    p.r_frame_rate,
                    p.avg_frame_rate,
                    p.nb_read_frames,
                    p.color_range,
                    p.color_space,
                    p.color_transfer,
                    p.color_primaries,
                    p.field_order
                ),
                gstreamer_checked: false,
            }
        }
        Err(e) => OutputChecks {
            problems: vec![format!("ffprobe: {e}")],
            line: String::new(),
            gstreamer_checked: false,
        },
    }
}

/// With the feature, the GStreamer backend must be usable before anything
/// is written (a missing element is a tool error, not a refusal).
#[cfg(feature = "fileio")]
fn require_backend() -> Result<String, String> {
    let gst = notele_io::file::gstreamer_version().map_err(|e| e.to_string())?;
    let missing = notele_io::file::missing_elements().map_err(|e| e.to_string())?;
    if !missing.is_empty() {
        return Err(format!(
            "{gst} lacks the elements {missing:?}: install the GStreamer packages of scripts/bootstrap.sh"
        ));
    }
    Ok(gst)
}

#[cfg(not(feature = "fileio"))]
fn require_backend() -> Result<String, String> {
    Ok("not linked (built without --features fileio)".into())
}

const NO_GST_NOTE: &str = "the GStreamer decode was NOT checked: this build has no file backend; build with `cargo run -p notele-tools --features fileio -- ingest ...` (GStreamer and the FFmpeg CLI, scripts/bootstrap.sh tier 2) for T-FILEIO's FFmpeg-vs-GStreamer decode";

fn valid_out_name(out: &Path) -> Result<String, String> {
    out.file_name()
        .and_then(|n| n.to_str())
        .filter(|n| {
            n.len() > 4
                && n.ends_with(".mov")
                && n.starts_with(|c: char| c.is_ascii_alphanumeric())
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
        .map(str::to_owned)
        .ok_or_else(|| {
            format!(
                "--out {}: the file name must end in .mov and use only letters, digits, '.', '_' and '-' (testdata/real/MANIFEST.md naming)",
                out.display()
            )
        })
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

fn ingest(a: &IngestArgs) -> Result<bool, String> {
    if !a.input.is_file() {
        return Err(format!("{}: no such file", a.input.display()));
    }
    let name = valid_out_name(&a.out)?;
    if same_file(&a.input, &a.out) {
        return Err(format!(
            "--out {} is the input: ingest never writes over its input; name a new file",
            a.out.display()
        ));
    }
    if a.out.exists() && !a.overwrite {
        return Err(format!(
            "{} exists; choose another --out or pass --overwrite",
            a.out.display()
        ));
    }
    if let Some(dir) = a.out.parent().filter(|d| !d.as_os_str().is_empty())
        && !dir.is_dir()
    {
        return Err(format!("{}: no such directory", dir.display()));
    }
    ff::require_tools()?;
    let gst = require_backend()?;
    let started = utc::now_secs();
    let in_name = display_name(&a.input);

    // 1. Classify; a refusal writes nothing.
    let (p, verdict) = probe_and_classify(&a.input)?;
    let Some(p) = p.filter(|_| verdict.accepted()) else {
        print_verdict(&in_name, &verdict, None);
        println!("{TAG}: REFUSED: {in_name}: nothing written");
        return Ok(false);
    };
    let Some(video) = p.video.as_ref() else {
        return Err("accepted without a video stream (classifier bug)".into());
    };
    let plan = Plan::for_codec(&video.codec_name, &video.profile);
    print_verdict(&in_name, &verdict, Some(plan));

    // 2. The input's decoded frames (count, and for a remux the reference).
    let t0 = Instant::now();
    let in_md5 = framemd5(&a.input)?;
    let frames = in_md5.len() as u64;
    if frames == 0 {
        println!("{TAG}: REFUSED: {in_name}: FFmpeg decoded no frames from it");
        return Ok(false);
    }
    println!(
        "{TAG}: {in_name}: {frames} frames decoded by FFmpeg ({:.1} s); {}",
        t0.elapsed().as_secs_f64(),
        plan.label()
    );

    // 3. Write <out>.ingesting.
    let tmp = ingesting_path(&a.out);
    let _ = std::fs::remove_file(&tmp);
    let args = ffmpeg_args(plan, &a.input, &tmp);
    let cmd = command_line(&args);
    let t1 = Instant::now();
    let refuse = |why: &str, keep: bool| -> Result<bool, String> {
        println!("{TAG}: REFUSED: {in_name}: {why}");
        if keep {
            println!("{TAG}: kept for inspection: {}", tmp.display());
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(false)
    };
    if let Err(e) = run_ffmpeg(&args) {
        return refuse(&format!("{e}\n  command: {cmd}"), a.keep_failed);
    }
    let encode_ms = t1.elapsed().as_millis();

    // 4. Checks on what was written.
    let t2 = Instant::now();
    let mut problems = Vec::new();
    let out_md5 = match framemd5(&tmp) {
        Ok(m) => m,
        Err(e) => {
            problems.push(e);
            Vec::new()
        }
    };
    if out_md5.len() as u64 != frames {
        problems.push(format!(
            "the written file decodes to {} frames, the input to {frames}",
            out_md5.len()
        ));
    }
    let identical = plan == Plan::Remux && out_md5 == in_md5;
    if plan == Plan::Remux && !identical {
        let first = in_md5
            .iter()
            .zip(&out_md5)
            .position(|(x, y)| x != y)
            .map_or("count".to_owned(), |i| i.to_string());
        problems.push(format!(
            "remux: decoded frames differ from the input's (first difference at frame {first}); a remux must be bit-identical"
        ));
    }
    let checks = output_checks(&tmp, frames);
    problems.extend(checks.problems.iter().cloned());
    match prores_profile(&tmp) {
        Ok(pr) if pr == "HQ" => {}
        Ok(pr) => problems.push(format!("profile = {pr:?}, expected \"HQ\" (ProRes 422 HQ)")),
        Err(e) => problems.push(e),
    }
    if !checks.line.is_empty() {
        println!("{}", checks.line);
    }
    if !checks.gstreamer_checked {
        println!("{TAG}: note: {NO_GST_NOTE}");
    }
    let check_ms = t2.elapsed().as_millis();
    if !problems.is_empty() {
        for pr in &problems {
            println!("{TAG}: check failed: {pr}");
        }
        return refuse(
            &format!("{} check(s) failed on the written file", problems.len()),
            a.keep_failed,
        );
    }

    // 5. Into place, with the sidecar, the checksum and the manifest row.
    let digest = sha256(&tmp)?;
    std::fs::rename(&tmp, &a.out)
        .map_err(|e| format!("renaming {} to {}: {e}", tmp.display(), a.out.display()))?;
    let secs = frames as f64 * 1001.0 / 60_000.0;
    let format_col = match plan {
        Plan::Remux => format!("{}, ingested (remuxed, BT.709 tagged)", verdict.format),
        Plan::Transcode => format!("{}, ingested to ProRes 422 HQ", verdict.format),
    };
    let sidecar = json!({
        "schema_version": 1,
        "tool": "notele-tools ingest",
        "file": name,
        "sha256": digest,
        "source": "camera recording",
        "input": {
            "name": in_name,
            "format": verdict.format,
            "video_bitrate_bps": verdict.bitrate,
            "decoded_frames": frames,
            "probe": p.raw,
        },
        "classifier": {
            "accepted": true,
            "notes": verdict.notes,
        },
        "plan": match plan { Plan::Remux => "remux", Plan::Transcode => "transcode" },
        "command": cmd,
        "upsample_filter": if plan == Plan::Transcode { Some(convert::UPSAMPLE_FILTER) } else { None },
        "checks": {
            "output_decoded_frames": out_md5.len(),
            "remux_bit_identical": if plan == Plan::Remux { Some(identical) } else { None },
            "prores_profile": "HQ",
            "fileio": checks.line,
            "gstreamer_decode_checked": checks.gstreamer_checked,
            "gstreamer": gst,
        },
        "frames": frames,
        "duration_s": secs,
        "started_utc": utc::rfc3339(started),
        "encode_ms": encode_ms,
        "check_ms": check_ms,
        "manifest_format": format_col,
    });
    let side = sidecar_path(&a.out);
    std::fs::write(
        &side,
        serde_json::to_string_pretty(&sidecar).map_err(|e| e.to_string())? + "\n",
    )
    .map_err(|e| format!("{}: {e}", side.display()))?;

    println!(
        "{TAG}: OK: {} ({frames} frames, {secs:.1} s; encode {:.1} s, checks {:.1} s), details in {}",
        a.out.display(),
        encode_ms as f64 / 1000.0,
        check_ms as f64 / 1000.0,
        side.display()
    );
    println!(
        "{TAG}: the original ({in_name}) stays with you, outside the footage set; put only {name} in the footage directory"
    );
    println!("add to testdata/real/SHA256SUMS:\n{digest}  {name}");
    println!(
        "add to testdata/real/MANIFEST.md (fill in the <...> fields; describe the shot, never the place):\n| {name} | camera recording | <camera id> | <lens> | {format_col} | {frames} | {secs:.1} s | <day/night/shadow/mixed/indoor> | <shot content> | - | {} |",
        &utc::rfc3339(started)[..10]
    );
    Ok(true)
}
