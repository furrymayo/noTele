//! The media legs of `eval reg` (card MB-04r, D-083): the clip's own media
//! (restored in-process from its recipe when pruned), and the compressed
//! legs: encoded the way a camera card writes it (MB-06p step 1's libx264
//! recipe) and brought back through the intake path.

use crate::eval::camera_motion::decode;
use crate::synth::ballpark::clip::{self, Recipe};
use crate::synth::motion::clip_sums;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// One leg of a run: the clip as rendered, or a camera-file encode.
#[derive(Clone, Debug, PartialEq)]
pub enum Leg {
    Clean,
    /// H.264 at this rate (Mb/s at 1080p; scaled by pixel count).
    H264 {
        mbps: f64,
    },
}

impl Leg {
    pub fn parse(s: &str) -> Result<Leg, String> {
        if s == "none" || s == "clean" {
            return Ok(Leg::Clean);
        }
        let r = s
            .strip_prefix("h264:")
            .ok_or_else(|| format!("--compress {s}: want h264:<Mb/s> or none"))?;
        let mbps: f64 = r
            .parse()
            .map_err(|_| format!("--compress {s}: the rate is a number of Mb/s"))?;
        if !(mbps.is_finite() && mbps > 0.0) {
            return Err(format!("--compress {s}: the rate must be positive"));
        }
        Ok(Leg::H264 { mbps })
    }

    pub fn name(&self) -> String {
        match self {
            Leg::Clean => "clean".into(),
            Leg::H264 { mbps } => format!("h264-{mbps}mbps"),
        }
    }
}

/// The manifest root and the clip id of a clip directory, when it is inside
/// a suite.
pub fn suite_of(dir: &Path) -> Option<(PathBuf, String)> {
    let mut d = dir.parent();
    while let Some(base) = d {
        if base.join("MANIFEST.json").is_file() {
            let id = dir
                .strip_prefix(base)
                .ok()?
                .to_string_lossy()
                .replace('\\', "/");
            return Some((base.to_path_buf(), id));
        }
        d = base.parent();
    }
    None
}

/// Re-renders a pruned suite clip from its manifest recipe into `out`
/// (never into the suite): `clip.mov`, `clip.json` and `truth.jsonl`, and
/// whether the bytes equal the manifest's checksums. `full_raster` renders
/// the same recipe at 1920 x 1080 instead (a cross-check; its checksums
/// cannot match).
pub fn regenerate(
    root: &Path,
    id: &str,
    out: &Path,
    threads: usize,
    full_raster: bool,
) -> Result<bool, String> {
    let file = root.join("MANIFEST.json");
    let m: Value = serde_json::from_str(
        &std::fs::read_to_string(&file).map_err(|e| format!("{}: {e}", file.display()))?,
    )
    .map_err(|e| format!("{}: {e}", file.display()))?;
    let c = m["clips"]
        .as_array()
        .and_then(|a| a.iter().find(|c| c["id"] == id))
        .ok_or_else(|| format!("{}: no clip {id}", file.display()))?;
    let mut recipe = Recipe::from_json(&c["recipe"])?;
    if full_raster {
        recipe.raster = notele_core::geometry::ImageSize::HD_1080;
    }
    let b = clip::build(&recipe)?;
    let dir = root.join(id);
    let extra = serde_json::from_str::<Value>(
        &std::fs::read_to_string(dir.join("clip.json"))
            .map_err(|e| format!("{}: {e}", dir.display()))?,
    )
    .map_err(|e| format!("clip.json: {e}"))?["ballpark"]["extra"]
        .clone();
    let _ = std::fs::remove_dir_all(out);
    let mut log = Vec::new();
    clip::render_clip(&b, out, threads, false, &extra, false, &mut log)?;
    let got = clip_sums(out)?;
    Ok(got == c["files"])
}

fn ffmpeg(args: &[std::ffi::OsString], log: &Path) -> Result<(), String> {
    let out = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("running ffmpeg: {e}"))?;
    let mut text = crate::ingest::convert::command_line(args);
    text.push('\n');
    text.push_str(&String::from_utf8_lossy(&out.stderr));
    std::fs::write(log, text).map_err(|e| format!("{}: {e}", log.display()))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ffmpeg failed ({}), see {}",
            out.status,
            log.display()
        ))
    }
}

