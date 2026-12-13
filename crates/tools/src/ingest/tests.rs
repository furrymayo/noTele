//! Tests of `ingest` (card M2-13a). The classifier is judged on canned
//! ffprobe JSON, one test per accept and refuse row of the design's table
//! (D2), asserting the camera-facing message. The remux and transcode path
//! runs on tiny lavfi inputs where the FFmpeg CLI exists; with
//! `NOTELE_REQUIRE_FFMPEG=1` (CI) a missing tool fails instead of NOT RUN.

use super::classify::{Chroma, MIN_COMPRESSED_BITRATE, classify, pix_info, rational};
use super::convert::{Plan, UPSAMPLE_FILTER, command_line, ffmpeg_args};
use super::probe::{MediaProbe, parse_probe_json};
use super::*;
use serde_json::{Value, json};
use std::process::{Command, Stdio};

fn s(a: &[&str]) -> Vec<String> {
    a.iter().map(|x| (*x).to_owned()).collect()
}

/// The ffprobe JSON of an FFmpeg-written ProRes 422 HQ file with BT.709
/// tags (ffprobe 9.0.2), the base every canned case edits.
fn base_json() -> Value {
    json!({
        "streams": [{
            "index": 0, "codec_name": "prores", "profile": "HQ", "codec_type": "video",
            "codec_tag_string": "apch", "width": 1920, "height": 1080, "pix_fmt": "yuv422p10le",
            "color_range": "tv", "color_space": "bt709", "color_transfer": "bt709",
            "color_primaries": "bt709", "field_order": "progressive",
            "r_frame_rate": "60000/1001", "avg_frame_rate": "60000/1001",
            "time_base": "1/60000", "duration": "0.100100", "bit_rate": "158477602",
            "bits_per_raw_sample": "10", "nb_frames": "6"
        }],
        "format": {
            "format_name": "mov,mp4,m4a,3gp,3g2,mj2", "duration": "0.100100",
            "size": "1983738", "bit_rate": "158540499"
        }
    })
}

/// A probe built from the base JSON with the video stream edited.
fn canned(edit: impl FnOnce(&mut serde_json::Map<String, Value>)) -> MediaProbe {
    let mut v = base_json();
    let stream = v["streams"][0].as_object_mut().unwrap();
    edit(stream);
    parse_probe_json(&v).unwrap()
}

fn set(stream: &mut serde_json::Map<String, Value>, pairs: &[(&str, Value)]) {
    for (k, v) in pairs {
        if v.is_null() {
            stream.remove(*k);
        } else {
            stream.insert((*k).to_owned(), v.clone());
        }
    }
}

/// An H.264 4:2:0 8-bit stream at `mbps` megabits per second.
fn h264(stream: &mut serde_json::Map<String, Value>, pix_fmt: &str, profile: &str, mbps: u64) {
    set(
        stream,
        &[
            ("codec_name", json!("h264")),
            ("codec_tag_string", json!("avc1")),
            ("profile", json!(profile)),
            ("pix_fmt", json!(pix_fmt)),
            ("bit_rate", json!((mbps * 1_000_000).to_string())),
            ("bits_per_raw_sample", Value::Null),
            ("color_range", Value::Null),
            ("color_space", Value::Null),
            ("color_transfer", Value::Null),
            ("color_primaries", Value::Null),
        ],
    );
}

fn refused_with(p: &MediaProbe, needle: &str) {
    let v = classify(p);
    assert!(!v.accepted(), "accepted, wanted refusal {needle:?}: {v:?}");
    assert!(
        v.refusals.iter().any(|r| r.contains(needle)),
        "no refusal contains {needle:?}: {:?}",
        v.refusals
    );
}

fn accepted(p: &MediaProbe) -> classify::Verdict {
    let v = classify(p);
    assert!(v.accepted(), "refused: {:?}", v.refusals);
    v
}

// ---- accept rows -----------------------------------------------------------

#[test]
fn accepts_prores_422_hq_with_tags() {
    let v = accepted(&canned(|_| {}));
    assert_eq!(v.format, "1920x1080p59.94 ProRes 422 HQ 4:2:2 10-bit");
    assert!(v.notes.is_empty(), "{:?}", v.notes);
    assert_eq!(Plan::for_codec("prores", "HQ"), Plan::Remux);
}

#[test]
fn accepts_prores_422_hq_without_colour_tags_and_says_bt709_is_assumed() {
    let v = accepted(&canned(|st| {
        set(
            st,
            &[
                ("color_space", Value::Null),
                ("color_transfer", Value::Null),
                ("color_primaries", Value::Null),
            ],
        );
    }));
    assert!(
        v.notes
            .iter()
            .any(|n| n
                .contains("colour primaries, transfer, colour matrix not tagged: assumed BT.709")),
        "{:?}",
        v.notes
    );
    // ffprobe's text output spells the same thing "unknown".
    let v = accepted(&canned(|st| {
        set(
            st,
            &[
                ("color_space", json!("unknown")),
                ("color_transfer", json!("unknown")),
                ("color_primaries", json!("unknown")),
                ("color_range", json!("unknown")),
            ],
        );
    }));
    assert!(
        v.notes
            .iter()
            .any(|n| n.contains("range not tagged: assumed legal/video"))
    );
}

