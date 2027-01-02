//! Opening a clip for annotation: where the video is, where the
//! annotations go, its raster, frame count and rate, and decoding chosen
//! frames through the FFmpeg CLI (run as a child process, never linked,
//! D-009; the same tool `synth` uses for T-FILEIO).
//!
//! A clip is either a video file (Caleb's footage, ProRes 422 HQ) or a
//! `notele-tools synth` clip directory (its `clip.mov`).
//!
//! A video file is judged before anything else by the one classifier of
//! camera files (`ingest::classify_path`, audit A8): what the footage
//! directory refuses (interlaced, 29.97, full range, non-BT.709 colour,
//! variable rate, ...) is refused here with the same reasons, a camera
//! format the ingest would accept (H.264, HQX, other ProRes profiles) is
//! refused with "run `notele-tools ingest` on it first", and only the
//! internal format opens: ProRes 422 HQ or v210, `yuv422p10le`, 1080p59.94.
//! Untagged colour opens with the classifier's assumption note, which the
//! tool prints and the page shows. A synthetic clip directory is not
//! judged (its generator wrote it). Nothing is deinterlaced, bobbed or
//! frame-doubled.

use crate::fileio::sha256 as sha256_file;
use crate::synth::colour::{self, Planar};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Manifest file names that mark the root of an annotation set.
const MANIFESTS: [&str; 2] = ["MANIFEST.json", "MANIFEST.md"];
/// How many directories up to look for a manifest.
const MANIFEST_DEPTH: usize = 4;
/// Frames chosen when none are given.
pub const DEFAULT_FRAME_COUNT: u32 = 8;

/// A clip ready to annotate.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipSource {
    /// The video file.
    pub video: PathBuf,
    /// The synthetic clip directory, when the clip is one.
    pub synth_dir: Option<PathBuf>,
    /// Root of the annotation set: the directory holding the nearest
    /// manifest, else the clip's parent directory.
    pub root: PathBuf,
    /// The clip (file or synthetic directory) relative to `root`,
    /// `/`-separated.
    pub rel: String,
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub rate_num: u32,
    pub rate_den: u32,
    /// Lowercase hex SHA-256 of the video file's bytes (D-043): the
    /// annotation file is bound to it.
    pub sha256: String,
    /// The classifier's notes on a video file (the untagged-colour
    /// assumption, ignored streams); empty for a synthetic clip.
    pub notes: Vec<String>,
}

/// What `open` says when a camera file is not in the internal format.
pub const INGEST_FIRST: &str = "run `notele-tools ingest` on it first";

/// Judges a video file for annotation (see the module doc): the
/// classifier's camera rules, then the internal format. Returns the
/// classifier's notes.
fn classify_file(video: &Path) -> Result<Vec<String>, String> {
    use crate::ingest::Classification;
    let shown = video.display();
    match crate::ingest::classify_path(video)? {
        Classification::Refuse { reasons, .. } => Err(format!(
            "{shown}: refused for annotation (the footage set refuses it too):\n  {}",
            reasons.join("\n  ")
        )),
        Classification::Accept {
            format,
            notes,
            probe,
            ..
        } => {
            let Some(v) = &probe.video else {
                return Err(format!("{shown}: no video stream"));
            };
            let internal_codec = matches!(
                (v.codec_name.as_str(), v.profile.as_str()),
                ("prores", "HQ") | ("v210", _)
            );
            if !internal_codec || v.pix_fmt != "yuv422p10le" {
                return Err(format!(
                    "{shown}: {format}: not the internal format (ProRes 422 HQ or v210, yuv422p10le, 1080p59.94 progressive); {INGEST_FIRST} (the original stays outside the footage directory)"
                ));
            }
            Ok(notes)
        }
    }
}

pub(crate) fn find_root(start: &Path) -> Option<PathBuf> {
    let mut dir = Some(start);
    for _ in 0..=MANIFEST_DEPTH {
        let d = dir?;
        if MANIFESTS.iter().any(|m| d.join(m).is_file()) {
            return Some(d.to_path_buf());
        }
        dir = d.parent();
    }
    None
}

fn rel_path(root: &Path, p: &Path) -> String {
    let r = p.strip_prefix(root).unwrap_or(p);
    r.components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect::<Vec<_>>()
        .join("/")
}

