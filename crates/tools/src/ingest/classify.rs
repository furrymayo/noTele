//! The one classifier for camera files (card M2-13a, D1 and D2 of the
//! intake design): ACCEPT or REFUSE, every refusal phrased as what to change
//! at the camera. `scripts/check-testdata.sh` calls it through
//! `notele-tools ingest check`, so the rules live here only.
//!
//! Accepted: 1920x1080, r_frame_rate exactly 60000/1001 and an average
//! rate that is 60000/1001 to within [`AVG_TOLERANCE_TICKS`] container
//! ticks over the file (a 90 kHz or 30 kHz track cannot hold 1001/60000 s
//! exactly, so ffprobe's average comes out a tick off), progressive (an
//! unrecorded field order is accepted with a note); ProRes 422 HQ, HQX
//! 4:2:2, or H.264/HEVC 8- or 10-bit 4:2:0 or 4:2:2 at any bit rate (no
//! floor since D-051: the measured rate goes into the manifest's format
//! and a rate under [`LOW_BITRATE_NOTE_BELOW`] gets a note); legal (`tv`) or untagged range; BT.709 or untagged colour (untagged is
//! assumed BT.709 limited range and said so in a note); square pixels; no
//! display rotation; regular frame intervals (variable frame rate is
//! refused from the packet timestamps, and from the rates when the average
//! is further off than a container tick). v210 is accepted
//! too (a lossless capture; it is transcoded like the others, see
//! `convert`). Audio and other streams are reported, never refused.
//! Everything else is refused with the camera setting that fixes it.
//!
//! [`classify_footage`] is the stricter judgement for a file already in the
//! footage directory (`$NOTELE_DATA/real/`, D-029 g): it must be in the
//! internal format the engine's `FileInput` opens (ProRes 422 HQ or v210,
//! `yuv422p10le`, 1920x1080, exactly 60000/1001 on both rates,
//! progressive, tagged BT.709 limited range); anything else says "run
//! `notele-tools ingest` on it" (the ingest retimes every frame to exactly
//! 1001/60000 s, see `convert`).

use super::probe::{MediaProbe, VideoStream};

/// An H.264/HEVC video bit rate under this (bits per second) is accepted
/// with a note, never refused (D-051 replaced D-045's 50 Mb/s floor:
/// typical school recordings, 8-bit 4:2:0 at about 30 Mb/s, are supported
/// input).
pub const LOW_BITRATE_NOTE_BELOW: u64 = 20_000_000;
/// Frame intervals may differ by this much (one tick of a 90 kHz container
/// clock is 0.011 ms) before a file is variable frame rate. A container
/// whose tick is coarser (QuickTime 1/600, Matroska 1/1000) cannot place a
/// 59.94 frame closer than a tick, so there the allowance is one tick; see
/// [`interval_tolerance_s`].
pub const PTS_TOLERANCE_S: f64 = 0.0001;
/// How far, in container ticks summed over the whole file, the average
/// frame rate may sit from 60000/1001. ffprobe's average is the frame count
/// over the track duration in ticks; when the timescale cannot hold
/// 1001/60000 s (90000, 30000, ...) each timestamp is rounded to a tick, so
/// the duration is up to one tick off at the end and half a tick at the
/// start (120 frames at 90 kHz: 180181 ticks for 180180, average
/// 10800000/180181). Anything further off is not timestamp rounding.
pub const AVG_TOLERANCE_TICKS: f64 = 1.5;
/// ffprobe prints `pts_time` to the microsecond: interval comparisons allow
/// two of those roundings.
const PTS_PRINT_S: f64 = 2e-6;
/// The note every accepted file with untagged colour or range carries.
pub const UNTAGGED_NOTE: &str = "colour untagged: assumed BT.709 limited range";
/// What `classify_footage` says to do with a file that is not internal.
pub const RUN_INGEST: &str =
    "run `notele-tools ingest` on it (the original stays outside the footage directory)";