/// FFmpeg's hqx decoder delivers its 12-bit samples as `yuv422p16le`
/// (`(v << 4) | (v >> 8)`), so that is what ffprobe reports for HQX 4:2:2.
fn hqx(st: &mut serde_json::Map<String, Value>, pix_fmt: &str) {
    set(
        st,
        &[
            ("codec_name", json!("hqx")),
            ("codec_tag_string", json!("CUVC")),
            ("profile", Value::Null),
            ("pix_fmt", json!(pix_fmt)),
            ("bits_per_raw_sample", Value::Null),
            ("bit_rate", Value::Null),
            ("color_space", Value::Null),
            ("color_transfer", Value::Null),
            ("color_primaries", Value::Null),
        ],
    );
}

#[test]
fn accepts_hqx_422_in_the_decoders_16_bit_layout() {
    let v = accepted(&canned(|st| hqx(st, "yuv422p16le")));
    assert_eq!(v.format, "1920x1080p59.94 HQX 4:2:2 12-bit");
    assert_eq!(Plan::for_codec("hqx", ""), Plan::Transcode);
}

#[test]
fn the_16_bit_layout_is_accepted_for_hqx_only() {
    refused_with(
        &canned(|st| h264(st, "yuv422p16le", "High 4:2:2", 100)),
        "16-bit samples (yuv422p16le): set the camera to 10-bit (or 8-bit), not 16-bit",
    );
    refused_with(
        &canned(|st| set(st, &[("pix_fmt", json!("yuv422p16le"))])),
        "16-bit samples (yuv422p16le)",
    );
    refused_with(
        &canned(|st| hqx(st, "yuv444p16le")),
        "4:4:4 chroma (yuv444p16le)",
    );
    refused_with(
        &canned(|st| hqx(st, "yuva422p16le")),
        "alpha channel (yuva422p16le)",
    );
    refused_with(
        &canned(|st| hqx(st, "yuva444p16le")),
        "alpha channel (yuva444p16le)",
    );
}

#[test]
fn accepts_h264_420_8_bit_at_100_mbps() {
    let v = accepted(&canned(|st| h264(st, "yuv420p", "High", 100)));
    assert_eq!(v.format, "1920x1080p59.94 H.264 4:2:0 8-bit 100 Mb/s");
    assert_eq!(v.bitrate, Some(100_000_000));
    assert_eq!(Plan::for_codec("h264", "High"), Plan::Transcode);
}

#[test]
fn accepts_h264_422_10_bit() {
    let v = accepted(&canned(|st| h264(st, "yuv422p10le", "High 4:2:2", 100)));
    assert_eq!(v.format, "1920x1080p59.94 H.264 4:2:2 10-bit 100 Mb/s");
}

#[test]
fn accepts_h264_420_10_bit_and_422_8_bit() {
    accepted(&canned(|st| h264(st, "yuv420p10le", "High 10", 60)));
    accepted(&canned(|st| h264(st, "yuv422p", "High 4:2:2", 60)));
}

#[test]
fn accepts_hevc_420_8_bit_and_422_10_bit() {
    let v = accepted(&canned(|st| {
        h264(st, "yuv420p", "Main", 100);
        set(
            st,
            &[
                ("codec_name", json!("hevc")),
                ("codec_tag_string", json!("hvc1")),
            ],
        );
    }));
    assert_eq!(v.format, "1920x1080p59.94 HEVC 4:2:0 8-bit 100 Mb/s");
    let v = accepted(&canned(|st| {
        h264(st, "yuv422p10le", "Rext", 100);
        set(
            st,
            &[("codec_name", json!("hevc")), ("color_range", json!("tv"))],
        );
    }));
    assert_eq!(v.format, "1920x1080p59.94 HEVC 4:2:2 10-bit 100 Mb/s");
}

#[test]
fn accepts_exactly_50_mbps_and_refuses_just_under() {
    let v = accepted(&canned(|st| h264(st, "yuv420p", "High", 50)));
    assert_eq!(v.bitrate, Some(MIN_COMPRESSED_BITRATE));
    refused_with(
        &canned(|st| {
            h264(st, "yuv420p", "High", 50);
            set(st, &[("bit_rate", json!("49999999"))]);
        }),
        "H.264 at 50.0 Mb/s: too compressed",
    );
}

#[test]
fn accepts_unknown_field_order_with_a_note() {
    let v = accepted(&canned(|st| set(st, &[("field_order", Value::Null)])));
    assert!(
        v.notes
            .iter()
            .any(|n| n == "field order not recorded in the file: assumed progressive"),
        "{:?}",
        v.notes
    );
    let v = accepted(&canned(|st| set(st, &[("field_order", json!("unknown"))])));
    assert!(v.notes.iter().any(|n| n.contains("assumed progressive")));
}

