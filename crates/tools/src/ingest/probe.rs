//! What `ffprobe` reports about a camera file: the first video stream, the
//! other streams (audio, timecode) and the container, parsed from
//! `ffprobe -show_streams -show_format -of json`. The classifier
//! ([`super::classify`]) judges a [`MediaProbe`], so it is tested on canned
//! JSON; only [`probe`] runs the tool (a child process, never linked; D-009).

use crate::synth::fileio::FFPROBE_MISSING;
use serde_json::Value;
use std::path::Path;
use std::process::{Command, Stdio};

/// The first video stream, as `ffprobe` describes it. Fields `ffprobe`
/// leaves out (or reports as `unknown`) are empty strings or `None`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct VideoStream {
    pub codec_name: String,
    pub profile: String,
    pub pix_fmt: String,
    pub width: u64,
    pub height: u64,
    pub r_frame_rate: String,
    pub avg_frame_rate: String,
    pub field_order: String,
    pub color_range: String,
    pub color_space: String,
    pub color_transfer: String,
    pub color_primaries: String,
    /// The stream's bit rate from its header, bits per second.
    pub bit_rate: Option<u64>,
    /// The container's frame count for the stream (not a decode).
    pub nb_frames: Option<u64>,
    pub duration_s: Option<f64>,
}

/// An audio stream (reported, never judged).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AudioStream {
    pub codec_name: String,
    pub channels: u64,
    pub sample_rate: String,
}

/// Everything the classifier looks at.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MediaProbe {
    pub video: Option<VideoStream>,
    /// Video streams after the first (a thumbnail track, say): ignored.
    pub extra_video: usize,
    pub audio: Vec<AudioStream>,
    /// Streams of other types (a QuickTime timecode track is `data`).
    pub other_streams: Vec<String>,
    pub format_name: String,
    pub format_bit_rate: Option<u64>,
    pub format_duration_s: Option<f64>,
    pub format_size: Option<u64>,
    /// Bytes of the first video stream's packets, summed; filled by
    /// [`probe`] only when the stream header carries no bit rate.
    pub video_bytes: Option<u64>,
    /// The raw `ffprobe` JSON, for the sidecar.
    pub raw: Value,
}

/// `ffprobe` writes `unknown` (text output) or omits the key (JSON) for a
/// colour field a file does not carry; both are "not tagged".
fn tagged(s: &str) -> String {
    match s {
        "unknown" | "unspecified" | "N/A" => String::new(),
        other => other.to_owned(),
    }
}

fn str_of(v: &Value, key: &str) -> String {
    match v.get(key) {
        Some(Value::String(s)) => tagged(s),
        Some(Value::Null) | None => String::new(),
        Some(other) => other.to_string(),
    }
}

