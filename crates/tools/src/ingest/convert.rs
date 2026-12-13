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
                "remux (no re-encode), BT.709 tags set in the container and frame headers"
            }
            Plan::Transcode => {
                "transcode to ProRes 422 HQ 10-bit 4:2:2 (8-bit codes c10 = c8 * 4, HQX 16-bit codes c10 = (c16 + 32) >> 6, 4:2:0 chroma lines doubled, no dither), BT.709 tags set"
            }
        }
    }
}

/// The video filter of a transcode (see the module notes).
pub const UPSAMPLE_FILTER: &str = "scale=flags=neighbor+accurate_rnd+bitexact:sws_dither=none,format=yuv422p10le,setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709";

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
        Plan::Remux => a.extend(
            [
                "-c:v",
                "copy",
                "-bsf:v",
                "prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709",
            ]
            .iter()
            .map(OsString::from),
        ),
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
            ]
            .iter()
            .map(OsString::from),
        ),
    }
    a.extend(COLOUR_TAGS.iter().map(OsString::from));
    // Video only: no timecode track either (the mov muxer would add one for
    // a source `timecode` tag); the source timecode goes in the sidecar.
    a.extend(["-write_tmcd", "0", "-f", "mov"].iter().map(OsString::from));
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