#[test]
fn audio_timecode_and_extra_video_streams_are_reported_not_refused() {
    let mut v = base_json();
    let streams = v["streams"].as_array_mut().unwrap();
    streams.push(json!({"index": 1, "codec_type": "audio", "codec_name": "pcm_s24le", "channels": 2, "sample_rate": "48000"}));
    streams.push(json!({"index": 2, "codec_type": "data", "codec_tag_string": "tmcd"}));
    streams.push(json!({"index": 3, "codec_type": "video", "codec_name": "mjpeg", "width": 320, "height": 180, "pix_fmt": "yuvj420p"}));
    let p = parse_probe_json(&v).unwrap();
    assert_eq!(p.audio.len(), 1);
    assert_eq!(p.extra_video, 1);
    assert_eq!(p.other_streams, vec!["data (tmcd)".to_owned()]);
    let verdict = accepted(&p);
    assert!(
        verdict
            .notes
            .iter()
            .any(|n| n.contains("1 audio stream(s) (pcm_s24le 2 ch 48000 Hz): ignored")),
        "{:?}",
        verdict.notes
    );
    assert!(
        verdict
            .notes
            .iter()
            .any(|n| n.contains("1 further video stream(s)"))
    );
    assert!(verdict.notes.iter().any(|n| n.contains("data (tmcd)")));
}

#[test]
fn bitrate_is_computed_from_stream_bytes_and_duration_when_the_header_has_none() {
    // 6 frames at 59.94 = 0.1001 s; 750_000 bytes = 6 Mb -> 59.94 Mb/s.
    let mut p = canned(|st| {
        h264(st, "yuv420p", "High", 100);
        set(st, &[("bit_rate", Value::Null)]);
    });
    p.video_bytes = Some(750_000);
    let v = accepted(&p);
    assert_eq!(v.bitrate, Some(59_940_060));
    assert!(
        v.notes
            .iter()
            .any(|n| n.contains("computed 59.9 Mb/s from the stream's bytes and duration")),
        "{:?}",
        v.notes
    );
    assert!(v.format.ends_with("59.9 Mb/s"), "{}", v.format);
    // Under the bar by the computed figure.
    p.video_bytes = Some(250_000);
    refused_with(
        &p,
        "H.264 at 20.0 Mb/s: too compressed for keying and annotation: record at 50 Mb/s or more, or ProRes 422 HQ",
    );
    // No duration anywhere but a frame count and rate: still computable.
    let mut p2 = canned(|st| {
        h264(st, "yuv420p", "High", 100);
        set(st, &[("bit_rate", Value::Null), ("duration", Value::Null)]);
    });
    p2.format_duration_s = None;
    p2.video_bytes = Some(750_000);
    assert_eq!(accepted(&p2).bitrate, Some(59_940_060));
    // Nothing to compute from: refused, never guessed.
    p2.video_bytes = None;
    refused_with(&p2, "H.264 bit rate unknown");
}

// ---- refuse rows -----------------------------------------------------------

#[test]
fn refuses_other_rasters() {
    refused_with(
        &canned(|st| set(st, &[("width", json!(1280)), ("height", json!(720))])),
        "raster 1280x720: set the camera to 1920x1080 (1080p59.94), not 1280x720",
    );
    refused_with(
        &canned(|st| set(st, &[("width", json!(3840)), ("height", json!(2160))])),
        "raster 3840x2160: set the camera to 1920x1080",
    );
}

#[test]
fn refuses_other_rates_by_name() {
    let rate = |r: &str| {
        canned(|st| {
            set(
                st,
                &[("r_frame_rate", json!(r)), ("avg_frame_rate", json!(r))],
            )
        })
    };
    refused_with(
        &rate("50/1"),
        "50 fps (50/1): set the camera to 59.94 fps (1080p59.94, exactly 60000/1001), not 50",
    );
    refused_with(&rate("60/1"), "60 fps (60/1): set the camera to 59.94 fps");
    refused_with(
        &rate("30000/1001"),
        "29.97 fps (30000/1001): set the camera to 59.94 fps (1080p59.94, exactly 60000/1001), not 29.97 (29.97 is what 1080i59.94, two fields per frame, or 1080p29.97 records)",
    );
    refused_with(
        &rate("24000/1001"),
        "23.98 fps (24000/1001): set the camera to 59.94 fps",
    );
    refused_with(&rate("25/1"), "25 fps (25/1)");
    refused_with(
        &rate("5994/100"),
        "59.94 fps (5994/100): set the camera to 59.94 fps (1080p59.94, exactly 60000/1001)",
    );
    // 120000/2002 is the same ratio: accepted.
    accepted(&rate("120000/2002"));
}

#[test]
fn refuses_variable_frame_rate() {
    refused_with(
        &canned(|st| {
            set(
                st,
                &[
                    ("r_frame_rate", json!("60000/1001")),
                    ("avg_frame_rate", json!("2997000/50017")),
                ],
            )
        }),
        "variable frame rate (r_frame_rate 60000/1001, avg_frame_rate 2997000/50017): set the camera to a fixed 59.94 fps recording, not variable frame rate",
    );
    refused_with(
        &canned(|st| set(st, &[("r_frame_rate", json!("0/0"))])),
        "frame rate not understood",
    );
}

#[test]
fn refuses_interlaced_field_orders() {
    for fo in ["tt", "bb", "tb", "bt"] {
        refused_with(
            &canned(|st| set(st, &[("field_order", json!(fo))])),
            &format!(
                "interlaced (field order {fo}): set the camera to 1080p59.94 progressive, not 1080i"
            ),
        );
    }
}