fn u64_of(v: &Value, key: &str) -> Option<u64> {
    match v.get(key)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn f64_of(v: &Value, key: &str) -> Option<f64> {
    match v.get(key)? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
    .filter(|x| x.is_finite() && *x >= 0.0)
}

/// Parses the JSON of `ffprobe -show_streams -show_format -of json`.
pub fn parse_probe_json(v: &Value) -> Result<MediaProbe, String> {
    let streams = v
        .get("streams")
        .and_then(Value::as_array)
        .ok_or("ffprobe output has no \"streams\" array")?;
    let mut p = MediaProbe {
        raw: v.clone(),
        ..MediaProbe::default()
    };
    for s in streams {
        match str_of(s, "codec_type").as_str() {
            "video" => {
                if p.video.is_some() {
                    p.extra_video += 1;
                    continue;
                }
                p.video = Some(VideoStream {
                    codec_name: str_of(s, "codec_name"),
                    profile: str_of(s, "profile"),
                    pix_fmt: str_of(s, "pix_fmt"),
                    width: u64_of(s, "width").unwrap_or(0),
                    height: u64_of(s, "height").unwrap_or(0),
                    r_frame_rate: str_of(s, "r_frame_rate"),
                    avg_frame_rate: str_of(s, "avg_frame_rate"),
                    field_order: str_of(s, "field_order"),
                    color_range: str_of(s, "color_range"),
                    color_space: str_of(s, "color_space"),
                    color_transfer: str_of(s, "color_transfer"),
                    color_primaries: str_of(s, "color_primaries"),
                    bit_rate: u64_of(s, "bit_rate"),
                    nb_frames: u64_of(s, "nb_frames"),
                    duration_s: f64_of(s, "duration"),
                });
            }
            "audio" => p.audio.push(AudioStream {
                codec_name: str_of(s, "codec_name"),
                channels: u64_of(s, "channels").unwrap_or(0),
                sample_rate: str_of(s, "sample_rate"),
            }),
            other => {
                let tag = str_of(s, "codec_tag_string");
                let name = str_of(s, "codec_name");
                p.other_streams
                    .push(match (name.is_empty(), tag.is_empty()) {
                        (false, _) => format!("{other} ({name})"),
                        (true, false) => format!("{other} ({tag})"),
                        (true, true) => other.to_owned(),
                    });
            }
        }
    }
    if let Some(f) = v.get("format") {
        p.format_name = str_of(f, "format_name");
        p.format_bit_rate = u64_of(f, "bit_rate");
        p.format_duration_s = f64_of(f, "duration");
        p.format_size = u64_of(f, "size");
    }
    Ok(p)
}

fn run_ffprobe(args: &[&str], path: &Path) -> Result<Vec<u8>, String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error"])
        .args(args)
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                FFPROBE_MISSING.to_owned()
            } else {
                format!("running ffprobe: {e}")
            }
        })?;
    if !out.status.success() {
        return Err(format!(
            "ffprobe failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

/// Whether a probe failure means the tool itself is missing (exit 2 for
/// the caller) rather than a file it could not read (a refusal).
pub fn is_tool_missing(e: &str) -> bool {
    e == FFPROBE_MISSING || e.starts_with("running ffprobe")
}

/// Probes `path`. When the video stream header has no bit rate, the
/// stream's packet sizes are summed (a demux, no decode) so the
/// classifier can compute it.
pub fn probe(path: &Path) -> Result<MediaProbe, String> {
    let out = run_ffprobe(&["-show_streams", "-show_format", "-of", "json"], path)?;
    let v: Value = serde_json::from_slice(&out).map_err(|e| format!("ffprobe output: {e}"))?;
    let mut p = parse_probe_json(&v)?;
    if let Some(video) = &p.video
        && video.bit_rate.is_none()
    {
        p.video_bytes = Some(video_stream_bytes(path)?);
    }
    Ok(p)
}

/// Sum of the first video stream's packet sizes, in bytes.
pub fn video_stream_bytes(path: &Path) -> Result<u64, String> {
    let out = run_ffprobe(
        &[
            "-select_streams",
            "v:0",
            "-show_entries",
            "packet=size",
            "-of",
            "csv=p=0",
        ],
        path,
    )?;
    let text = String::from_utf8_lossy(&out);
    let mut total = 0u64;
    for line in text.lines() {
        let field = line.split(',').next().unwrap_or("").trim();
        if field.is_empty() {
            continue;
        }
        let n: u64 = field
            .parse()
            .map_err(|_| format!("ffprobe packet size {field:?} is not a number"))?;
        total = total.saturating_add(n);
    }
    Ok(total)
}

/// FFmpeg's decode of the first video stream, one MD5 per frame
/// (`-f framemd5`): the frame count is its length, and two files whose
/// lists are equal decode to the same pictures.
pub fn framemd5(path: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-f", "framemd5", "-"])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                crate::synth::fileio::FFMPEG_MISSING.to_owned()
            } else {
                format!("running ffmpeg: {e}")
            }
        })?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg framemd5 failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut md5s = Vec::new();
    for line in text.lines() {
        if line.starts_with('#') || line.trim().is_empty() {
            continue;
        }
        let h = line.rsplit(',').next().unwrap_or("").trim();
        if h.len() != 32 || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(format!("ffmpeg framemd5 line not understood: {line:?}"));
        }
        md5s.push(h.to_owned());
    }
    Ok(md5s)
}