/// What the classifier decided about one file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Verdict {
    /// Every reason the file is refused; empty means accepted.
    pub refusals: Vec<String>,
    /// Assumptions and ignored streams, printed either way.
    pub notes: Vec<String>,
    /// The manifest's format description of the original, for example
    /// `1920x1080p59.94 H.264 4:2:0 8-bit 100 Mb/s`.
    pub format: String,
    /// The video bit rate used for the judgement, bits per second
    /// (compressed codecs only).
    pub bitrate: Option<u64>,
}

impl Verdict {
    pub fn accepted(&self) -> bool {
        self.refusals.is_empty()
    }
}

/// Chroma sampling and depth read from an FFmpeg pixel format name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Chroma {
    C420,
    C422,
    C444,
    /// 4:1:1, 4:1:0, 4:4:0 and other Y'CbCr layouts.
    OtherYcbcr,
    Gray,
    Rgb,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixInfo {
    pub chroma: Chroma,
    pub depth: u32,
    pub alpha: bool,
    /// A `yuvj*` format: full range declared by the pixel format.
    pub j_range: bool,
}

/// Reads `yuv422p10le`, `yuva444p12le`, `gbrp`, `gray10le`, ... Depth is
/// the `p<bits>` suffix (or `gray<bits>`), 8 without one.
pub fn pix_info(pix_fmt: &str) -> PixInfo {
    let depth_after = |rest: &str| -> u32 {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().unwrap_or(8)
    };
    if pix_fmt.is_empty() {
        return PixInfo {
            chroma: Chroma::Unknown,
            depth: 0,
            alpha: false,
            j_range: false,
        };
    }
    if let Some(rest) = pix_fmt.strip_prefix("gray") {
        return PixInfo {
            chroma: Chroma::Gray,
            depth: if rest.is_empty() {
                8
            } else {
                depth_after(rest)
            },
            alpha: false,
            j_range: false,
        };
    }
    let (alpha, j_range, body) = if let Some(r) = pix_fmt.strip_prefix("yuva") {
        (true, false, r)
    } else if let Some(r) = pix_fmt.strip_prefix("yuvj") {
        (false, true, r)
    } else if let Some(r) = pix_fmt.strip_prefix("yuv") {
        (false, false, r)
    } else {
        let rgb = [
            "rgb", "bgr", "gbr", "argb", "abgr", "0rgb", "0bgr", "x2rgb", "x2bgr",
        ]
        .iter()
        .any(|p| pix_fmt.starts_with(p));
        return PixInfo {
            chroma: if rgb { Chroma::Rgb } else { Chroma::Unknown },
            depth: 0,
            alpha: rgb && pix_fmt.contains('a'),
            j_range: false,
        };
    };
    let chroma = match body.get(..3) {
        Some("420") => Chroma::C420,
        Some("422") => Chroma::C422,
        Some("444") => Chroma::C444,
        Some(_) => Chroma::OtherYcbcr,
        None => Chroma::Unknown,
    };
    let depth = match body.get(3..).and_then(|r| r.strip_prefix('p')) {
        Some("") | None => 8,
        Some(r) => depth_after(r),
    };
    PixInfo {
        chroma,
        depth,
        alpha,
        j_range,
    }
}

/// `60000/1001` as a pair; `None` when not `n/d` of positive integers.
pub fn rational(s: &str) -> Option<(u64, u64)> {
    let (n, d) = s.split_once('/')?;
    let (n, d): (u64, u64) = (n.trim().parse().ok()?, d.trim().parse().ok()?);
    (n > 0 && d > 0).then_some((n, d))
}

/// Exactly 60000/1001 (also as 120000/2002 and the like).
pub fn is_5994(n: u64, d: u64) -> bool {
    n.checked_mul(1001) == d.checked_mul(60_000)
}

/// One tick of the stream's time base in seconds (`1/90000`: 11.1 us);
/// `None` when ffprobe reported none.
pub fn tick_s(v: &VideoStream) -> Option<f64> {
    let (n, d) = rational(&v.time_base)?;
    Some(n as f64 / d as f64)
}