#[test]
fn refuses_other_prores_profiles() {
    refused_with(
        &canned(|st| set(st, &[("profile", json!("LT"))])),
        "ProRes profile \"LT\": set the codec to ProRes 422 HQ, not ProRes 422 LT",
    );
    refused_with(
        &canned(|st| set(st, &[("profile", json!("Proxy"))])),
        "set the codec to ProRes 422 HQ, not ProRes 422 Proxy",
    );
    refused_with(
        &canned(|st| set(st, &[("profile", json!("Standard"))])),
        "not ProRes 422 Standard",
    );
    let p = canned(|st| {
        set(
            st,
            &[
                ("profile", json!("4444")),
                ("pix_fmt", json!("yuv444p12le")),
            ],
        )
    });
    refused_with(
        &p,
        "ProRes profile \"4444\": set the codec to ProRes 422 HQ, not ProRes 4444",
    );
    refused_with(
        &p,
        "4:4:4 chroma (yuv444p12le): set the camera to 4:2:2 (or 4:2:0), not 4:4:4",
    );
    refused_with(
        &p,
        "12-bit samples (yuv444p12le): set the camera to 10-bit (or 8-bit), not 12-bit",
    );
}

#[test]
fn refuses_compressed_codecs_under_50_mbps() {
    refused_with(
        &canned(|st| h264(st, "yuv420p", "High", 20)),
        "H.264 at 20.0 Mb/s: too compressed for keying and annotation: record at 50 Mb/s or more, or ProRes 422 HQ",
    );
    refused_with(
        &canned(|st| {
            h264(st, "yuv420p10le", "Main 10", 35);
            set(st, &[("codec_name", json!("hevc"))]);
        }),
        "HEVC at 35.0 Mb/s: too compressed for keying and annotation",
    );
}

#[test]
fn refuses_other_pixel_formats() {
    refused_with(
        &canned(|st| h264(st, "yuv444p", "High 4:4:4 Predictive", 100)),
        "4:4:4 chroma (yuv444p): set the camera to 4:2:2 (or 4:2:0), not 4:4:4",
    );
    refused_with(
        &canned(|st| {
            set(
                st,
                &[
                    ("codec_name", json!("hqx")),
                    ("pix_fmt", json!("yuva422p10le")),
                ],
            )
        }),
        "alpha channel (yuva422p10le): record video without an alpha channel",
    );
    refused_with(
        &canned(|st| set(st, &[("pix_fmt", json!("gbrp10le"))])),
        "RGB samples (gbrp10le): record Y'CbCr 4:2:2 or 4:2:0, not RGB",
    );
    refused_with(
        &canned(|st| h264(st, "yuv422p12le", "High 4:4:4 Predictive", 100)),
        "12-bit samples (yuv422p12le): set the camera to 10-bit (or 8-bit), not 12-bit",
    );
    refused_with(
        &canned(|st| set(st, &[("pix_fmt", json!("yuv422p16le"))])),
        "16-bit samples (yuv422p16le)",
    );
    refused_with(
        &canned(|st| h264(st, "gray", "High", 100)),
        "monochrome (gray): record colour Y'CbCr video",
    );
    refused_with(
        &canned(|st| h264(st, "yuv411p", "High", 100)),
        "chroma sampling yuv411p: set the camera to 4:2:2 or 4:2:0",
    );
    refused_with(
        &canned(|st| set(st, &[("pix_fmt", Value::Null)])),
        "pixel format \"\" not understood",
    );
}

#[test]
fn refuses_full_range() {
    refused_with(
        &canned(|st| set(st, &[("color_range", json!("pc"))])),
        "full range (pc): set the camera's recording range to legal/video (64 to 940), not full/data",
    );
    // libx264 full range: yuvj420p and range pc.
    refused_with(
        &canned(|st| {
            h264(st, "yuvj420p", "High", 100);
            set(st, &[("color_range", json!("pc"))]);
        }),
        "full range (yuvj420p): set the camera's recording range to legal/video (64 to 940), not full/data",
    );
    refused_with(
        &canned(|st| h264(st, "yuvj422p", "High 4:2:2", 100)),
        "full range (yuvj422p)",
    );
    // A yuvj format tagged tv is still full range (the format says so).
    let v = classify(&canned(|st| {
        h264(st, "yuvj420p", "High", 100);
        set(st, &[("color_range", json!("tv"))]);
    }));
    assert_eq!(
        v.refusals,
        vec![
            "full range (yuvj420p): set the camera's recording range to legal/video (64 to 940), not full/data"
                .to_owned()
        ]
    );
}

#[test]
fn refuses_non_bt709_colour_tags() {
    refused_with(
        &canned(|st| set(st, &[("color_primaries", json!("bt2020"))])),
        "colour primaries bt2020 (BT.2020): set the camera to Rec.709 SDR, not BT.2020",
    );
    refused_with(
        &canned(|st| set(st, &[("color_transfer", json!("arib-std-b67"))])),
        "transfer arib-std-b67 (HLG): set the camera to Rec.709 SDR, not HLG",
    );
    refused_with(
        &canned(|st| set(st, &[("color_transfer", json!("smpte2084"))])),
        "transfer smpte2084 (PQ (HDR10)): set the camera to Rec.709 SDR, not PQ (HDR10)",
    );
    refused_with(
        &canned(|st| set(st, &[("color_space", json!("bt2020nc"))])),
        "colour matrix bt2020nc (BT.2020): set the camera to Rec.709 SDR, not BT.2020",
    );
    refused_with(
        &canned(|st| set(st, &[("color_space", json!("smpte170m"))])),
        "colour matrix smpte170m (Rec.601): set the camera to Rec.709 SDR, not Rec.601",
    );
    refused_with(
        &canned(|st| set(st, &[("color_transfer", json!("log100"))])),
        "transfer log100 (a log curve): set the camera to Rec.709 SDR, not a log curve",
    );
    // Every tagged field is reported, so the user changes them all at once.
    let v = classify(&canned(|st| {
        set(
            st,
            &[
                ("color_primaries", json!("bt2020")),
                ("color_transfer", json!("arib-std-b67")),
                ("color_space", json!("bt2020nc")),
            ],
        );
    }));
    assert_eq!(v.refusals.len(), 3, "{:?}", v.refusals);
}

