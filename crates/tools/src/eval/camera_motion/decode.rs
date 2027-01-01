//! Decoding any clip to luma for `eval camera-motion` (card MB-06a): the
//! generator's v210 clips and ordinary camera files (H.264, HEVC, ProRes,
//! MOV or MP4, 8 or 10 bit). `ffprobe` gives the size, rate and frame
//! count; `ffmpeg` decodes to 16-bit grey over a pipe, read frame by frame.
//! FFmpeg is only ever run as a child process (D-009). A missing tool is an
//! error (exit 2), never a pass.

use super::register::Img;
use crate::synth::fileio::{FFMPEG_MISSING, FFPROBE_MISSING};
use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

/// What `ffprobe` says about the video stream.
#[derive(Clone, Debug, PartialEq)]
pub struct VideoInfo {
    pub width: usize,
    pub height: usize,
    /// Frames per second (from `r_frame_rate`).
    pub fps: f64,
    pub rate: String,
    pub codec: String,
    pub pix_fmt: String,
}

fn missing(tool: &str, e: &std::io::Error, msg: &str) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        msg.to_owned()
    } else {
        format!("running {tool}: {e}")
    }
}

/// Probes the first video stream.
pub fn probe(path: &Path) -> Result<VideoInfo, String> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,pix_fmt,width,height,r_frame_rate",
            "-of",
            "json",
        ])
        .arg(path)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| missing("ffprobe", &e, FFPROBE_MISSING))?;
    if !out.status.success() {
        return Err(format!(
            "{}: ffprobe failed ({}): {}",
            path.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let v: Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("{}: ffprobe output: {e}", path.display()))?;
    let s = v
        .get("streams")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .ok_or_else(|| format!("{}: no video stream", path.display()))?;
    let width = s.get("width").and_then(Value::as_u64).unwrap_or(0) as usize;
    let height = s.get("height").and_then(Value::as_u64).unwrap_or(0) as usize;
    let rate = s
        .get("r_frame_rate")
        .and_then(Value::as_str)
        .unwrap_or("0/1")
        .to_owned();
    let fps = match rate.split_once('/') {
        Some((n, d)) => {
            let (n, d) = (
                n.parse::<f64>().unwrap_or(0.0),
                d.parse::<f64>().unwrap_or(0.0),
            );
            if d > 0.0 { n / d } else { 0.0 }
        }
        None => rate.parse().unwrap_or(0.0),
    };
    if width < 96 || height < 54 || !(fps.is_finite() && fps > 0.0) {
        return Err(format!(
            "{}: unusable video stream ({width}x{height} at {rate})",
            path.display()
        ));
    }
    Ok(VideoInfo {
        width,
        height,
        fps,
        rate,
        codec: s
            .get("codec_name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        pix_fmt: s
            .get("pix_fmt")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    })
}

/// Decodes `path` to 16-bit grey and calls `each(index, image)` per frame,
/// in order; `select` limits the output to those frame indices (ascending).
/// Returns the number of frames delivered.
pub fn decode(
    path: &Path,
    info: &VideoInfo,
    select: Option<&[u32]>,
    mut each: impl FnMut(u32, Img) -> Result<(), String>,
) -> Result<u32, String> {
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-v", "error", "-nostdin", "-i"]).arg(path);
    if let Some(sel) = select {
        if sel.is_empty() {
            return Ok(0);
        }
        // A contiguous run is one term: FFmpeg's expression parser refuses
        // somewhere above a hundred (annotate::clip's DECODE_CHUNK note).
        let expr: Vec<String> = crate::annotate::clip::select_runs(sel)
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        cmd.args(["-vf", &format!("select='{}'", expr.join("+"))]);
        cmd.args(["-fps_mode", "passthrough"]);
    }
    cmd.args(["-f", "rawvideo", "-pix_fmt", "gray16le", "-"]);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| missing("ffmpeg", &e, FFMPEG_MISSING))?;
    let mut stdout = child.stdout.take().ok_or("ffmpeg: no stdout")?;
    let bytes = info.width * info.height * 2;
    let mut buf = vec![0u8; bytes];
    let mut n = 0u32;
    let mut failure = None;
    loop {
        let mut filled = 0;
        while filled < bytes {
            match stdout.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(k) => filled += k,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => {
                    failure = Some(format!("reading ffmpeg output: {e}"));
                    break;
                }
            }
        }
        if failure.is_some() || filled < bytes {
            break;
        }
        let px: Vec<f32> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| f32::from(u16::from_le_bytes(*c)) / 64.0)
            .collect();
        let index = match select {
            Some(sel) => match sel.get(n as usize) {
                Some(&i) => i,
                None => break,
            },
            None => n,
        };
        if let Err(e) = each(index, Img::new(info.width, info.height, px)) {
            failure = Some(e);
            break;
        }
        n += 1;
    }
    drop(stdout);
    let out = child
        .wait_with_output()
        .map_err(|e| format!("waiting for ffmpeg: {e}"))?;
    if let Some(e) = failure {
        return Err(e);
    }
    if !out.status.success() {
        return Err(format!(
            "{}: ffmpeg failed ({}): {}",
            path.display(),
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(n)
}