/// The camera-card encode of `src` at `mbps` (at 1080p, scaled by pixel
/// count): MB-06p step 1's recipe (libx264, yuv420p 8-bit, high profile,
/// `-b:v`/`-maxrate`/`-bufsize` at the rate, GOP 30, 2 B-frames, 90 kHz
/// track timescale), then the intake path: `ingest` (classifier,
/// transcode to ProRes 422 HQ and its checks) at 1920 x 1080; at any other
/// raster (the classifier accepts 1920 x 1080 only) ingest's own transcode
/// command on the encode. libx264 with threads is not bit-reproducible run
/// to run (D-080 g): each run keeps its encode log. Returns the file to
/// decode and a note.
pub fn compressed(src: &Path, mbps: f64, work: &Path) -> Result<(PathBuf, String), String> {
    std::fs::create_dir_all(work).map_err(|e| format!("{}: {e}", work.display()))?;
    let info = decode::probe(src)?;
    let rate = mbps * (info.width * info.height) as f64 / (1920.0 * 1080.0);
    let r = format!("{:.3}M", rate);
    let mp4 = work.join(format!("camera-{mbps}.mp4"));
    let args: Vec<std::ffi::OsString> = ["-v", "error", "-nostdin", "-y", "-i"]
        .iter()
        .map(Into::into)
        .chain(std::iter::once(src.as_os_str().to_owned()))
        .chain(
            [
                "-map",
                "0:v:0",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
                "-profile:v",
                "high",
                "-preset",
                "medium",
                "-b:v",
                &r,
                "-maxrate",
                &r,
                "-bufsize",
                &r,
                "-g",
                "30",
                "-bf",
                "2",
                "-video_track_timescale",
                "90000",
                "-movflags",
                "+faststart",
            ]
            .iter()
            .map(Into::into),
        )
        .chain(std::iter::once(mp4.as_os_str().to_owned()))
        .collect();
    ffmpeg(&args, &work.join(format!("encode-{mbps}.log")))?;
    let mov = work.join(format!("ingest-{mbps}.mov"));
    let _ = std::fs::remove_file(&mov);
    if (info.width, info.height) == (1920, 1080) {
        let a = [
            mp4.display().to_string(),
            "--out".into(),
            mov.display().to_string(),
            "--overwrite".into(),
        ];
        let ok = crate::ingest::main(&a)?;
        if !ok {
            return Err(format!("ingest refused {}", mp4.display()));
        }
        Ok((
            mov,
            format!(
                "libx264 {r}b/s (rate {mbps} Mb/s at 1080p), ingest (classifier, ProRes 422 HQ transcode and its checks)"
            ),
        ))
    } else {
        let a = crate::ingest::convert::ffmpeg_args(
            crate::ingest::convert::Plan::Transcode,
            &mp4,
            &mov,
        );
        ffmpeg(&a, &work.join(format!("transcode-{mbps}.log")))?;
        Ok((
            mov,
            format!(
                "libx264 {r}b/s (rate {mbps} Mb/s at 1080p scaled by pixel count), ingest's ProRes 422 HQ transcode (its classifier accepts 1920 x 1080 only, so at {}x{} the transcode command runs without it)",
                info.width, info.height
            ),
        ))
    }
}

/// Decodes a video to 10-bit luma frames (`u16`), calling `each` in order.
pub fn luma_frames(
    path: &Path,
    mut each: impl FnMut(u32, &[u16], u32, u32) -> Result<(), String>,
) -> Result<u32, String> {
    let info = decode::probe(path)?;
    let (w, h) = (info.width as u32, info.height as u32);
    let mut buf: Vec<u16> = Vec::new();
    decode::decode(path, &info, None, |n, img| {
        buf.clear();
        buf.extend(img.px.iter().map(|v| v.round().clamp(0.0, 1023.0) as u16));
        each(n, &buf, w, h)
    })
}
