//! The `eval fileio` implementation (built with `--features fileio`).

use crate::report::context::{Context, ProcessEnv};
use crate::report::{Metric, Op};
use crate::synth::fileio::{self as ff, Probe};
use notele_core::video::PixelLayout;
use notele_io::file::{
    FRAME_BYTES, FileCodec, FileInput, FileOutput, fill_test_frame, gstreamer_version,
    missing_elements,
};
use notele_io::{FrameBuf, FrameBufMut, IoError, VideoInput, VideoOutput};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

const TEST_ID: &str = "T-FILEIO";
const T: Duration = Duration::from_secs(120);
/// Frames per case. 600 for the D-012 case: the spike's file length.
const V210_FRAMES: u64 = 30;
const PRORES_FRAMES: u64 = 120;
const FFMPEG_FRAMES: u64 = 600;

struct Args {
    out: Option<PathBuf>,
    keep: bool,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        out: None,
        keep: false,
    };
    let mut it = args.iter();
    while let Some(x) = it.next() {
        match x.as_str() {
            "--out" => a.out = Some(PathBuf::from(it.next().ok_or("--out needs a directory")?)),
            "--keep" => a.keep = true,
            other => return Err(format!("eval fileio: unknown argument '{other}'")),
        }
    }
    Ok(a)
}

/// Where the reference frames come from.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reference {
    /// The test frames that were written (lossless codec).
    Written,
    /// FFmpeg's decode of the file (lossy codec).
    Ffmpeg,
}

/// One case's measured values.
#[derive(Default)]
pub(crate) struct Case {
    pub(crate) name: &'static str,
    pub(crate) codec: &'static str,
    pub(crate) frames: u64,
    pub(crate) muxed: Option<u64>,
    pub(crate) probe: Probe,
    pub(crate) probe_problems: Vec<String>,
    pub(crate) ffmpeg_frames: u64,
    pub(crate) gst_frames: u64,
    pub(crate) decoder: String,
    pub(crate) mismatched: Vec<u64>,
    pub(crate) errors: Vec<String>,
    pub(crate) millis: u64,
    /// Whether ffprobe's colour tags are judged: yes for files the backend
    /// writes (T-FILEIO's "output files"), no for the FFmpeg-written input.
    pub(crate) tags_judged: bool,
}

impl Case {
    pub(crate) fn metrics(&self) -> Vec<Metric> {
        let n = self.frames as f64;
        let c = self.name;
        let mut m = vec![
            Metric::judged(
                &format!("{c}.errors"),
                self.errors.len() as f64,
                "count",
                Op::Eq,
                0.0,
            ),
            Metric::judged(
                &format!("{c}.probe_problems"),
                self.probe_problems.len() as f64,
                "count",
                Op::Eq,
                0.0,
            ),
            Metric::judged(
                &format!("{c}.ffprobe_frames"),
                self.probe.nb_read_frames as f64,
                "frames",
                Op::Eq,
                n,
            ),
            Metric::judged(
                &format!("{c}.ffmpeg_frames"),
                self.ffmpeg_frames as f64,
                "frames",
                Op::Eq,
                n,
            ),
            Metric::judged(
                &format!("{c}.gst_frames"),
                self.gst_frames as f64,
                "frames",
                Op::Eq,
                n,
            ),
            Metric::judged(
                &format!("{c}.mismatched_frames"),
                self.mismatched.len() as f64,
                "frames",
                Op::Eq,
                0.0,
            ),
        ];
        if let Some(muxed) = self.muxed {
            m.push(Metric::judged(
                &format!("{c}.muxed_frames"),
                muxed as f64,
                "frames",
                Op::Eq,
                n,
            ));
        }
        m.push(Metric::info(&format!("{c}.frames"), n, "frames"));
        m.push(Metric::info(&format!("{c}.time"), self.millis as f64, "ms"));
        m
    }

