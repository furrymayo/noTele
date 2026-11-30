//! T-FILEIO checks on the written clip (card M1-04, D8; docs/ACCEPTANCE.md
//! T-FILEIO, D-012): `ffprobe` must report v210, `yuv422p10le`, 1920 x
//! 1080, 60000/1001 for both rates, the frame count, limited range, BT.709
//! x3 and progressive scan; then `ffmpeg` decodes the clip to raw
//! `yuv422p10le` over a pipe and every frame's FNV-1a 64 must equal the
//! hash recorded at generation, with exactly N frames arriving (the D-012
//! end-of-stream regression).
//!
//! FFmpeg is a GPL build on the hosts seen so far: it is only ever run as a
//! child process, never linked (D-009). A missing `ffprobe` or `ffmpeg` is
//! an error (exit 2), never a silent skip.

use serde_json::Value;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};

/// The message for a missing probe tool.
pub const FFPROBE_MISSING: &str = "ffprobe not found: see scripts/bootstrap.sh";
/// The message for a missing decoder tool.
pub const FFMPEG_MISSING: &str = "ffmpeg not found: see scripts/bootstrap.sh";

/// What `ffprobe` reported for the video stream.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Probe {
    pub codec_name: String,
    pub pix_fmt: String,
    pub width: u64,
    pub height: u64,
    pub r_frame_rate: String,
    pub avg_frame_rate: String,
    pub nb_read_frames: u64,
    pub color_range: String,
    pub color_space: String,
    pub color_transfer: String,
    pub color_primaries: String,
    pub field_order: String,
    /// The raw JSON, kept for the summary.
    pub raw: Value,
}

fn missing(tool: &str, e: &std::io::Error, msg: &str) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        msg.to_owned()
    } else {
        format!("running {tool}: {e}")
    }
}