#[test]
fn refuses_other_codecs_and_missing_video() {
    for codec in [
        "dnxhd",
        "mpeg2video",
        "mjpeg",
        "v210",
        "rawvideo",
        "prores_raw",
    ] {
        refused_with(
            &canned(|st| {
                set(
                    st,
                    &[("codec_name", json!(codec)), ("profile", Value::Null)],
                )
            }),
            &format!(
                "codec {codec}: set the camera to record ProRes 422 HQ, or H.264/HEVC at 50 Mb/s or more"
            ),
        );
    }
    refused_with(
        &canned(|st| {
            set(
                st,
                &[
                    ("codec_name", json!("prores")),
                    ("pix_fmt", json!("yuv420p")),
                ],
            )
        }),
        "ProRes 422 HQ with 4:2:0 chroma (yuv420p): set the camera to 4:2:2",
    );
    let p = parse_probe_json(
        &json!({"streams": [{"codec_type": "audio", "codec_name": "aac"}], "format": {}}),
    )
    .unwrap();
    refused_with(&p, "no video stream");
    assert!(parse_probe_json(&json!({"format": {}})).is_err());
}

#[test]
fn every_problem_is_listed_at_once() {
    // 1080i50 ProRes LT, full range, BT.2020: five settings to change.
    let v = classify(&canned(|st| {
        set(
            st,
            &[
                ("profile", json!("LT")),
                ("r_frame_rate", json!("25/1")),
                ("avg_frame_rate", json!("25/1")),
                ("field_order", json!("tt")),
                ("color_range", json!("pc")),
                ("color_primaries", json!("bt2020")),
            ],
        );
    }));
    assert_eq!(v.refusals.len(), 5, "{:?}", v.refusals);
    assert_eq!(v.format, "1920x1080i25 ProRes 422 LT 4:2:2 10-bit");
}

#[test]
fn pixel_format_names_are_read_correctly() {
    let p = pix_info("yuv422p10le");
    assert_eq!(
        (p.chroma, p.depth, p.alpha, p.j_range),
        (Chroma::C422, 10, false, false)
    );
    let p = pix_info("yuv420p");
    assert_eq!((p.chroma, p.depth), (Chroma::C420, 8));
    let p = pix_info("yuvj420p");
    assert!(p.j_range && p.chroma == Chroma::C420 && p.depth == 8);
    let p = pix_info("yuva444p12be");
    assert_eq!((p.chroma, p.depth, p.alpha), (Chroma::C444, 12, true));
    assert_eq!(pix_info("gray").chroma, Chroma::Gray);
    assert_eq!(pix_info("gray10le").depth, 10);
    assert_eq!(pix_info("bgra").chroma, Chroma::Rgb);
    assert!(pix_info("bgra").alpha);
    assert_eq!(pix_info("gbrp").chroma, Chroma::Rgb);
    assert_eq!(pix_info("uyvy422").chroma, Chroma::Unknown);
    assert_eq!(pix_info("yuv440p").chroma, Chroma::OtherYcbcr);
    assert_eq!(rational("60000/1001"), Some((60_000, 1001)));
    assert_eq!(rational("0/0"), None);
    assert_eq!(rational("abc"), None);
}

// ---- command lines ---------------------------------------------------------

#[test]
fn remux_copies_video_only_with_prores_metadata_and_container_tags() {
    let a = ffmpeg_args(
        Plan::Remux,
        Path::new("in.mov"),
        Path::new("out.mov.ingesting"),
    );
    let line = command_line(&a);
    for want in [
        "-map 0:v:0",
        "-c:v copy",
        "-bsf:v 'prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709'",
        "-color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv",
        "-f mov out.mov.ingesting",
        "-nostdin",
    ] {
        assert!(line.contains(want), "{want:?} not in {line}");
    }
    assert!(
        !line.contains("prores_ks") && !line.contains("-vf"),
        "{line}"
    );
}

#[test]
fn transcode_uses_prores_ks_hq_passthrough_and_the_upsample_filter() {
    let a = ffmpeg_args(
        Plan::Transcode,
        Path::new("in.mp4"),
        Path::new("out.mov.ingesting"),
    );
    let line = command_line(&a);
    for want in [
        "-map 0:v:0",
        &format!("-vf '{UPSAMPLE_FILTER}'"),
        "-fps_mode passthrough",
        "-c:v prores_ks -profile:v 3 -vendor apl0",
        "-color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv",
        "-f mov out.mov.ingesting",
    ] {
        assert!(line.contains(want), "{want:?} not in {line}");
    }
    assert!(!line.contains("-c:a") && !line.contains("copy"), "{line}");
    assert!(UPSAMPLE_FILTER.starts_with("scale=flags=neighbor"));
    assert!(UPSAMPLE_FILTER.contains("format=yuv422p10le"));
}

