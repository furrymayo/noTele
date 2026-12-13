//! The `record-ndi` implementation (built with `--features ndi`).

use crate::fileio::imp::{Case, Reference, check_written};
use crate::report::utc;
use crate::synth::fileio as ff;
use notele_core::video::PixelLayout;
use notele_io::file::{FRAME_BYTES, FileCodec, FileOutput, gstreamer_version, missing_elements};
use notele_io::ndi::{
    self, Availability, NdiInput, OpenOptions, Samples, SenderClock, SenderRef, SourceFrame,
};
use notele_io::{FrameBuf, FrameBufMut, IoError, SignalStatus, VideoInput, VideoOutput};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(test)]
mod tests;

/// 1080p59.94: frames per second as a ratio.
const RATE_NUM: u64 = 60_000;
const RATE_DEN: u64 = 1_001;
/// Per-call capture wait; the connect and frame timeouts bound the rest.
const POLL: Duration = Duration::from_secs(1);
const FINISH: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, PartialEq, Eq)]
enum RecordFrom {
    Ndi(SenderRef),
    Test(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Record {
    source: RecordFrom,
    out: PathBuf,
    frames: u64,
    connect_timeout: Duration,
    clock: SenderClock,
    overwrite: bool,
    keep_failed: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Cmd {
    List { wait: Duration },
    Record(Record),
}

fn secs(flag: &str, v: &str) -> Result<Duration, String> {
    let s: f64 = v
        .parse()
        .map_err(|_| format!("{flag}: '{v}' is not a number of seconds"))?;
    if !(s.is_finite() && s > 0.0 && s <= 86_400.0) {
        return Err(format!("{flag}: {v} s is out of range (0 to 86400)"));
    }
    Ok(Duration::from_secs_f64(s))
}

/// Frames in `s` seconds at 1080p59.94, rounded down, at least one.
fn frames_in(s: Duration) -> u64 {
    let ms = u64::try_from(s.as_millis()).unwrap_or(u64::MAX / RATE_NUM);
    (ms * RATE_NUM / (RATE_DEN * 1000)).max(1)
}

fn parse(args: &[String]) -> Result<Cmd, String> {
    let mut list = false;
    let mut wait = Duration::from_secs(3);
    let mut source = None;
    let mut out = None;
    let mut frames = None;
    let mut connect_timeout = Duration::from_secs(10);
    let mut clock = SenderClock::Timecode;
    let (mut overwrite, mut keep_failed) = (false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = || {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{a} needs a value\n{}", super::USAGE))
        };
        match a.as_str() {
            "--list" => list = true,
            "--wait" => wait = secs(a, &val()?)?,
            "--source" => {
                let v = val()?;
                source = Some(RecordFrom::Ndi(
                    SenderRef::parse(&v).map_err(|e| e.to_string())?,
                ));
            }
            "--test-source" => source = Some(RecordFrom::Test(val()?)),
            "--out" => out = Some(PathBuf::from(val()?)),
            "--seconds" => frames = Some(frames_in(secs(a, &val()?)?)),
            "--frames" => {
                let v = val()?;
                let n: u64 = v
                    .parse()
                    .ok()
                    .filter(|&n| n > 0)
                    .ok_or_else(|| format!("--frames: '{v}' is not a positive count"))?;
                frames = Some(n);
            }
            "--connect-timeout" => connect_timeout = secs(a, &val()?)?,
            "--clock" => clock = SenderClock::parse(&val()?).map_err(|e| e.to_string())?,
            "--overwrite" => overwrite = true,
            "--keep-failed" => keep_failed = true,
            "-h" | "--help" => return Err(super::USAGE.into()),
            other => return Err(format!("unknown argument '{other}'\n{}", super::USAGE)),
        }
    }
    if list {
        if source.is_some() || out.is_some() || frames.is_some() {
            return Err(format!("--list takes only --wait\n{}", super::USAGE));
        }
        return Ok(Cmd::List { wait });
    }
    let missing = |what: &str| format!("{what} is required\n{}", super::USAGE);
    let source = source.ok_or_else(|| missing("--list, --source or --test-source"))?;
    let out = out.ok_or_else(|| missing("--out"))?;
    let frames = frames.ok_or_else(|| missing("--seconds or --frames"))?;
    Ok(Cmd::Record(Record {
        source,
        out,
        frames,
        connect_timeout,
        clock,
        overwrite,
        keep_failed,
    }))
}

pub fn main(args: &[String]) -> Result<bool, String> {
    match parse(args)? {
        Cmd::List { wait } => list(wait),
        Cmd::Record(r) => record(&r),
    }
}

fn unavailable(why: &str) -> String {
    format!("NDI unavailable: {why}")
}

fn list(wait: Duration) -> Result<bool, String> {
    let version = match ndi::availability() {
        Availability::Available { plugin_version } => plugin_version,
        Availability::Unavailable(why) => return Err(unavailable(&why)),
    };
    let senders = ndi::list_senders(wait).map_err(|e| e.to_string())?;
    println!(
        "record-ndi: NDI plugin {version}; {} sender(s) found in {:.1} s",
        senders.len(),
        wait.as_secs_f64()
    );
    for s in &senders {
        if s.address.is_empty() {
            println!("  {}", s.name);
        } else {
            println!("  {}    ({})", s.name, s.address);
        }
    }
    if senders.is_empty() {
        println!(
            "  none: discovery may not cross subnets; give the sender by address with --source <host:port>, or wait longer with --wait"
        );
    }
    Ok(true)
}

/// Why a recording was refused, or `None` for a clean one.
struct Outcome {
    refused: Option<String>,
    frames: u64,
    first: Option<SourceFrame>,
    reserved_codes: u64,
}

/// The temporary name a clip is written under until it passes.
fn recording_path(out: &Path) -> PathBuf {
    let mut s = out.as_os_str().to_owned();
    s.push(".recording");
    PathBuf::from(s)
}

fn capture_loop(input: &mut NdiInput, out: &mut FileOutput, r: &Record) -> Outcome {
    let mut o = Outcome {
        refused: None,
        frames: 0,
        first: None,
        reserved_codes: 0,
    };
    let mut buf = vec![0u8; FRAME_BYTES];
    let (mut audio, mut anc) = (Vec::new(), notele_io::AncBuf::default());
    let t0 = Instant::now();
    let mut next_seq = 0u64;
    let progress_every = (RATE_NUM / RATE_DEN) * 10;
    while o.frames < r.frames {
        let got = input.capture(
            FrameBufMut {
                layout: PixelLayout::Planar16,
                video: &mut buf,
                audio: &mut audio,
                anc: &mut anc,
            },
            POLL,
        );
        let info = match got {
            Ok(i) => i,
            Err(IoError::Timeout) => {
                if o.frames == 0 && t0.elapsed() > r.connect_timeout + POLL {
                    o.refused = Some(format!(
                        "no frame from {} within {:.0} s",
                        input.origin(),
                        r.connect_timeout.as_secs_f64()
                    ));
                    return o;
                }
                continue;
            }
            Err(IoError::EndOfStream) => {
                o.refused = Some(format!(
                    "{} stopped (or sent nothing for the frame timeout) after {} of {} frames",
                    input.origin(),
                    o.frames,
                    r.frames
                ));
                return o;
            }
            Err(e) => {
                o.refused = Some(format!("receiving frame {}: {e}", o.frames));
                return o;
            }
        };
        let Some(src) = input.last_frame().cloned() else {
            o.refused = Some("a frame arrived without its source description".into());
            return o;
        };
        if let SignalStatus::WrongFormat(_) = info.signal {
            o.refused = Some(format!(
                "source format refused at frame {} (SPEC §6.1: 1080p59.94 Y'CbCr 4:2:2 BT.709 limited, 8-bit widened or 10-bit): {}",
                o.frames,
                src.problems.join("; ")
            ));
            o.first.get_or_insert(src);
            return o;
        }
        if let Some(first) = &o.first
            && first.format != src.format
        {
            o.refused = Some(format!(
                "source format changed at frame {}: {:?} became {:?}",
                o.frames, first.format, src.format
            ));
            return o;
        }
        if info.device_sequence != next_seq {
            o.refused = Some(if info.device_sequence == u64::MAX {
                format!(
                    "frame {}: the sender's timestamps went backwards (sender restarted?)",
                    o.frames
                )
            } else if info.device_sequence < next_seq {
                format!(
                    "frame {}: repeated frame (timestamp index {} again, expected {next_seq}); if the sender's timecode is fixed or coarse, try --clock timestamp",
                    o.frames, info.device_sequence
                )
            } else {
                format!(
                    "frame {}: {} frame(s) lost before it (timestamp index {}, expected {next_seq}); a recording must be clean. Lost frames that recur point at the network, or at this machine encoding ProRes slower than real time (the receive queue then overflows; record on a faster machine). If the sender's own timecode does not step one frame per frame, try --clock timestamp",
                    o.frames,
                    info.device_sequence - next_seq,
                    info.device_sequence
                )
            });
            return o;
        }
        next_seq += 1;
        o.reserved_codes += src.stats.reserved_codes;
        o.first.get_or_insert(src);
        let presented = out.wait_tick(POLL).and_then(|_| {
            out.present(
                FrameBuf {
                    layout: PixelLayout::Planar16,
                    video: &buf,
                    audio: &[],
                    anc: &[],
                },
                POLL * 10,
            )
        });
        if let Err(e) = presented {
            o.refused = Some(format!("writing frame {}: {e}", o.frames));
            return o;
        }
        o.frames += 1;
        if o.frames.is_multiple_of(progress_every) {
            eprintln!(
                "record-ndi: {} / {} frames ({:.0} s)",
                o.frames,
                r.frames,
                t0.elapsed().as_secs_f64()
            );
        }
    }
    o
}

/// `sha256sum`, else `shasum -a 256` (macOS); the hex digest.
fn sha256(path: &Path) -> Result<String, String> {
    let tries: [(&str, &[&str]); 2] = [("sha256sum", &[]), ("shasum", &["-a", "256"])];
    for (tool, args) in tries {
        let Ok(o) = Command::new(tool)
            .args(args)
            .arg(path)
            .stdin(Stdio::null())
            .output()
        else {
            continue;
        };
        if o.status.success()
            && let Some(h) = String::from_utf8_lossy(&o.stdout).split_whitespace().next()
            && h.len() == 64
            && h.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Ok(h.to_ascii_lowercase());
        }
    }
    Err("neither sha256sum nor shasum could hash the clip".into())
}

/// The ProRes profile ffprobe reads (`HQ` for 422 HQ).
fn prores_profile(path: &Path) -> Result<String, String> {
    let o = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=profile",
            "-of",
            "default=nw=1:nk=1",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    Ok(String::from_utf8_lossy(&o.stdout).trim().to_owned())
}

fn source_label(input: &NdiInput, first: Option<&SourceFrame>) -> String {
    if !input.is_ndi() {
        return "TEST SOURCE, not NDI, not footage".into();
    }
    match first.and_then(|f| f.samples) {
        Some(Samples::Uyvy8) => "NDI, 8-bit".into(),
        Some(Samples::Planar10) => "NDI, 10-bit".into(),
        None => "NDI".into(),
    }
}

fn record(r: &Record) -> Result<bool, String> {
    if r.out.exists() && !r.overwrite {
        return Err(format!(
            "{} exists; choose another --out or pass --overwrite",
            r.out.display()
        ));
    }
    let name = r
        .out
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| {
            n.len() > 4
                && n.ends_with(".mov")
                && n.starts_with(|c: char| c.is_ascii_alphanumeric())
                && n.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
        })
        .ok_or_else(|| {
            format!(
                "--out {}: the file name must end in .mov and use only letters, digits, '.', '_' and '-' (testdata/real/MANIFEST.md naming)",
                r.out.display()
            )
        })?
        .to_owned();
    if let Some(dir) = r.out.parent().filter(|d| !d.as_os_str().is_empty())
        && !dir.is_dir()
    {
        return Err(format!("{}: no such directory", dir.display()));
    }
    if let RecordFrom::Ndi(_) = r.source
        && let Availability::Unavailable(why) = ndi::availability()
    {
        return Err(unavailable(&why));
    }
    ff::require_tools()?;
    let gst = gstreamer_version().map_err(|e| e.to_string())?;
    let missing = missing_elements().map_err(|e| e.to_string())?;
    if !missing.is_empty() {
        return Err(format!(
            "{gst} lacks the elements {missing:?}: install the GStreamer packages of scripts/bootstrap.sh"
        ));
    }
    let mut input = match &r.source {
        RecordFrom::Ndi(s) => NdiInput::open(
            s,
            &OpenOptions {
                connect_timeout: r.connect_timeout,
                clock: r.clock,
                ..OpenOptions::default()
            },
        ),
        RecordFrom::Test(d) => NdiInput::open_test_source(d),
    }
    .map_err(|e| e.to_string())?;
    let tmp = recording_path(&r.out);
    let _ = std::fs::remove_file(&tmp);
    let started = utc::now_secs();
    println!(
        "record-ndi: {} -> {} ({} frames, {:.1} s at 59.94); {gst}",
        input.origin(),
        r.out.display(),
        r.frames,
        r.frames as f64 * RATE_DEN as f64 / RATE_NUM as f64
    );
    let mut out = FileOutput::create(&tmp, FileCodec::ProresHq)
        .map_err(|e| format!("{}: {e}", tmp.display()))?;
    let t0 = Instant::now();
    let o = capture_loop(&mut input, &mut out, r);
    let audio = input.audio_seen();
    let label = source_label(&input, o.first.as_ref());
    drop(input);
    let refuse = |why: String, keep: bool| -> Result<bool, String> {
        println!("record-ndi: REFUSED: {why}");
        if keep {
            println!("record-ndi: kept for inspection: {}", tmp.display());
        } else {
            let _ = std::fs::remove_file(&tmp);
        }
        Ok(false)
    };
    if let Some(why) = o.refused {
        drop(out);
        return refuse(why, false);
    }
    let summary = match out.finish(FINISH) {
        Ok(s) => s,
        Err(e) => return refuse(format!("finishing the file: {e}"), r.keep_failed),
    };
    let rec_ms = t0.elapsed().as_millis();

    // T-FILEIO's checks on what was written.
    let mut case = Case {
        name: "record",
        codec: "prores",
        frames: o.frames,
        muxed: Some(summary.frames_muxed),
        tags_judged: true,
        ..Case::default()
    };
    let c0 = Instant::now();
    check_written(&tmp, Reference::Ffmpeg, &mut case);
    match prores_profile(&tmp) {
        Ok(p) if p == "HQ" => {}
        Ok(p) => case
            .probe_problems
            .push(format!("profile = {p:?}, expected \"HQ\" (ProRes 422 HQ)")),
        Err(e) => case.errors.push(e),
    }
    case.millis = u64::try_from(c0.elapsed().as_millis()).unwrap_or(u64::MAX);
    println!("T-FILEIO {}", case.line());
    let failed = case.metrics().iter().any(|m| m.pass() == Some(false));
    if failed || !case.errors.is_empty() || !case.probe_problems.is_empty() {
        return refuse(
            "the written file failed the T-FILEIO checks (line above)".into(),
            r.keep_failed,
        );
    }

    let digest = sha256(&tmp)?;
    std::fs::rename(&tmp, &r.out)
        .map_err(|e| format!("renaming {} to {}: {e}", tmp.display(), r.out.display()))?;
    let first = o.first.as_ref();
    let fmt = first.map(|f| &f.format);
    let sidecar = json!({
        "schema_version": 1,
        "tool": "notele-tools record-ndi",
        "file": name,
        "sha256": digest,
        "source": label,
        "is_ndi": !matches!(r.source, RecordFrom::Test(_)),
        "ndi_plugin": ndi::plugin_version(),
        "gstreamer": gst,
        "received_format": fmt.map(|f| json!({
            "pixel_format": f.pixel_format,
            "width": f.width,
            "height": f.height,
            "rate": format!("{}/{}", f.fps_num, f.fps_den),
            "progressive": f.progressive,
            "bit_depth": f.bit_depth,
            "colorimetry": f.colorimetry,
        })),
        "widened_8_to_10": first.and_then(|f| f.samples) == Some(Samples::Uyvy8),
        "reserved_8bit_codes": o.reserved_codes,
        "frames": o.frames,
        "audio_buffers_not_recorded": audio.buffers,
        "audio_caps": audio.caps,
        "started_utc": utc::rfc3339(started),
        "record_ms": rec_ms,
        "fileio_check": case.line(),
    });
    let side = {
        let mut s = r.out.as_os_str().to_owned();
        s.push(".record.json");
        PathBuf::from(s)
    };
    std::fs::write(
        &side,
        serde_json::to_string_pretty(&sidecar).map_err(|e| e.to_string())? + "\n",
    )
    .map_err(|e| format!("{}: {e}", side.display()))?;

    let secs = o.frames as f64 * RATE_DEN as f64 / RATE_NUM as f64;
    println!(
        "record-ndi: OK: {} ({} frames, {secs:.1} s), details in {}",
        r.out.display(),
        o.frames,
        side.display()
    );
    if o.reserved_codes > 0 {
        println!(
            "record-ndi: note: {} samples carried 8-bit codes 0 or 255 (SDI timing codes); widened like any other code, not clamped",
            o.reserved_codes
        );
    }
    if audio.buffers > 0 {
        println!(
            "record-ndi: note: the sender also sent audio ({} buffers, {}); audio is not recorded (SPEC §6.4, video only in Phase 1)",
            audio.buffers,
            audio.caps.as_deref().unwrap_or("format unknown")
        );
    }
    println!("add to testdata/real/SHA256SUMS:\n{digest}  {name}");
    println!(
        "add to testdata/real/MANIFEST.md (fill in the <...> fields; describe the shot, never the place):\n| {name} | {label} | <camera id> | <lens> | 1920x1080p59.94 ProRes 422 HQ 10-bit | {} | {secs:.1} s | <day/night/shadow/mixed> | <shot content> | - | {} |",
        o.frames,
        &utc::rfc3339(started)[..10]
    );
    Ok(true)
}