/// How far frame intervals may differ from each other and from 1001/60000 s:
/// [`PTS_TOLERANCE_S`], or one container tick where the tick is coarser.
pub fn interval_tolerance_s(v: &VideoStream) -> f64 {
    tick_s(v).map_or(PTS_TOLERANCE_S, |t| PTS_TOLERANCE_S.max(t + PTS_PRINT_S))
}

/// How many container ticks the file's duration at the average rate
/// `an/ad` differs from the same frames at exactly 60000/1001 s. `None`
/// without a time base or a duration to judge it over.
pub fn avg_off_ticks(p: &MediaProbe, v: &VideoStream, an: u64, ad: u64) -> Option<f64> {
    let tick = tick_s(v)?;
    let avg = an as f64 / ad as f64;
    let duration = v
        .duration_s
        .or(p.format_duration_s)
        .or_else(|| Some(v.nb_frames? as f64 / avg))
        .filter(|&s| s > 0.0)?;
    Some(duration * (1.0 - avg * 1001.0 / 60_000.0).abs() / tick)
}

fn rate_name(n: u64, d: u64) -> String {
    if d == 1 {
        return n.to_string();
    }
    let f = n as f64 / d as f64;
    if (f - f.round()).abs() < 1e-9 {
        format!("{f:.0}.00")
    } else {
        format!("{f:.2}")
    }
}

fn codec_label(v: &VideoStream) -> String {
    match v.codec_name.as_str() {
        "prores" => match v.profile.as_str() {
            "" => "ProRes".into(),
            "4444" | "4444 XQ" => format!("ProRes {}", v.profile),
            p => format!("ProRes 422 {p}"),
        },
        "hqx" => "HQX".into(),
        "v210" => "v210".into(),
        "h264" => "H.264".into(),
        "hevc" => "HEVC".into(),
        "" => "unknown codec".into(),
        other => other.to_owned(),
    }
}

fn chroma_label(c: Chroma) -> &'static str {
    match c {
        Chroma::C420 => "4:2:0",
        Chroma::C422 => "4:2:2",
        Chroma::C444 => "4:4:4",
        Chroma::OtherYcbcr => "Y'CbCr",
        Chroma::Gray => "monochrome",
        Chroma::Rgb => "RGB",
        Chroma::Unknown => "unknown sampling",
    }
}

/// The colour standard a tag belongs to, for the camera-facing message.
fn colour_family(tag: &str) -> &'static str {
    match tag {
        "bt2020" | "bt2020nc" | "bt2020c" | "bt2020-10" | "bt2020-12" => "BT.2020",
        "smpte2084" => "PQ (HDR10)",
        "arib-std-b67" => "HLG",
        "smpte170m" | "bt470bg" | "bt601" | "smpte240m" | "bt470m" => "Rec.601",
        "iec61966-2-1" | "iec61966_2_1" => "sRGB",
        "linear" => "linear light",
        "smpte428" | "smpte431" | "smpte432" => "DCI-P3",
        "fcc" | "ycgco" | "ycocg" | "ictcp" | "chroma-derived-nc" | "chroma-derived-c" => {
            "a non-broadcast matrix"
        }
        t if t.contains("log") => "a log curve",
        t if t.starts_with("gamma") => "a plain gamma curve",
        _ => "a non-Rec.709 setting",
    }
}

/// Bits per second of the video stream: the header's figure, else the
/// stream's bytes over its duration (`computed` is then true).
pub fn effective_bitrate(p: &MediaProbe, v: &VideoStream) -> Option<(u64, bool)> {
    if let Some(b) = v.bit_rate.filter(|&b| b > 0) {
        return Some((b, false));
    }
    let bytes = p.video_bytes.filter(|&b| b > 0)?;
    let duration = v
        .duration_s
        .or(p.format_duration_s)
        .or_else(|| {
            let (n, d) = rational(&v.r_frame_rate)?;
            Some(v.nb_frames? as f64 * d as f64 / n as f64)
        })
        .filter(|&s| s > 0.0)?;
    Some(((bytes as f64 * 8.0 / duration).round() as u64, true))
}