    pub(crate) fn line(&self) -> String {
        let p = &self.probe;
        format!(
            "{} ({}): {} frames; muxed {}; ffprobe codec {} pix_fmt {} {}x{} r {} avg {} nb_read_frames {}; range {} space {} transfer {} primaries {} field_order {}; ffmpeg decode {} frames; GStreamer decode ({}) {} frames; {} mismatched; problems: {}; errors: {}",
            self.name,
            self.codec,
            self.frames,
            self.muxed.map_or("-".into(), |m| m.to_string()),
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
            self.ffmpeg_frames,
            self.decoder,
            self.gst_frames,
            self.mismatched.len(),
            if self.probe_problems.is_empty() {
                "none".into()
            } else {
                self.probe_problems.join("; ")
            },
            if self.errors.is_empty() {
                "none".into()
            } else {
                self.errors.join("; ")
            },
        )
    }
}

/// FFmpeg's decode of a file as raw `yuv422p10le` frames over a pipe.
struct FfmpegFrames {
    child: Child,
}

impl FfmpegFrames {
    fn spawn(path: &Path) -> Result<FfmpegFrames, String> {
        let child = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(path)
            .args(["-f", "rawvideo", "-pix_fmt", "yuv422p10le", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    ff::FFMPEG_MISSING.to_string()
                } else {
                    format!("running ffmpeg: {e}")
                }
            })?;
        Ok(FfmpegFrames { child })
    }

    /// One whole frame into `buf`; `Ok(false)` at the end.
    fn next(&mut self, buf: &mut [u8]) -> Result<bool, String> {
        let out = self.child.stdout.as_mut().ok_or("ffmpeg: no stdout")?;
        let mut filled = 0;
        while filled < buf.len() {
            match out.read(&mut buf[filled..]) {
                Ok(0) if filled == 0 => return Ok(false),
                Ok(0) => return Err(format!("ffmpeg ended mid-frame ({filled} bytes)")),
                Ok(n) => filled += n,
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(format!("reading ffmpeg: {e}")),
            }
        }
        Ok(true)
    }

    fn finish(mut self) -> Result<(), String> {
        let st = self
            .child
            .wait()
            .map_err(|e| format!("waiting for ffmpeg: {e}"))?;
        if st.success() {
            Ok(())
        } else {
            Err(format!("ffmpeg decode exited with {st}"))
        }
    }
}

fn write_with_backend(path: &Path, codec: FileCodec, n: u64) -> Result<u64, String> {
    let mut out = FileOutput::create(path, codec).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; FRAME_BYTES];
    for i in 0..n {
        out.wait_tick(T).map_err(|e| e.to_string())?;
        fill_test_frame(i, &mut buf);
        out.present(
            FrameBuf {
                layout: PixelLayout::Planar16,
                video: &buf,
                audio: &[],
                anc: &[],
            },
            T,
        )
        .map_err(|e| format!("frame {i}: {e}"))?;
    }
    let s = out.finish(T).map_err(|e| e.to_string())?;
    Ok(s.frames_muxed)
}

/// Run E of the Phase 0 spike (D-012): every frame of `from` decoded by
/// [`FileInput`] and re-encoded by [`FileOutput`] as ProRes 422 HQ.
fn transcode(from: &Path, path: &Path) -> Result<u64, String> {
    let mut input = FileInput::open(from).map_err(|e| format!("FileInput::open: {e}"))?;
    let mut out = FileOutput::create(path, FileCodec::ProresHq).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; FRAME_BYTES];
    let (mut audio, mut anc) = (Vec::new(), notele_io::AncBuf::default());
    loop {
        match input.capture(
            FrameBufMut {
                layout: PixelLayout::Planar16,
                video: &mut buf,
                audio: &mut audio,
                anc: &mut anc,
            },
            T,
        ) {
            Ok(_) => {}
            Err(IoError::EndOfStream) => break,
            Err(e) => return Err(format!("decoding {}: {e}", from.display())),
        }
        out.wait_tick(T).map_err(|e| e.to_string())?;
        out.present(
            FrameBuf {
                layout: PixelLayout::Planar16,
                video: &buf,
                audio: &[],
                anc: &[],
            },
            T,
        )
        .map_err(|e| e.to_string())?;
    }
    let s = out.finish(T).map_err(|e| e.to_string())?;
    Ok(s.frames_muxed)
}