/// Runs the D8 `ffprobe` command on `clip` and parses the stream fields.
pub fn ffprobe(clip: &Path) -> Result<Probe, String> {
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-count_frames",
            "-select_streams",
            "v:0",
            "-show_entries",
            "stream=codec_name,pix_fmt,width,height,r_frame_rate,avg_frame_rate,nb_read_frames,color_range,color_space,color_transfer,color_primaries,field_order",
            "-of",
            "json",
        ])
        .arg(clip)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| missing("ffprobe", &e, FFPROBE_MISSING))?;
    if !out.status.success() {
        return Err(format!(
            "ffprobe failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let v: Value =
        serde_json::from_slice(&out.stdout).map_err(|e| format!("ffprobe output: {e}"))?;
    let stream = v
        .get("streams")
        .and_then(Value::as_array)
        .and_then(|s| s.first())
        .cloned()
        .ok_or("ffprobe reported no video stream")?;
    let s = |k: &str| {
        stream
            .get(k)
            .map(|x| match x {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            })
            .unwrap_or_default()
    };
    let n = |k: &str| {
        stream.get(k).and_then(|x| match x {
            Value::Number(n) => n.as_u64(),
            Value::String(s) => s.parse().ok(),
            _ => None,
        })
    };
    Ok(Probe {
        codec_name: s("codec_name"),
        pix_fmt: s("pix_fmt"),
        width: n("width").unwrap_or(0),
        height: n("height").unwrap_or(0),
        r_frame_rate: s("r_frame_rate"),
        avg_frame_rate: s("avg_frame_rate"),
        nb_read_frames: n("nb_read_frames").unwrap_or(0),
        color_range: s("color_range"),
        color_space: s("color_space"),
        color_transfer: s("color_transfer"),
        color_primaries: s("color_primaries"),
        field_order: s("field_order"),
        raw: stream,
    })
}

/// Every D8 expectation that the probe does not meet.
pub fn probe_problems(p: &Probe, frames: u64, width: u64, height: u64) -> Vec<String> {
    probe_problems_for(p, "v210", frames, width, height)
}

/// The T-FILEIO expectations for a file of codec `codec` (`v210`, `prores`).
pub fn probe_problems_for(
    p: &Probe,
    codec: &str,
    frames: u64,
    width: u64,
    height: u64,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut want = |name: &str, got: &str, expect: &str| {
        if got != expect {
            out.push(format!("{name} = {got:?}, expected {expect:?}"));
        }
    };
    want("codec_name", &p.codec_name, codec);
    want("pix_fmt", &p.pix_fmt, "yuv422p10le");
    want("width", &p.width.to_string(), &width.to_string());
    want("height", &p.height.to_string(), &height.to_string());
    want("r_frame_rate", &p.r_frame_rate, "60000/1001");
    want("avg_frame_rate", &p.avg_frame_rate, "60000/1001");
    want(
        "nb_read_frames",
        &p.nb_read_frames.to_string(),
        &frames.to_string(),
    );
    want("color_range", &p.color_range, "tv");
    want("color_space", &p.color_space, "bt709");
    want("color_transfer", &p.color_transfer, "bt709");
    want("color_primaries", &p.color_primaries, "bt709");
    want("field_order", &p.field_order, "progressive");
    out
}

/// Result of decoding the clip and comparing frame hashes.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Decode {
    pub frames_decoded: u64,
    pub matched: u64,
    /// Frame indices whose hash differed.
    pub mismatched: Vec<u64>,
    /// Bytes left over after the last whole frame.
    pub trailing_bytes: usize,
}

impl Decode {
    pub fn problems(&self, expected: u64) -> Vec<String> {
        let mut out = Vec::new();
        if self.frames_decoded != expected {
            out.push(format!(
                "ffmpeg decoded {} frames, expected {expected} (D-012 end-of-stream check)",
                self.frames_decoded
            ));
        }
        if !self.mismatched.is_empty() {
            out.push(format!(
                "{} decoded frames differ from the generated frames (first: {:?})",
                self.mismatched.len(),
                self.mismatched.first()
            ));
        }
        if self.trailing_bytes != 0 {
            out.push(format!(
                "{} trailing bytes after the last whole frame",
                self.trailing_bytes
            ));
        }
        out
    }
}

/// Decodes `clip` with `ffmpeg -v error -i clip -f rawvideo -pix_fmt
/// yuv422p10le -`, reading the pipe frame by frame, and hashes each frame
/// against `hashes` (FNV-1a 64 of the `Planar16` bytes).
pub fn decode_and_compare(
    clip: &Path,
    hashes: &[u64],
    frame_bytes: usize,
) -> Result<Decode, String> {
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(clip)
        .args(["-f", "rawvideo", "-pix_fmt", "yuv422p10le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| missing("ffmpeg", &e, FFMPEG_MISSING))?;
    let mut stdout = child.stdout.take().ok_or("ffmpeg: no stdout")?;
    let mut buf = vec![0u8; frame_bytes];
    let mut result = Decode::default();
    loop {
        // Read exactly one frame, or whatever is left at the end.
        let mut filled = 0;
        while filled < frame_bytes {
            match stdout.read(&mut buf[filled..]) {
                Ok(0) => break,
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("reading ffmpeg output: {e}")),
            }
        }
        if filled == 0 {
            break;
        }
        if filled < frame_bytes {
            result.trailing_bytes = filled;
            break;
        }
        let h = super::hash::fnv1a64(&buf);
        let i = result.frames_decoded;
        match hashes.get(i as usize) {
            Some(&want) if want == h => result.matched += 1,
            _ => result.mismatched.push(i),
        }
        result.frames_decoded += 1;
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("waiting for ffmpeg: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "ffmpeg failed ({}): {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(result)
}

/// Checks that both tools exist (so a run fails before rendering).
pub fn require_tools() -> Result<(), String> {
    for (tool, msg) in [("ffprobe", FFPROBE_MISSING), ("ffmpeg", FFMPEG_MISSING)] {
        Command::new(tool)
            .arg("-version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(|e| missing(tool, &e, msg))?;
    }
    Ok(())
}

/// Why `synth suite` reports T-FILEIO NOT RUN when the tools are missing.
pub const NOT_RUN_REASON: &str = "ffprobe/ffmpeg not installed (bootstrap tier 2; CI installs them with the --ci set and requires them, D-025)";

/// One line with every value T-FILEIO checked, for the log (the CI log is
/// the CI evidence, D-025): the probe's stream fields and the decode count.
pub fn values_line(p: &Probe, d: &Decode, frames: u64) -> String {
    format!(
        "codec {} pix_fmt {} {}x{} r {} avg {} nb_read_frames {} of {frames}; range {} space {} transfer {} primaries {} field_order {}; ffmpeg decode {} of {frames} frames, {} hashes matched, {} mismatched, {} trailing bytes",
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
        p.field_order,
        d.frames_decoded,
        d.matched,
        d.mismatched.len(),
        d.trailing_bytes,
    )
}

/// Whether both tools exist (`synth suite` runs T-FILEIO only then).
pub fn tools_present() -> bool {
    require_tools().is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_problems_list_every_mismatch() {
        let good = Probe {
            codec_name: "v210".into(),
            pix_fmt: "yuv422p10le".into(),
            width: 1920,
            height: 1080,
            r_frame_rate: "60000/1001".into(),
            avg_frame_rate: "60000/1001".into(),
            nb_read_frames: 12,
            color_range: "tv".into(),
            color_space: "bt709".into(),
            color_transfer: "bt709".into(),
            color_primaries: "bt709".into(),
            field_order: "progressive".into(),
            raw: Value::Null,
        };
        assert!(probe_problems(&good, 12, 1920, 1080).is_empty());
        let line = values_line(
            &good,
            &Decode {
                frames_decoded: 12,
                matched: 12,
                ..Decode::default()
            },
            12,
        );
        for want in [
            "codec v210 pix_fmt yuv422p10le 1920x1080",
            "nb_read_frames 12 of 12",
            "range tv space bt709 transfer bt709 primaries bt709 field_order progressive",
            "decode 12 of 12 frames, 12 hashes matched, 0 mismatched, 0 trailing bytes",
        ] {
            assert!(line.contains(want), "{want:?} not in {line:?}");
        }
        let mut bad = good.clone();
        bad.nb_read_frames = 11;
        bad.color_range = "pc".into();
        let p = probe_problems(&bad, 12, 1920, 1080);
        assert_eq!(p.len(), 2, "{p:?}");
        assert!(p[0].contains("nb_read_frames"));
        assert!(p[1].contains("color_range"));
        let d = Decode {
            frames_decoded: 11,
            matched: 10,
            mismatched: vec![3],
            trailing_bytes: 5,
        };
        assert_eq!(d.problems(12).len(), 3);
        assert!(
            Decode {
                frames_decoded: 12,
                matched: 12,
                ..Decode::default()
            }
            .problems(12)
            .is_empty()
        );
    }

    #[test]
    fn missing_tool_message_names_bootstrap() {
        let e = std::io::Error::from(std::io::ErrorKind::NotFound);
        assert_eq!(missing("ffprobe", &e, FFPROBE_MISSING), FFPROBE_MISSING);
        let e = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
        assert!(missing("ffprobe", &e, FFPROBE_MISSING).starts_with("running ffprobe"));
        // A missing binary is reported, not skipped.
        let r = Command::new("notele-no-such-tool-xyz").output();
        assert!(r.is_err());
    }
}