/// Splits `60000/1001`.
fn parse_rate(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once('/')?;
    let (a, b) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    (a > 0 && b > 0).then_some((a, b))
}

fn missing_tool(tool: &str, e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        format!(
            "{tool} not found: annotate decodes frames with the FFmpeg CLI (scripts/bootstrap.sh, tier 2)"
        )
    } else {
        format!("running {tool}: {e}")
    }
}

fn ffprobe_json(video: &Path, extra: &[&str], entries: &str) -> Result<Value, String> {
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0"])
        .args(extra)
        .args(["-show_entries", entries, "-of", "json"])
        .arg(video)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| missing_tool("ffprobe", &e))?;
    if !out.status.success() {
        return Err(format!(
            "ffprobe {}: {}",
            video.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("ffprobe output: {e}"))
}

fn stream_u64(v: &Value, key: &str) -> Option<u64> {
    let x = &v["streams"][0][key];
    x.as_u64()
        .or_else(|| x.as_str().and_then(|s| s.parse().ok()))
}

/// Opens a clip given as a video file or a synthetic clip directory.
pub fn open(arg: &Path) -> Result<ClipSource, String> {
    let (video, synth_dir, named, notes) = if arg.is_dir() {
        let mov = arg.join("clip.mov");
        if !mov.is_file() {
            return Err(format!(
                "{}: a directory must be a synth clip directory with clip.mov; give a video file instead",
                arg.display()
            ));
        }
        let synth = arg.join("clip.json").is_file().then(|| arg.to_path_buf());
        (mov, synth, arg.to_path_buf(), Vec::new())
    } else if arg.is_file() {
        let notes = classify_file(arg)?;
        (arg.to_path_buf(), None, arg.to_path_buf(), notes)
    } else {
        return Err(format!("{}: no such clip file or directory", arg.display()));
    };
    let named = named.canonicalize().unwrap_or(named);
    let parent = named.parent().map(Path::to_path_buf).unwrap_or_default();
    let root = find_root(&parent).unwrap_or(parent);
    let rel = rel_path(&root, &named);

    let v = ffprobe_json(&video, &[], "stream=width,height,r_frame_rate,nb_frames")?;
    let width = stream_u64(&v, "width").unwrap_or(0);
    let height = stream_u64(&v, "height").unwrap_or(0);
    let rate = v["streams"][0]["r_frame_rate"]
        .as_str()
        .and_then(parse_rate)
        .ok_or_else(|| format!("{}: no video stream frame rate", video.display()))?;
    let mut frames = stream_u64(&v, "nb_frames").unwrap_or(0);
    if frames == 0 {
        // Some containers do not record a frame count: count packets
        // (demux only, no decode).
        let c = ffprobe_json(&video, &["-count_packets"], "stream=nb_read_packets")?;
        frames = stream_u64(&c, "nb_read_packets").unwrap_or(0);
    }
    if width == 0 || height == 0 || frames == 0 {
        return Err(format!(
            "{}: ffprobe found no usable video stream ({width} x {height}, {frames} frames)",
            video.display()
        ));
    }
    let shown = video.display().to_string();
    let to32 = |x: u64, what: &str| {
        u32::try_from(x).map_err(|_| format!("{shown}: {what} {x} is too large"))
    };
    let (width, height, frames) = (
        to32(width, "width")?,
        to32(height, "height")?,
        to32(frames, "frame count")?,
    );
    let sha256 = sha256_file(&video)?;
    Ok(ClipSource {
        video,
        synth_dir,
        root,
        rel,
        width,
        height,
        frames,
        rate_num: rate.0,
        rate_den: rate.1,
        sha256,
        notes,
    })
}

impl ClipSource {
    /// The default annotation file: `<root>/ann/<rel>.json` (a video
    /// file's extension is dropped).
    pub fn default_out(&self, dir_name: &str) -> PathBuf {
        let mut p = self.root.join(dir_name);
        let rel = Path::new(&self.rel);
        let stem = if self.synth_dir.is_some() {
            rel.to_path_buf()
        } else {
            rel.with_extension("")
        };
        p.push(stem);
        p.with_extension("json")
    }
}

/// Frame numbers from `--frames` (`0,30,60-90` with an optional `:step`
/// on a range) or evenly spaced defaults, sorted and unique, every one
/// checked against the clip length.
pub fn choose_frames(spec: Option<&str>, total: u32) -> Result<Vec<u32>, String> {
    let mut out = Vec::new();
    match spec {
        None => {
            let n = DEFAULT_FRAME_COUNT.min(total);
            for i in 0..n {
                let f = if n <= 1 {
                    0
                } else {
                    (f64::from(i) * f64::from(total - 1) / f64::from(n - 1)).round() as u32
                };
                out.push(f);
            }
        }
        Some(s) => {
            for part in s.split(',').map(str::trim).filter(|p| !p.is_empty()) {
                let bad = || format!("--frames: `{part}` is not N, A-B or A-B:STEP");
                let (range, step) = match part.split_once(':') {
                    Some((r, st)) => (r, st.parse::<u32>().map_err(|_| bad())?),
                    None => (part, 1),
                };
                if step == 0 {
                    return Err(bad());
                }
                match range.split_once('-') {
                    Some((a, b)) => {
                        let a: u32 = a.trim().parse().map_err(|_| bad())?;
                        let b: u32 = b.trim().parse().map_err(|_| bad())?;
                        if b < a {
                            return Err(bad());
                        }
                        out.extend((a..=b).step_by(step as usize));
                    }
                    None => out.push(range.parse().map_err(|_| bad())?),
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    if let Some(&f) = out.iter().find(|&&f| f >= total) {
        return Err(format!(
            "frame {f} is past the end of the clip ({total} frames, 0 to {})",
            total.saturating_sub(1)
        ));
    }
    if out.is_empty() {
        return Err("no frames chosen".into());
    }
    Ok(out)
}

/// The FFmpeg `select` filter for a set of frame numbers.
pub fn select_filter(frames: &[u32]) -> String {
    let terms: Vec<String> = frames.iter().map(|f| format!("eq(n\\,{f})")).collect();
    format!("select={}", terms.join("+"))
}

/// `select` terms for sorted, unique frame numbers, each contiguous run one
/// term (`eq(n,k)` alone, `between(n,a,b)` for a run), with the frames each
/// covers: a long hold is one term, not one per frame.
pub fn select_runs(frames: &[u32]) -> Vec<(String, Vec<u32>)> {
    let mut out: Vec<(String, Vec<u32>)> = Vec::new();
    let mut i = 0;
    while i < frames.len() {
        let mut j = i;
        while j + 1 < frames.len() && frames[j + 1] == frames[j] + 1 {
            j += 1;
        }
        let term = if i == j {
            format!("eq(n\\,{})", frames[i])
        } else {
            format!("between(n\\,{}\\,{})", frames[i], frames[j])
        };
        out.push((term, frames[i..=j].to_vec()));
        i = j + 1;
    }
    out
}

/// Longest run of frame numbers given to one FFmpeg `select` expression:
/// the expression parser refuses (`Cannot allocate memory`) somewhere
/// above a hundred `eq(n,k)` terms, which every frame of a 120-frame clip
/// reaches (card M2-13a round 1).
const DECODE_CHUNK: usize = 48;

/// Decodes the given frames (sorted, unique) of a clip to `Planar16`
/// (`yuv422p10le`), in passes of at most `DECODE_CHUNK` frames. Exactly
/// one frame must arrive per number.
pub fn decode(clip: &ClipSource, frames: &[u32]) -> Result<Vec<Planar>, String> {
    let mut out = Vec::with_capacity(frames.len());
    for chunk in frames.chunks(DECODE_CHUNK) {
        out.extend(decode_pass(clip, chunk)?);
    }
    Ok(out)
}

/// Decodes the given frames (sorted, unique) and calls `each(frame number,
/// frame)` in order, one frame at a time (nothing kept), in passes of at
/// most `DECODE_CHUNK` `select` terms, a contiguous run of frames one term
/// ([`select_runs`]). Exactly one frame must arrive per number.
pub fn decode_each(
    clip: &ClipSource,
    frames: &[u32],
    mut each: impl FnMut(u32, Planar) -> Result<(), String>,
) -> Result<(), String> {
    let runs = select_runs(frames);
    for chunk in runs.chunks(DECODE_CHUNK) {
        let filter = format!(
            "select={}",
            chunk
                .iter()
                .map(|(t, _)| t.as_str())
                .collect::<Vec<_>>()
                .join("+")
        );
        let numbers: Vec<u32> = chunk.iter().flat_map(|(_, f)| f.iter().copied()).collect();
        let mut k = 0;
        decode_pass_each(clip, &filter, &numbers, &mut |p| {
            let n = numbers
                .get(k)
                .copied()
                .ok_or("ffmpeg returned an extra frame")?;
            k += 1;
            each(n, p)
        })?;
    }
    Ok(())
}

fn decode_pass(clip: &ClipSource, frames: &[u32]) -> Result<Vec<Planar>, String> {
    let mut out = Vec::new();
    decode_pass_each(clip, &select_filter(frames), frames, &mut |p| {
        out.push(p);
        Ok(())
    })?;
    Ok(out)
}

fn decode_pass_each(
    clip: &ClipSource,
    filter: &str,
    frames: &[u32],
    each: &mut dyn FnMut(Planar) -> Result<(), String>,
) -> Result<(), String> {
    let frame_bytes = Planar::byte_len(clip.width, clip.height);
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(&clip.video)
        .args(["-map", "0:v:0", "-vf"])
        .arg(filter)
        .args([
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv422p10le",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| missing_tool("ffmpeg", &e))?;
    let mut stdout = child.stdout.take().ok_or("ffmpeg: no stdout")?;
    let mut got = 0usize;
    let mut buf = vec![0u8; frame_bytes];
    loop {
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
            return Err(format!(
                "ffmpeg returned a partial frame ({filled} of {frame_bytes} bytes)"
            ));
        }
        each(planar_from_bytes(&buf, clip.width, clip.height)?)?;
        got += 1;
    }
    let status = child
        .wait_with_output()
        .map_err(|e| format!("waiting for ffmpeg: {e}"))?;
    if !status.status.success() {
        return Err(format!(
            "ffmpeg failed ({}): {}",
            status.status,
            String::from_utf8_lossy(&status.stderr).trim()
        ));
    }
    if got != frames.len() {
        return Err(format!(
            "ffmpeg returned {} frames for {} requested (frame numbers {:?})",
            got,
            frames.len(),
            frames
        ));
    }
    Ok(())
}

/// `yuv422p10le` bytes to a `Planar` frame.
pub fn planar_from_bytes(b: &[u8], width: u32, height: u32) -> Result<Planar, String> {
    let w = width as usize;
    let h = height as usize;
    let cw = w / 2;
    if b.len() != Planar::byte_len(width, height) || !w.is_multiple_of(2) {
        return Err(format!(
            "frame buffer of {} bytes is not {width} x {height} yuv422p10le",
            b.len()
        ));
    }
    let plane = |off: usize, n: usize| -> Vec<u16> {
        b[off..off + 2 * n]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .collect()
    };
    Ok(Planar {
        width,
        height,
        y: plane(0, w * h),
        cb: plane(2 * w * h, cw * h),
        cr: plane(2 * w * h + 2 * cw * h, cw * h),
    })
}

/// The luma plane for snapping.
pub fn luma_of(p: &Planar) -> super::snap::Luma {
    super::snap::Luma::new(
        p.width as usize,
        p.height as usize,
        p.y.iter().map(|&x| f32::from(x)).collect(),
    )
}

/// A 24-bit BMP of the frame for display (BT.709 limited range to R'G'B',
/// chroma of each pair repeated). Browsers show BMP natively and it needs
/// no compressor.
pub fn display_bmp(p: &Planar) -> Vec<u8> {
    let w = p.width as usize;
    let h = p.height as usize;
    let row = (3 * w).div_ceil(4) * 4;
    let size = 54 + row * h;
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&54u32.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(w as i32).to_le_bytes());
    out.extend_from_slice(&(h as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&24u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&((row * h) as u32).to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&2835u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    let to8 = |x: f64| (x * 255.0).round().clamp(0.0, 255.0) as u8;
    // Rows bottom-up.
    for j in (0..h).rev() {
        let start = out.len();
        for i in 0..w {
            let k = j * (w / 2) + i / 2;
            let [r, g, b] = colour::display_rgb(
                f64::from(p.y[j * w + i]),
                f64::from(p.cb[k]),
                f64::from(p.cr[k]),
            );
            out.extend_from_slice(&[to8(b), to8(g), to8(r)]);
        }
        out.resize(start + row, 0);
    }
    out
}
