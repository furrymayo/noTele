//! The FFmpeg command lines `ingest` runs (D3 of the intake design; FFmpeg
//! is a child process, never linked: D-009).
//!
//! - ProRes 422 HQ in: **remux**, video only, `-c:v copy`; the BT.709 tags
//!   are set in the container (`-color_*`) and in every ProRes frame header
//!   (`prores_metadata` bitstream filter). No re-encode, so the decoded
//!   frames are bit-identical to the original's (`ingest` checks that with
//!   `framemd5`).
//! - Everything else accepted: **transcode** to ProRes 422 HQ 10-bit 4:2:2
//!   with `prores_ks` profile 3, vendor `apl0` (the settings of the existing
//!   FFmpeg ProRes writer in `fileio/imp.rs`, D-026), timestamps passed
//!   through (`-fps_mode passthrough`, no rate conversion), video only.
//!   The conversion to 10-bit 4:2:2 is [`UPSAMPLE_FILTER`]: `scale` with
//!   `neighbor`, so 8-bit codes become exactly `c10 = c8 * 4` (D-029's
//!   rule; measured on every code 0..=255, luma and chroma) and 4:2:0
//!   chroma lines are doubled, not interpolated (swscale's default bicubic
//!   path interpolates vertically and turns a flat 128 next to 127/129
//!   into 511/513). `sws_dither=none`: HQX decodes to `yuv422p16le`
//!   (12-bit values `v` stored as `(v << 4) | (v >> 8)`), and swscale's
//!   default dither on the 16-to-10-bit reduction made a flat patch decode
//!   to two codes; without it every 16-bit code `c16` maps to exactly one
//!   code, `c10 = (c16 + 32) >> 6` (round half up, clamped to 1023), the
//!   same at every pixel (measured on all 4096 HQX values, luma and
//!   chroma; the unit test re-measures it). `format` then fixes the pixel
//!   format and `setparams` tags the frames BT.709 limited after the
//!   conversion, so no colour conversion is ever implied.
//! - Both: every frame is **retimed** to exactly `N * 1001/60000` s
//!   ([`RETIME_BSF`], track timescale 60000). A camera track whose
//!   timescale cannot hold 1001/60000 s (90000, 30000, 600, ...) rounds each
//!   timestamp to a tick, so a copy keeps an average rate a tick off
//!   60000/1001 (`10800000/180181` for 120 frames at 90 kHz), which the
//!   engine refuses. The classifier has already required r_frame_rate
//!   exactly 60000/1001 and every frame interval within a container tick
//!   (or 0.1 ms) of 1001/60000 s, so the retime moves no frame by more than
//!   that rounding, keeps every frame in order, and changes no picture: a
//!   remux stays bit-identical. ProRes is intra-only, so presentation and
//!   decode times are both `N * 1001`.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Stdio};

/// How an accepted file reaches the internal format.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// ProRes 422 HQ in: no re-encode.
    Remux,
    /// Any other accepted codec: ProRes 422 HQ out.
    Transcode,
}

impl Plan {
    pub fn for_codec(codec_name: &str, profile: &str) -> Plan {
        if codec_name == "prores" && profile == "HQ" {
            Plan::Remux
        } else {
            Plan::Transcode
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Plan::Remux => {
                "remux (no re-encode), BT.709 tags set in the container and frame headers, every frame timed at exactly 1001/60000 s"
            }
            Plan::Transcode => {
                "transcode to ProRes 422 HQ 10-bit 4:2:2 (8-bit codes c10 = c8 * 4, HQX 16-bit codes c10 = (c16 + 32) >> 6, 4:2:0 chroma lines doubled, no dither), BT.709 tags set, every frame timed at exactly 1001/60000 s"
            }
        }
    }
}

/// The video filter of a transcode (see the module notes).
pub const UPSAMPLE_FILTER: &str = "scale=flags=neighbor+accurate_rnd+bitexact:sws_dither=none,format=yuv422p10le,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709";

/// The bitstream filters that time frame `N` (0-based, in output order) at
/// exactly `N * 1001/60000` s (see the module notes). The first `setts`
/// only moves the packets to the 1/60000 time base; the second then counts
/// `N * 1001` in it. (One `setts` with `time_base` would evaluate the
/// expression in the camera's time base; its `prescale` option, which
/// fixes that, is missing from FFmpeg 8.0.1 on CI. This pair gives the same
/// output on FFmpeg 6.1.1 and 9.0.2, measured.)
pub const RETIME_BSF: &str = "setts=time_base=1/60000,setts=ts=N*1001:duration=1001";

/// The `prores_metadata` filter of a remux: BT.709 in every frame header.
const PRORES_TAGS_BSF: &str =
    "prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709";

/// The BT.709 limited-range tags for the container, as output options.
const COLOUR_TAGS: [&str; 8] = [
    "-color_primaries",
    "bt709",
    "-color_trc",
    "bt709",
    "-colorspace",
    "bt709",
    "-color_range",
    "tv",
];

/// The whole `ffmpeg` argument list (without the program name). `output`
/// is the temporary `<out>.ingesting` path, so the container is named
/// explicitly (`-f mov`).
pub fn ffmpeg_args(plan: Plan, input: &Path, output: &Path) -> Vec<OsString> {
    let mut a: Vec<OsString> = ["-v", "error", "-nostdin", "-y", "-i"]
        .iter()
        .map(OsString::from)
        .collect();
    a.push(input.as_os_str().to_owned());
    a.extend(["-map", "0:v:0"].iter().map(OsString::from));
    match plan {
        Plan::Remux => {
            a.extend(["-c:v", "copy", "-bsf:v"].iter().map(OsString::from));
            a.push(format!("{RETIME_BSF},{PRORES_TAGS_BSF}").into());
        }
        Plan::Transcode => a.extend(
            [
                "-vf",
                UPSAMPLE_FILTER,
                "-fps_mode",
                "passthrough",
                "-c:v",
                "prores_ks",
                "-profile:v",
                "3",
                "-vendor",
                "apl0",
                "-bsf:v",
                RETIME_BSF,
            ]
            .iter()
            .map(OsString::from),
        ),
    }
    a.extend(COLOUR_TAGS.iter().map(OsString::from));
    // Video only: no timecode track either (the mov muxer would add one for
    // a source `timecode` tag); the source timecode goes in the sidecar.
    a.extend(
        [
            "-video_track_timescale",
            "60000",
            "-write_tmcd",
            "0",
            "-f",
            "mov",
        ]
        .iter()
        .map(OsString::from),
    );
    a.push(output.as_os_str().to_owned());
    a
}

/// The command line as one string, for the sidecar and the log.
pub fn command_line(args: &[OsString]) -> String {
    let mut s = String::from("ffmpeg");
    for a in args {
        s.push(' ');
        let t = a.to_string_lossy();
        if t.contains([' ', '=']) {
            s.push('\'');
            s.push_str(&t);
            s.push('\'');
        } else {
            s.push_str(&t);
        }
    }
    s
}

/// Runs `ffmpeg` with `args`; the error carries its stderr.
pub fn run_ffmpeg(args: &[OsString]) -> Result<(), String> {
    let out = Command::new("ffmpeg")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| {
            if e.kind() == std::io::ErrorKind::NotFound {
                crate::synth::fileio::FFMPEG_MISSING.to_owned()
            } else {
                format!("running ffmpeg: {e}")
            }
        })?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "ffmpeg exited with {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}