#[test]
fn parses_the_documented_forms_and_refuses_the_rest() {
    assert_eq!(
        parse(&s(&["check", "a.mov", "b.mp4"])).unwrap(),
        Cmd::Check(vec![PathBuf::from("a.mov"), PathBuf::from("b.mp4")])
    );
    assert_eq!(
        parse(&s(&[
            "in.mp4",
            "--out",
            "cam1-wide-001.mov",
            "--overwrite",
            "--keep-failed"
        ]))
        .unwrap(),
        Cmd::Ingest(IngestArgs {
            input: "in.mp4".into(),
            out: "cam1-wide-001.mov".into(),
            overwrite: true,
            keep_failed: true,
        })
    );
    for bad in [
        &[][..],
        &["check"][..],
        &["check", "--out"][..],
        &["in.mp4"][..],
        &["--out", "x.mov"][..],
        &["in.mp4", "--out"][..],
        &["in.mp4", "more.mp4", "--out", "x.mov"][..],
        &["in.mp4", "--out", "x.mov", "--bogus"][..],
        &["--help"][..],
    ] {
        assert!(parse(&s(bad)).is_err(), "{bad:?}");
    }
    assert!(valid_out_name(Path::new("d/cam1-wide-001.mov")).is_ok());
    for bad in [
        "cam 1.mov",
        "cam1.mp4",
        ".cam1.mov",
        "cam1(1).mov",
        "x.mov.ingesting",
    ] {
        assert!(valid_out_name(Path::new(bad)).is_err(), "{bad}");
    }
    assert_eq!(
        ingesting_path(Path::new("a/b.mov")),
        PathBuf::from("a/b.mov.ingesting")
    );
    assert_eq!(
        sidecar_path(Path::new("b.mov")),
        PathBuf::from("b.mov.ingest.json")
    );
}

#[test]
fn a_missing_input_or_out_equal_to_input_is_an_error_before_anything_runs() {
    let d = scratch("args");
    let e = main(&s(&[
        "no-such-file.mov",
        "--out",
        d.join("x.mov").to_str().unwrap(),
    ]))
    .unwrap_err();
    assert!(e.contains("no such file"), "{e}");
    let same = d.join("same.mov");
    std::fs::write(&same, b"not a movie").unwrap();
    let e = main(&s(&[
        same.to_str().unwrap(),
        "--out",
        same.to_str().unwrap(),
    ]))
    .unwrap_err();
    assert!(e.contains("never writes over its input"), "{e}");
    assert_eq!(std::fs::read(&same).unwrap(), b"not a movie");
    let e = main(&s(&["check", d.join("absent.mov").to_str().unwrap()])).unwrap_err();
    assert!(e.contains("no such file"), "{e}");
    let _ = std::fs::remove_dir_all(&d);
}

// ---- with the FFmpeg CLI -----------------------------------------------------

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("notele-ingest-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// NOT RUN without the tools, unless CI requires them (`NOTELE_REQUIRE_FFMPEG=1`).
fn tools_or_not_run() -> bool {
    if ff::tools_present() {
        return true;
    }
    assert!(
        std::env::var_os("NOTELE_REQUIRE_FFMPEG").is_none(),
        "{}",
        ff::NOT_RUN_REASON
    );
    eprintln!("NOT RUN: {}", ff::NOT_RUN_REASON);
    false
}

fn has_encoder(name: &str) -> bool {
    Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .stdin(Stdio::null())
        .output()
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .any(|l| l.split_whitespace().nth(1) == Some(name))
        })
        .unwrap_or(false)
}

/// A few frames of `testsrc2` at 1920x1080 59.94 encoded with `codec_args`.
fn lavfi(out: &Path, frames: u32, size_rate: &str, codec_args: &[&str]) {
    let st = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-y", "-f", "lavfi", "-i"])
        .arg(format!("testsrc2={size_rate}"))
        .args(["-frames:v", &frames.to_string()])
        .args(codec_args)
        .arg(out)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success(), "ffmpeg could not write {}", out.display());
}

const HD5994: &str = "size=1920x1080:rate=60000/1001";

fn read_sidecar(out: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(sidecar_path(out)).unwrap()).unwrap()
}