fn mbps(b: u64) -> String {
    let m = b as f64 / 1e6;
    if m >= 99.5 {
        format!("{m:.0} Mb/s")
    } else {
        format!("{m:.1} Mb/s")
    }
}

/// Judges the probe. Every rule adds its own refusal, so the user sees
/// every setting to change at once.
pub fn classify(p: &MediaProbe) -> Verdict {
    let mut out = Verdict::default();
    let Some(v) = &p.video else {
        out.refusals
            .push("no video stream: the file holds no picture (an audio-only or data file)".into());
        out.format = "no video".into();
        return out;
    };
    let pix = pix_info(&v.pix_fmt);

    // Raster.
    if (v.width, v.height) != (1920, 1080) {
        out.refusals.push(format!(
            "raster {}x{}: set the camera to 1920x1080 (1080p59.94), not {}x{}",
            v.width, v.height, v.width, v.height
        ));
    }

    // Rate: both figures exactly 60000/1001.
    let r = rational(&v.r_frame_rate);
    let avg = rational(&v.avg_frame_rate);
    let mut rate_text = String::from("?");
    let avg_unknown = matches!(v.avg_frame_rate.as_str(), "" | "0/0");
    match (r, avg) {
        (Some((rn, rd)), None) if avg_unknown => {
            rate_text = rate_name(rn, rd);
            out.notes.push(
                "average frame rate not reported by the container (MXF does this): judged on r_frame_rate and the packet intervals"
                    .into(),
            );
            if !is_5994(rn, rd) {
                out.refusals.push(format!(
                    "{rate_text} fps ({rn}/{rd}): set the camera to 59.94 fps (1080p59.94, exactly 60000/1001), not {rate_text}"
                ));
            }
        }
        (Some((rn, rd)), Some((an, ad))) => {
            rate_text = rate_name(rn, rd);
            let same = rn.checked_mul(ad) == an.checked_mul(rd);
            // A 59.94 file whose track timescale cannot hold 1001/60000 s
            // reports an average a tick off: that is timestamp rounding,
            // and the packet intervals (below) decide whether the file is
            // regular. Without intervals the rates must agree exactly.
            let rounding = (!same && is_5994(rn, rd) && p.pts_intervals.is_some())
                .then(|| avg_off_ticks(p, v, an, ad))
                .flatten()
                .filter(|&t| t <= AVG_TOLERANCE_TICKS);
            if let Some(ticks) = rounding {
                out.notes.push(format!(
                    "average frame rate {} is 60000/1001 to {ticks:.2} tick(s) of the track's time base {}: timestamp rounding, judged on the frame intervals; the ingest times every frame at exactly 1001/60000 s",
                    v.avg_frame_rate, v.time_base
                ));
            } else if !same {
                out.refusals.push(format!(
                    "variable frame rate (r_frame_rate {}, avg_frame_rate {}): set the camera to a fixed 59.94 fps recording, not variable frame rate",
                    v.r_frame_rate, v.avg_frame_rate
                ));
            }
            if !is_5994(rn, rd) {
                let hint = if rn.checked_mul(1001) == rd.checked_mul(30_000) {
                    " (29.97 is what 1080i59.94, two fields per frame, or 1080p29.97 records)"
                } else {
                    ""
                };
                out.refusals.push(format!(
                    "{rate_text} fps ({}/{}): set the camera to 59.94 fps (1080p59.94, exactly 60000/1001), not {rate_text}{hint}",
                    rn, rd
                ));
            } else if same && !is_5994(an, ad) {
                out.refusals.push(format!(
                    "average frame rate {} is not 60000/1001: set the camera to a fixed 59.94 fps recording",
                    v.avg_frame_rate
                ));
            }
        }
        _ => out.refusals.push(format!(
            "frame rate not understood (r_frame_rate {:?}, avg_frame_rate {:?}): record a fixed 59.94 fps file the camera's own recorder writes",
            v.r_frame_rate, v.avg_frame_rate
        )),
    }
    // The timestamps themselves: a fixed 59.94 recording presents every
    // frame 1001/60000 s after the one before (to a container tick).
    if let Some((lo, hi)) = p.pts_intervals {
        let period = 1001.0 / 60_000.0;
        let tol = interval_tolerance_s(v);
        if hi - lo > tol {
            out.refusals.push(format!(
                "variable frame rate (frame intervals from {:.3} ms to {:.3} ms in the file): set the camera to a fixed 59.94 fps recording, not variable frame rate",
                lo * 1e3,
                hi * 1e3
            ));
        } else if r.is_some_and(|(n, d)| is_5994(n, d))
            && ((lo - period).abs() > tol || (hi - period).abs() > tol)
        {
            let off = if (lo - period).abs() > (hi - period).abs() {
                lo
            } else {
                hi
            };
            out.refusals.push(format!(
                "frame interval {:.3} ms does not match the declared 59.94 fps (16.683 ms): set the camera to a fixed 59.94 fps recording",
                off * 1e3
            ));
        }
    }

    // Pixels: square, upright.
    match v.sample_aspect_ratio.as_str() {
        "" | "1:1" | "0:1" | "N/A" => {}
        sar => out.refusals.push(format!(
            "non-square pixels (sample aspect ratio {sar}): set the camera to 1920x1080 with square pixels, not an anamorphic or stretched mode"
        )),
    }
    if let Some(rot) = v.rotation
        && rot.rem_euclid(360.0) != 0.0
    {
        out.refusals.push(format!(
            "display rotation {rot:.0} degrees in the file: mount the camera upright and turn off auto-rotate and image flip"
        ));
    }

    // Scan.
    let interlaced = matches!(v.field_order.as_str(), "tt" | "bb" | "tb" | "bt");
    match v.field_order.as_str() {
        "progressive" => {}
        "" => out
            .notes
            .push("field order not recorded in the file: assumed progressive".into()),
        fo if interlaced => out.refusals.push(format!(
            "interlaced (field order {fo}): set the camera to 1080p59.94 progressive, not 1080i"
        )),
        fo => out.refusals.push(format!(
            "field order {fo:?} not understood: set the camera to 1080p59.94 progressive"
        )),
    }

    // Codec.
    let codec = codec_label(v);
    match v.codec_name.as_str() {
        "prores" => {
            if v.profile != "HQ" {
                out.refusals.push(format!(
                    "ProRes profile {:?}: set the codec to ProRes 422 HQ, not {codec}",
                    v.profile
                ));
            }
        }
        "hqx" | "v210" => {}
        "h264" | "hevc" => match effective_bitrate(p, v) {
            Some((b, computed)) => {
                out.bitrate = Some(b);
                if computed {
                    out.notes.push(format!(
                        "video bit rate not in the stream header: computed {} from the stream's bytes and duration",
                        mbps(b)
                    ));
                }
                // No floor (D-051): a low rate is said, never refused.
                if b < LOW_BITRATE_NOTE_BELOW {
                    out.notes.push(format!(
                        "{codec} at {}: a low bit rate (under 20 Mb/s): accepted; expect more compression artefacts on painted lines and in the matte (ProRes 422 HQ or a higher rate, if the camera offers it, gives cleaner pictures)",
                        mbps(b)
                    ));
                }
            }
            None => out.notes.push(format!(
                "{codec} bit rate unknown (no header figure, no duration to compute it from): accepted; the manifest's format says \"bit rate unknown\""
            )),
        },
        "" => out
            .refusals
            .push("codec not identified: record ProRes 422 HQ, H.264 or HEVC".into()),
        other => out.refusals.push(format!(
            "codec {other}: set the camera to record ProRes 422 HQ, H.264 or HEVC"
        )),
    }

    // Samples.
    let f = &v.pix_fmt;
    match pix.chroma {
        Chroma::Unknown => out.refusals.push(format!(
            "pixel format {f:?} not understood: record Y'CbCr 4:2:2 or 4:2:0, 8- or 10-bit"
        )),
        Chroma::Rgb => out.refusals.push(format!(
            "RGB samples ({f}): record Y'CbCr 4:2:2 or 4:2:0, not RGB"
        )),
        Chroma::Gray => out
            .refusals
            .push(format!("monochrome ({f}): record colour Y'CbCr video")),
        Chroma::C444 => out.refusals.push(format!(
            "4:4:4 chroma ({f}): set the camera to 4:2:2 (or 4:2:0), not 4:4:4"
        )),
        Chroma::OtherYcbcr => out.refusals.push(format!(
            "chroma sampling {f}: set the camera to 4:2:2 or 4:2:0"
        )),
        Chroma::C420 | Chroma::C422 => {}
    }
    if pix.alpha {
        out.refusals.push(format!(
            "alpha channel ({f}): record video without an alpha channel"
        ));
    }
    // HQX holds 12-bit samples, which FFmpeg's decoder delivers in a 16-bit
    // layout (`yuv422p16le`, value `v` as `(v << 4) | (v >> 8)`); that is
    // the one 16-bit format accepted, and only for `hqx` with 4:2:2.
    let hqx_16 = v.codec_name == "hqx" && pix.depth == 16 && pix.chroma == Chroma::C422;
    let sample_bits = if hqx_16 { 12 } else { pix.depth };
    if pix.chroma != Chroma::Unknown
        && pix.chroma != Chroma::Rgb
        && !hqx_16
        && !matches!(pix.depth, 8 | 10)
    {
        out.refusals.push(format!(
            "{}-bit samples ({f}): set the camera to 10-bit (or 8-bit), not {}-bit",
            pix.depth, pix.depth
        ));
    }
    if matches!(v.codec_name.as_str(), "prores" | "hqx" | "v210") && pix.chroma == Chroma::C420 {
        out.refusals.push(format!(
            "{codec} with 4:2:0 chroma ({f}): set the camera to 4:2:2"
        ));
    }

    // Range. A `yuvj*` pixel format is full range whatever the tag says.
    const FULL_RANGE: &str =
        "set the camera's recording range to legal/video (64 to 940), not full/data";
    let mut untagged = Vec::new();
    if pix.j_range {
        out.refusals.push(format!("full range ({f}): {FULL_RANGE}"));
    } else {
        match v.color_range.as_str() {
            "tv" => {}
            "pc" => out.refusals.push(format!("full range (pc): {FULL_RANGE}")),
            "" => untagged.push("range"),
            other => out.refusals.push(format!(
                "range {other:?} not understood: set the camera's recording range to legal/video (64 to 940)"
            )),
        }
    }

    // Colour: primaries, transfer, matrix.
    for (what, tag) in [
        ("colour primaries", &v.color_primaries),
        ("transfer", &v.color_transfer),
        ("colour matrix", &v.color_space),
    ] {
        match tag.as_str() {
            "bt709" => {}
            "" => untagged.push(what),
            t => out.refusals.push(format!(
                "{what} {t} ({}): set the camera to Rec.709 SDR, not {}",
                colour_family(t),
                colour_family(t)
            )),
        }
    }
    if !untagged.is_empty() {
        out.notes.push(format!(
            "{UNTAGGED_NOTE} ({} not tagged in the file; the ingest tags them)",
            untagged.join(", ")
        ));
    }

    // Other streams: reported, never refused.
    if !p.audio.is_empty() {
        let desc: Vec<String> = p
            .audio
            .iter()
            .map(|a| format!("{} {} ch {} Hz", a.codec_name, a.channels, a.sample_rate))
            .collect();
        out.notes.push(format!(
            "{} audio stream(s) ({}): ignored, the ingest writes video only",
            p.audio.len(),
            desc.join("; ")
        ));
    }
    if p.extra_video > 0 {
        out.notes.push(format!(
            "{} further video stream(s): ignored, only the first is ingested",
            p.extra_video
        ));
    }
    if !p.other_streams.is_empty() {
        out.notes.push(format!(
            "other stream(s) ignored: {}",
            p.other_streams.join(", ")
        ));
    }

    // The manifest's description of the original.
    let scan = if interlaced { "i" } else { "p" };
    let mut format = format!(
        "{}x{}{scan}{rate_text} {codec} {} {}-bit",
        v.width,
        v.height,
        chroma_label(pix.chroma),
        sample_bits
    );
    if let Some(b) = out.bitrate {
        format.push(' ');
        format.push_str(&mbps(b));
    } else if matches!(v.codec_name.as_str(), "h264" | "hevc") {
        format.push_str(" bit rate unknown");
    }
    out.format = format;
    out
}