/// The FFmpeg-written input: ProRes 422 HQ from `prores_ks`, BT.709 limited
/// range set on the frames (`setparams`) and as output options. Which tags
/// reach the file depends on the FFmpeg version (measured: 9.0.2 writes all
/// four; 8.0.1 and 6.1.1 write the three BT.709 codes and no range), so
/// `run_case` records them for this input without judging them.
fn write_with_ffmpeg(path: &Path, n: u64) -> Result<(), String> {
    let st = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=1920x1080:rate=60000/1001")
        .args(["-frames:v", &n.to_string()])
        .args([
            "-vf",
            "setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        ])
        .args(["-pix_fmt", "yuv422p10le"])
        .args(["-c:v", "prores_ks", "-profile:v", "3", "-vendor", "apl0"])
        .args(["-color_primaries", "bt709", "-color_trc", "bt709"])
        .args(["-colorspace", "bt709", "-color_range", "tv"])
        .arg(path)
        .stdin(Stdio::null())
        .status()
        .map_err(|e| format!("running ffmpeg: {e}"))?;
    if st.success() {
        Ok(())
    } else {
        Err(format!("ffmpeg encode exited with {st}"))
    }
}

/// Decodes `path` with FFmpeg and with the backend in lockstep, comparing
/// both against the reference frame by frame.
fn decode_both(path: &Path, reference: Reference, case: &mut Case) -> Result<(), String> {
    let mut ffmpeg = FfmpegFrames::spawn(path)?;
    let mut input = FileInput::open(path).map_err(|e| format!("FileInput::open: {e}"))?;
    case.decoder = input.info().decoder.clone();
    if input.info().expected_frames != Some(case.frames) {
        case.errors.push(format!(
            "the file announces {:?} frames to GStreamer, expected {}",
            input.info().expected_frames,
            case.frames
        ));
    }
    let mut ff_buf = vec![0u8; FRAME_BYTES];
    let mut gst_buf = vec![0u8; FRAME_BYTES];
    let mut want = vec![0u8; FRAME_BYTES];
    let (mut audio, mut anc) = (Vec::new(), notele_io::AncBuf::default());
    let mut ff_done = false;
    let mut gst_done = false;
    let mut i = 0u64;
    while !(ff_done && gst_done) {
        let ff_ok = !ff_done && ffmpeg.next(&mut ff_buf)?;
        if !ff_ok {
            ff_done = true;
        } else {
            case.ffmpeg_frames += 1;
        }
        let gst_ok = if gst_done {
            false
        } else {
            match input.capture(
                FrameBufMut {
                    layout: PixelLayout::Planar16,
                    video: &mut gst_buf,
                    audio: &mut audio,
                    anc: &mut anc,
                },
                T,
            ) {
                Ok(_) => true,
                Err(IoError::EndOfStream) => false,
                Err(e) => {
                    case.errors.push(format!("GStreamer decode: {e}"));
                    false
                }
            }
        };
        if !gst_ok {
            gst_done = true;
        } else {
            case.gst_frames += 1;
        }
        if !(ff_ok || gst_ok) {
            break;
        }
        let same = match (reference, ff_ok, gst_ok) {
            (Reference::Written, _, _) => {
                fill_test_frame(i, &mut want);
                (!ff_ok || ff_buf == want) && (!gst_ok || gst_buf == want)
            }
            (Reference::Ffmpeg, true, true) => ff_buf == gst_buf,
            // A frame only one side has is counted by the frame counts.
            (Reference::Ffmpeg, _, _) => true,
        };
        if !same {
            case.mismatched.push(i);
        }
        i += 1;
    }
    ffmpeg.finish()
}

fn run_case(
    dir: &Path,
    name: &'static str,
    codec: &'static str,
    frames: u64,
    writer: &dyn Fn(&Path) -> Result<Option<u64>, String>,
    reference: Reference,
) -> Case {
    let t0 = Instant::now();
    let mut case = Case {
        name,
        codec,
        frames,
        tags_judged: name != "ffmpeg_prores",
        ..Case::default()
    };
    let path = dir.join(format!("{name}.mov"));
    let _ = std::fs::remove_file(&path);
    match writer(&path) {
        Ok(muxed) => case.muxed = muxed,
        Err(e) => case.errors.push(format!("writing: {e}")),
    }
    if case.errors.is_empty() {
        check_written(&path, reference, &mut case);
    }
    case.millis = u64::try_from(t0.elapsed().as_millis()).unwrap_or(u64::MAX);
    println!("T-FILEIO {}", case.line());
    case
}

/// T-FILEIO's checks on a file already written (also run by `record-ndi`,
/// card M2-01): `ffprobe` against the expectations for `case.codec` and
/// `case.frames`, then FFmpeg's and [`FileInput`]'s decodes in lockstep
/// against `reference`. Problems and errors are added to `case`.
pub(crate) fn check_written(path: &Path, reference: Reference, case: &mut Case) {
    let (codec, frames) = (case.codec, case.frames);
    {
        match ff::ffprobe(path) {
            Ok(p) => {
                case.probe_problems = ff::probe_problems_for(&p, codec, frames, 1920, 1080);
                if !case.tags_judged {
                    // An input written by the FFmpeg CLI: its colour tags
                    // depend on the FFmpeg version (see `write_with_ffmpeg`),
                    // so they are recorded, not judged.
                    case.probe_problems.retain(|m| !m.starts_with("color_"));
                }
                case.probe = p;
            }
            Err(e) => case.errors.push(format!("ffprobe: {e}")),
        }
        if let Err(e) = decode_both(path, reference, case) {
            case.errors.push(e);
        }
    }
}

fn tool_version(tool: &str) -> String {
    Command::new(tool)
        .args(["-hide_banner", "-version"])
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.lines().next().map(str::to_owned))
        .unwrap_or_else(|| format!("{tool}: not found"))
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    ff::require_tools()?;
    let gst = gstreamer_version().map_err(|e| e.to_string())?;
    let missing = missing_elements().map_err(|e| e.to_string())?;
    if !missing.is_empty() {
        return Err(format!(
            "{gst} lacks the elements {missing:?}: install the GStreamer packages of scripts/bootstrap.sh"
        ));
    }
    let ctx = Context::from_env(&ProcessEnv)?;
    let dir = match &a.out {
        Some(d) => d.clone(),
        None => std::env::temp_dir().join(format!("notele-fileio-{}", ctx.run)),
    };
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let ffmpeg = tool_version("ffmpeg");
    println!(
        "eval fileio: {gst}; {ffmpeg}; files under {}",
        dir.display()
    );

    let cases = [
        run_case(
            &dir,
            "gst_v210",
            "v210",
            V210_FRAMES,
            &|p| write_with_backend(p, FileCodec::V210, V210_FRAMES).map(Some),
            Reference::Written,
        ),
        run_case(
            &dir,
            "gst_prores",
            "prores",
            PRORES_FRAMES,
            &|p| write_with_backend(p, FileCodec::ProresHq, PRORES_FRAMES).map(Some),
            Reference::Ffmpeg,
        ),
        run_case(
            &dir,
            "ffmpeg_prores",
            "prores",
            FFMPEG_FRAMES,
            &|p| write_with_ffmpeg(p, FFMPEG_FRAMES).map(|()| None),
            Reference::Ffmpeg,
        ),
        run_case(
            &dir,
            "gst_transcode",
            "prores",
            FFMPEG_FRAMES,
            &|p| transcode(&dir.join("ffmpeg_prores.mov"), p).map(Some),
            Reference::Ffmpeg,
        ),
    ];
    if !a.keep {
        for c in &cases {
            let _ = std::fs::remove_file(dir.join(format!("{}.mov", c.name)));
        }
        if a.out.is_none() {
            let _ = std::fs::remove_dir(&dir);
        }
    }

    let mut metrics = Vec::new();
    let mut notes = vec![
        format!("GStreamer runtime: {gst}"),
        format!("FFmpeg CLI: {ffmpeg} (child process only, never linked; D-009)"),
        "references: gst_v210 = the frames written (lossless); gst_prores, ffmpeg_prores and gst_transcode = FFmpeg's decode of the same file, compared byte for byte".into(),
        "ffmpeg_prores is an input, not a file the backend writes: its ffprobe colour tags are recorded, not judged (they depend on the FFmpeg version)".into(),
        format!("ffmpeg_prores is the D-012 input: {FFMPEG_FRAMES} frames of prores_ks 422 HQ with BT.709 tags, decoded by GStreamer; gst_transcode is the spike's run E: that file decoded by FileInput and re-encoded by FileOutput (avenc_prores_ks, qtmux)"),
    ];
    for c in &cases {
        metrics.extend(c.metrics());
        notes.push(c.line());
    }
    let report = ctx.report(TEST_ID, None, metrics, notes)?;
    ctx.finish(&report)
}