#[test]
fn remuxes_prores_hq_bit_identically_with_bt709_tags() {
    if !tools_or_not_run() {
        return;
    }
    let d = scratch("remux");
    let input = d.join("camera-untagged.mov");
    lavfi(
        &input,
        8,
        HD5994,
        &[
            "-pix_fmt",
            "yuv422p10le",
            "-c:v",
            "prores_ks",
            "-profile:v",
            "3",
            "-vendor",
            "apl0",
        ],
    );
    let out = d.join("cam1-wide-001.mov");
    assert!(main(&s(&["check", input.to_str().unwrap()])).unwrap());
    assert!(
        main(&s(&[
            input.to_str().unwrap(),
            "--out",
            out.to_str().unwrap()
        ]))
        .unwrap()
    );
    assert!(out.is_file());
    assert!(!ingesting_path(&out).exists());
    let p = ff::ffprobe(&out).unwrap();
    assert!(
        ff::probe_problems_for(&p, "prores", 8, 1920, 1080).is_empty(),
        "{:?}",
        ff::probe_problems_for(&p, "prores", 8, 1920, 1080)
    );
    assert_eq!(prores_profile(&out).unwrap(), "HQ");
    assert_eq!(framemd5(&input).unwrap(), framemd5(&out).unwrap());
    let side = read_sidecar(&out);
    assert_eq!(side["plan"], "remux");
    assert_eq!(side["frames"], 8);
    assert_eq!(side["checks"]["remux_bit_identical"], true);
    assert_eq!(side["checks"]["output_decoded_frames"], 8);
    assert_eq!(
        side["checks"]["gstreamer_decode_checked"],
        cfg!(feature = "fileio")
    );
    assert_eq!(side["sha256"].as_str().unwrap(), sha256(&out).unwrap());
    assert!(side["command"].as_str().unwrap().contains("-c:v copy"));
    // The input is untouched and never overwritten; the output is not
    // overwritten without --overwrite.
    assert_eq!(side["input"]["decoded_frames"], 8);
    let e = main(&s(&[
        input.to_str().unwrap(),
        "--out",
        out.to_str().unwrap(),
    ]))
    .unwrap_err();
    assert!(e.contains("exists"), "{e}");
    assert!(
        main(&s(&[
            input.to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
            "--overwrite"
        ]))
        .unwrap()
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn transcodes_8_bit_h264_to_prores_hq_and_checks_it() {
    if !tools_or_not_run() {
        return;
    }
    if !has_encoder("libx264") {
        assert!(
            std::env::var_os("NOTELE_REQUIRE_FFMPEG").is_none(),
            "ffmpeg has no libx264 encoder: the transcode test needs it"
        );
        eprintln!("NOT RUN: ffmpeg has no libx264 encoder");
        return;
    }
    let d = scratch("transcode");
    let input = d.join("camera.mp4");
    // qp 1: about 60 Mb/s on testsrc2, over the 50 Mb/s bar.
    lavfi(
        &input,
        8,
        HD5994,
        &["-pix_fmt", "yuv420p", "-c:v", "libx264", "-qp", "1"],
    );
    let out = d.join("cam2-tight-002.mov");
    assert!(
        main(&s(&[
            input.to_str().unwrap(),
            "--out",
            out.to_str().unwrap()
        ]))
        .unwrap()
    );
    let p = ff::ffprobe(&out).unwrap();
    assert!(
        ff::probe_problems_for(&p, "prores", 8, 1920, 1080).is_empty(),
        "{:?}",
        ff::probe_problems_for(&p, "prores", 8, 1920, 1080)
    );
    assert_eq!(prores_profile(&out).unwrap(), "HQ");
    assert_eq!(framemd5(&out).unwrap().len(), 8);
    let side = read_sidecar(&out);
    assert_eq!(side["plan"], "transcode");
    assert_eq!(side["upsample_filter"], UPSAMPLE_FILTER);
    assert!(
        side["input"]["format"]
            .as_str()
            .unwrap()
            .starts_with("1920x1080p59.94 H.264 4:2:0 8-bit")
    );
    assert!(
        side["manifest_format"]
            .as_str()
            .unwrap()
            .ends_with(", ingested to ProRes 422 HQ")
    );
    assert_eq!(side["checks"]["remux_bit_identical"], Value::Null);

    // Refusals write nothing: an interlaced-flagged ProRes and a 20 Mb/s H.264.
    let inter = d.join("interlaced.mov");
    lavfi(
        &inter,
        4,
        HD5994,
        &[
            "-vf",
            "setfield=tff",
            "-pix_fmt",
            "yuv422p10le",
            "-c:v",
            "prores_ks",
            "-profile:v",
            "3",
            "-flags",
            "+ildct",
        ],
    );
    let low = d.join("low.mp4");
    lavfi(
        &low,
        4,
        HD5994,
        &[
            "-pix_fmt", "yuv420p", "-c:v", "libx264", "-b:v", "20M", "-maxrate", "20M", "-bufsize",
            "2M",
        ],
    );
    for refused in [&inter, &low] {
        let o = d.join("refused.mov");
        assert!(
            !main(&s(&[
                refused.to_str().unwrap(),
                "--out",
                o.to_str().unwrap()
            ]))
            .unwrap()
        );
        assert!(!o.exists() && !ingesting_path(&o).exists());
        assert!(!main(&s(&["check", refused.to_str().unwrap()])).unwrap());
    }
    // Both accepted files plus a refused one: exit 1 for the batch.
    assert!(
        !main(&s(&[
            "check",
            input.to_str().unwrap(),
            out.to_str().unwrap(),
            low.to_str().unwrap()
        ]))
        .unwrap()
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// D-029's widening rule on FFmpeg's own conversion: with the transcode's
/// filter, every 8-bit code c becomes exactly 4c in luma and chroma, and
/// 4:2:0 chroma lines are doubled, not interpolated (D3 of the design).
#[test]
fn the_upsample_filter_maps_every_8_bit_code_to_4c_and_doubles_chroma_lines() {
    if !tools_or_not_run() {
        return;
    }
    const W: usize = 256;
    const H: usize = 256;
    // Luma row r = code r; chroma (half size) row r = code r, V = 7r mod 256.
    let mut raw = Vec::with_capacity(W * H * 3 / 2);
    for r in 0..H {
        raw.extend(std::iter::repeat_n(r as u8, W));
    }
    for r in 0..H / 2 {
        raw.extend(std::iter::repeat_n(r as u8, W / 2));
    }
    for r in 0..H / 2 {
        raw.extend(std::iter::repeat_n(((r * 7) % 256) as u8, W / 2));
    }
    let d = scratch("widen");
    let src = d.join("in.yuv");
    std::fs::write(&src, &raw).unwrap();
    let out = Command::new("ffmpeg")
        .args([
            "-v", "error", "-nostdin", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s",
        ])
        .arg(format!("{W}x{H}"))
        .arg("-i")
        .arg(&src)
        .args([
            "-vf",
            UPSAMPLE_FILTER,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv422p10le",
            "-",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let px: Vec<u16> = out
        .stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    assert_eq!(px.len(), W * H * 2, "one yuv422p10le frame");
    let (y, cb, cr) = (
        &px[..W * H],
        &px[W * H..W * H + W * H / 2],
        &px[W * H + W * H / 2..],
    );
    for r in 0..H {
        assert!(
            y[r * W..(r + 1) * W].iter().all(|&v| v == 4 * r as u16),
            "luma code {r}"
        );
    }
    for r in 0..H {
        // 4:2:2 chroma line r comes from 4:2:0 line r / 2, doubled.
        let src_row = r / 2;
        assert!(
            cb[r * W / 2..(r + 1) * W / 2]
                .iter()
                .all(|&v| v == 4 * src_row as u16),
            "Cb line {r}"
        );
        assert!(
            cr[r * W / 2..(r + 1) * W / 2]
                .iter()
                .all(|&v| v == 4 * ((src_row * 7) % 256) as u16),
            "Cr line {r}"
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// HQX arrives as `yuv422p16le` with the 12-bit value `v` stored as
/// `(v << 4) | (v >> 8)`. The transcode's filter must map every such code to
/// exactly one 10-bit code, `c10 = (c16 + 32) >> 6` (round half up, clamped
/// to 1023), with no dither: identical lines decode identically.
#[test]
fn the_upsample_filter_maps_hqx_16_bit_codes_by_fixed_rounding_without_dither() {
    if !tools_or_not_run() {
        return;
    }
    const W: usize = 4096;
    const H: usize = 4;
    let code = |v: usize| -> u16 { (((v << 4) | (v >> 8)) & 0xFFFF) as u16 };
    let want = |c16: u16| -> u16 { ((u32::from(c16) + 32) >> 6).min(1023) as u16 };
    let mut raw: Vec<u8> = Vec::with_capacity(W * H * 4);
    // Luma column c = value c; Cb column c = value 2c, Cr column c = 2c + 1.
    for _ in 0..H {
        for c in 0..W {
            raw.extend_from_slice(&code(c).to_le_bytes());
        }
    }
    for _ in 0..H {
        for c in 0..W / 2 {
            raw.extend_from_slice(&code(2 * c).to_le_bytes());
        }
    }
    for _ in 0..H {
        for c in 0..W / 2 {
            raw.extend_from_slice(&code(2 * c + 1).to_le_bytes());
        }
    }
    let d = scratch("hqx16");
    let src = d.join("in.yuv");
    std::fs::write(&src, &raw).unwrap();
    let out = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv422p16le",
            "-s",
        ])
        .arg(format!("{W}x{H}"))
        .arg("-i")
        .arg(&src)
        .args([
            "-vf",
            UPSAMPLE_FILTER,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "yuv422p10le",
            "-",
        ])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let px: Vec<u16> = out
        .stdout
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    assert_eq!(px.len(), W * H * 2, "one yuv422p10le frame");
    let (y, cb, cr) = (
        &px[..W * H],
        &px[W * H..W * H + W * H / 2],
        &px[W * H + W * H / 2..],
    );
    let mut wrong = Vec::new();
    for r in 0..H {
        for c in 0..W {
            if y[r * W + c] != want(code(c)) {
                wrong.push(("Y", r, c, y[r * W + c], want(code(c))));
            }
        }
        for c in 0..W / 2 {
            if cb[r * W / 2 + c] != want(code(2 * c)) {
                wrong.push(("Cb", r, c, cb[r * W / 2 + c], want(code(2 * c))));
            }
            if cr[r * W / 2 + c] != want(code(2 * c + 1)) {
                wrong.push(("Cr", r, c, cr[r * W / 2 + c], want(code(2 * c + 1))));
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} samples off the rule (first: {:?})",
        wrong.len(),
        &wrong[..wrong.len().min(5)]
    );
    // No dither: every line equals the first.
    for r in 1..H {
        assert_eq!(
            &y[r * W..(r + 1) * W],
            &y[..W],
            "luma line {r} differs: dither"
        );
        assert_eq!(
            &cb[r * W / 2..(r + 1) * W / 2],
            &cb[..W / 2],
            "Cb line {r} differs: dither"
        );
    }
    // The edges and the legal range, spelled out.
    assert_eq!(want(code(0)), 0);
    assert_eq!(want(code(256)), 64);
    assert_eq!(want(code(2048)), 512);
    assert_eq!(want(code(3760)), 940);
    assert_eq!(want(code(4095)), 1023);
    let _ = std::fs::remove_dir_all(&d);
}