/// Judges a file that sits in the footage directory. On top of every
/// camera rule of [`classify`] it must be in the internal format the
/// engine's `FileInput` opens without conversion (SPEC §6.1, D-026):
/// ProRes 422 HQ or v210, `yuv422p10le`, progressive (recorded, not
/// assumed), tagged `tv` and BT.709 primaries, transfer and matrix. A
/// camera file that `classify` accepts for ingest is refused here with
/// "run `notele-tools ingest` on it": only the ingested copy belongs in the
/// footage set (D-029 g).
pub fn classify_footage(p: &MediaProbe) -> Verdict {
    let mut out = classify(p);
    let Some(v) = &p.video else {
        return out;
    };
    let mut not_internal = |what: String| {
        out.refusals
            .push(format!("{what}: not the internal format; {RUN_INGEST}"));
    };
    match (v.codec_name.as_str(), v.profile.as_str()) {
        ("prores", "HQ") | ("v210", _) => {}
        ("prores", other) => not_internal(format!("ProRes profile {other:?}")),
        (codec, _) => not_internal(format!(
            "codec {}",
            if codec.is_empty() { "unknown" } else { codec }
        )),
    }
    if v.pix_fmt != "yuv422p10le" {
        not_internal(format!(
            "pixel format {} (internal is yuv422p10le)",
            v.pix_fmt
        ));
    }
    // The engine reads the rate GStreamer derives from the track timing:
    // internal files time every frame at exactly 1001/60000 s, so both
    // rates are exactly 60000/1001 (the ingest retimes; `classify` lets a
    // camera file's average be a tick off).
    let exact = |s: &str| rational(s).is_some_and(|(n, d)| is_5994(n, d));
    let avg_unknown = matches!(v.avg_frame_rate.as_str(), "" | "0/0");
    // A wrong r_frame_rate is already refused by `classify` (a camera
    // setting); here only the timing the ingest fixes.
    if exact(&v.r_frame_rate) && !(exact(&v.avg_frame_rate) || avg_unknown) {
        not_internal(format!(
            "frame timing r_frame_rate {} avg_frame_rate {} (internal files are exactly 60000/1001 on both)",
            v.r_frame_rate, v.avg_frame_rate
        ));
    }
    if v.field_order != "progressive" {
        not_internal(format!(
            "field order {:?} (internal files record progressive)",
            v.field_order
        ));
    }
    let mut tags = Vec::new();
    for (what, tag, want) in [
        ("range", &v.color_range, "tv"),
        ("primaries", &v.color_primaries, "bt709"),
        ("transfer", &v.color_transfer, "bt709"),
        ("matrix", &v.color_space, "bt709"),
    ] {
        if tag != want {
            tags.push(format!(
                "{what} {}",
                if tag.is_empty() {
                    "untagged"
                } else {
                    tag.as_str()
                }
            ));
        }
    }
    if !tags.is_empty() {
        not_internal(format!(
            "colour tags {} (internal files are tagged tv, bt709, bt709, bt709)",
            tags.join(", ")
        ));
    }
    // The assumption notes do not apply: untagged is refused here.
    out.notes
        .retain(|n| !n.starts_with(UNTAGGED_NOTE) && !n.starts_with("field order not recorded"));
    out
}
