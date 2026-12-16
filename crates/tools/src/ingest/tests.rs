//! Tests of `ingest` (card M2-13a). The classifier is judged on canned
//! ffprobe JSON, one test per accept and refuse row of the design's table
//! (D2), asserting the camera-facing message. The remux and transcode path
//! runs on tiny lavfi inputs where the FFmpeg CLI exists; with
//! `NOTELE_REQUIRE_FFMPEG=1` (CI) a missing tool fails instead of NOT RUN.

use super::classify::{
    Chroma, LOW_BITRATE_NOTE_BELOW, RUN_INGEST, UNTAGGED_NOTE, classify, classify_footage,
    pix_info, rational,
};
use super::convert::{Plan, RETIME_BSF, UPSAMPLE_FILTER, command_line, ffmpeg_args};
use super::probe::{MediaProbe, parse_probe_json};
use super::timecode::{SmpteTimecode, day_frames, frame_of};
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
        v.notes.iter().any(|n| n.starts_with(UNTAGGED_NOTE)
            && n.contains("colour primaries, transfer, colour matrix not tagged")),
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
            .any(|n| n.starts_with(UNTAGGED_NOTE) && n.contains("(range, colour primaries")),
        "{:?}",
        v.notes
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

/// D-051: no bit-rate floor. A rate under 20 Mb/s is accepted with a note;
/// at 20 Mb/s and over there is no note. The rate is in the format either way.
#[test]
fn low_bit_rates_are_accepted_with_a_note_under_20_mbps() {
    let low_note = |v: &classify::Verdict| {
        v.notes
            .iter()
            .any(|n| n.contains("a low bit rate (under 20 Mb/s): accepted"))
    };
    let v = accepted(&canned(|st| h264(st, "yuv420p", "High", 20)));
    assert_eq!(v.bitrate, Some(LOW_BITRATE_NOTE_BELOW));
    assert!(!low_note(&v), "{:?}", v.notes);
    for rate in ["19999999", "8000000", "1000000"] {
        let v = accepted(&canned(|st| {
            h264(st, "yuv420p", "High", 20);
            set(st, &[("bit_rate", json!(rate))]);
        }));
        assert!(low_note(&v), "{rate}: {:?}", v.notes);
        assert!(v.format.ends_with(" Mb/s"), "{}", v.format);
    }
    let v = accepted(&canned(|st| {
        h264(st, "yuv420p10le", "Main 10", 8);
        set(st, &[("codec_name", json!("hevc"))]);
    }));
    assert!(
        v.notes
            .iter()
            .any(|n| n.starts_with("HEVC at 8.0 Mb/s: a low bit rate")),
        "{:?}",
        v.notes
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
    // Low by the computed figure (12.5 Mb over 0.1001 s): a note, no refusal.
    p.video_bytes = Some(156_250);
    let v = accepted(&p);
    assert!(
        v.notes
            .iter()
            .any(|n| n.starts_with("H.264 at 12.5 Mb/s: a low bit rate (under 20 Mb/s)")),
        "{:?}",
        v.notes
    );
    // No duration anywhere but a frame count and rate: still computable.
    let mut p2 = canned(|st| {
        h264(st, "yuv420p", "High", 100);
        set(st, &[("bit_rate", Value::Null), ("duration", Value::Null)]);
    });
    p2.format_duration_s = None;
    p2.video_bytes = Some(750_000);
    assert_eq!(accepted(&p2).bitrate, Some(59_940_060));
    // Nothing to compute from: accepted, never guessed, said in the format.
    p2.video_bytes = None;
    let v = accepted(&p2);
    assert_eq!(v.bitrate, None);
    assert!(
        v.notes
            .iter()
            .any(|n| n.starts_with("H.264 bit rate unknown"))
    );
    assert_eq!(
        v.format,
        "1920x1080p59.94 H.264 4:2:0 8-bit bit rate unknown"
    );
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

/// D-051: a typical school recording (H.264 High 8-bit 4:2:0 at about
/// 30 Mb/s, the first court delivery) is supported input, labelled with its
/// measured rate and no low-rate note.
#[test]
fn accepts_school_rate_h264_and_hevc_without_a_note() {
    let v = accepted(&canned(|st| h264(st, "yuv420p", "High", 30)));
    assert_eq!(v.format, "1920x1080p59.94 H.264 4:2:0 8-bit 30.0 Mb/s");
    assert!(
        !v.notes.iter().any(|n| n.contains("low bit rate")),
        "{:?}",
        v.notes
    );
    let v = accepted(&canned(|st| {
        h264(st, "yuv420p10le", "Main 10", 35);
        set(st, &[("codec_name", json!("hevc"))]);
    }));
    assert_eq!(v.format, "1920x1080p59.94 HEVC 4:2:0 10-bit 35.0 Mb/s");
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
    for codec in ["dnxhd", "mpeg2video", "mjpeg", "rawvideo", "prores_raw"] {
        refused_with(
            &canned(|st| {
                set(
                    st,
                    &[("codec_name", json!(codec)), ("profile", Value::Null)],
                )
            }),
            &format!("codec {codec}: set the camera to record ProRes 422 HQ, H.264 or HEVC"),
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
        &format!(
            "-bsf:v '{RETIME_BSF},prores_metadata=color_primaries=bt709:color_trc=bt709:colorspace=bt709'"
        ),
        "-color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv",
        "-video_track_timescale 60000 -write_tmcd 0 -f mov out.mov.ingesting",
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
        &format!("-bsf:v '{RETIME_BSF}'"),
        "-color_primaries bt709 -color_trc bt709 -colorspace bt709 -color_range tv",
        "-video_track_timescale 60000 -write_tmcd 0 -f mov out.mov.ingesting",
    ] {
        assert!(line.contains(want), "{want:?} not in {line}");
    }
    // Two setts: into the 1/60000 time base, then count in it (no
    // `prescale`, which FFmpeg 8.0.1 lacks).
    assert_eq!(
        RETIME_BSF,
        "setts=time_base=1/60000,setts=ts=N*1001:duration=1001"
    );
    assert!(!line.contains("-c:a") && !line.contains("copy"), "{line}");
    assert!(UPSAMPLE_FILTER.starts_with("scale=flags=neighbor"));
    assert!(UPSAMPLE_FILTER.contains("format=yuv422p10le"));
}

#[test]
fn parses_the_documented_forms_and_refuses_the_rest() {
    assert_eq!(
        parse(&s(&["check", "a.mov", "b.mp4"])).unwrap(),
        Cmd::Check {
            files: vec![PathBuf::from("a.mov"), PathBuf::from("b.mp4")],
            footage: false
        }
    );
    assert_eq!(
        parse(&s(&["check", "--footage", "a.mov"])).unwrap(),
        Cmd::Check {
            files: vec![PathBuf::from("a.mov")],
            footage: true
        }
    );
    assert_eq!(
        parse(&s(&["frame", "a.mov", "01:00:00;00"])).unwrap(),
        Cmd::Frame {
            clip: PathBuf::from("a.mov"),
            timecode: "01:00:00;00".into()
        }
    );
    assert!(parse(&s(&["frame", "a.mov"])).is_err());
    assert!(parse(&s(&["check", "--footage"])).is_err());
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
    // The range is in the file whatever FFmpeg wrote: an `nclx` colour atom
    // with full-range flag 0, never the range-less `nclc` FFmpeg's mov
    // muxer writes (FFmpeg 8 and earlier read that as range unknown; CI).
    let bytes = std::fs::read(&out).unwrap();
    let at = bytes
        .windows(8)
        .position(|w| w == b"colrnclx")
        .expect("no nclx colr atom in the ingested file");
    assert_eq!(&bytes[at + 8..at + 15], &[0, 1, 0, 1, 0, 1, 0]);
    assert!(!bytes.windows(8).any(|w| w == b"colrnclc"));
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
            .starts_with("ProRes 422 HQ 10-bit 4:2:2 (from 1920x1080p59.94 H.264 4:2:0 8-bit")
    );
    assert_eq!(side["checks"]["remux_bit_identical"], Value::Null);

    // Refusals write nothing: an interlaced-flagged ProRes and a full-range
    // H.264 (`yuvj420p`).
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
    let full = d.join("full.mp4");
    lavfi(
        &full,
        4,
        HD5994,
        &["-pix_fmt", "yuvj420p", "-c:v", "libx264", "-qp", "1"],
    );
    for refused in [&inter, &full] {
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
    // D-051: a low-rate H.264 (about 4 Mb/s) is accepted with the low-rate
    // note and ingested like any other; its rate is in the manifest format.
    let low = d.join("low.mp4");
    lavfi(
        &low,
        30,
        HD5994,
        &[
            "-pix_fmt", "yuv420p", "-c:v", "libx264", "-b:v", "4M", "-maxrate", "4M", "-bufsize",
            "1M",
        ],
    );
    let c = classify_path(&low).unwrap();
    assert!(c.accepted(), "{c:?}");
    assert!(
        c.notes()
            .iter()
            .any(|n| n.contains("a low bit rate (under 20 Mb/s): accepted")),
        "{:?}",
        c.notes()
    );
    assert!(main(&s(&["check", low.to_str().unwrap()])).unwrap());
    let low_out = d.join("cam2-low-003.mov");
    assert!(
        main(&s(&[
            low.to_str().unwrap(),
            "--out",
            low_out.to_str().unwrap()
        ]))
        .unwrap()
    );
    assert_eq!(framemd5(&low_out).unwrap().len(), 30);
    let fmt = read_sidecar(&low_out)["manifest_format"]
        .as_str()
        .unwrap()
        .to_owned();
    assert!(
        fmt.starts_with("ProRes 422 HQ 10-bit 4:2:2 (from 1920x1080p59.94 H.264 4:2:0 8-bit ")
            && fmt.contains(" Mb/s, transcoded"),
        "{fmt}"
    );
    // Two accepted files plus a refused one: exit 1 for the batch.
    assert!(
        !main(&s(&[
            "check",
            input.to_str().unwrap(),
            low.to_str().unwrap(),
            full.to_str().unwrap()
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

// ---- round 2: the audit's matrix (A8), aspect, rotation, VFR, footage mode --

fn v210(st: &mut serde_json::Map<String, Value>) {
    set(
        st,
        &[
            ("codec_name", json!("v210")),
            ("codec_tag_string", json!("v210")),
            ("profile", Value::Null),
            ("bit_rate", json!("2654208000")),
            ("bits_per_raw_sample", json!("10")),
            ("color_range", Value::Null),
            ("color_space", Value::Null),
            ("color_transfer", Value::Null),
            ("color_primaries", Value::Null),
        ],
    );
}

#[test]
fn untagged_v210_is_accepted_with_the_explicit_assumption_line() {
    let v = accepted(&canned(v210));
    assert_eq!(v.format, "1920x1080p59.94 v210 4:2:2 10-bit");
    let note = v
        .notes
        .iter()
        .find(|n| n.starts_with(UNTAGGED_NOTE))
        .expect("the assumption line");
    assert!(
        note.starts_with("colour untagged: assumed BT.709 limited range"),
        "{note}"
    );
    assert!(
        note.contains("range, colour primaries, transfer, colour matrix not tagged"),
        "{note}"
    );
    assert_eq!(Plan::for_codec("v210", ""), Plan::Transcode);
    // Tagged v210 (the synthetic clips): accepted, no assumption.
    let v = accepted(&canned(|st| {
        v210(st);
        set(
            st,
            &[
                ("color_range", json!("tv")),
                ("color_space", json!("bt709")),
                ("color_transfer", json!("bt709")),
                ("color_primaries", json!("bt709")),
            ],
        );
    }));
    assert!(
        v.notes.iter().all(|n| !n.starts_with(UNTAGGED_NOTE)),
        "{:?}",
        v.notes
    );
}

#[test]
fn the_audit_matrix_on_canned_probes() {
    // fullrange-v210.mov: v210, nclx range flag set.
    refused_with(
        &canned(|st| {
            v210(st);
            set(
                st,
                &[
                    ("color_range", json!("pc")),
                    ("color_space", json!("bt709")),
                    ("color_transfer", json!("bt709")),
                    ("color_primaries", json!("bt709")),
                ],
            );
        }),
        "full range (pc): set the camera's recording range to legal/video (64 to 940), not full/data",
    );
    // hdr-tags.mov: BT.709 primaries and transfer, bt2020nc matrix.
    let v = classify(&canned(|st| {
        v210(st);
        set(
            st,
            &[
                ("color_range", json!("tv")),
                ("color_space", json!("bt2020nc")),
                ("color_transfer", json!("bt709")),
                ("color_primaries", json!("bt709")),
            ],
        );
    }));
    assert_eq!(
        v.refusals,
        vec![
            "colour matrix bt2020nc (BT.2020): set the camera to Rec.709 SDR, not BT.2020"
                .to_owned()
        ]
    );
    // pq-v210.mov: bt2020 primaries, smpte2084 transfer, bt2020nc matrix.
    let v = classify(&canned(|st| {
        v210(st);
        set(
            st,
            &[
                ("color_range", json!("tv")),
                ("color_space", json!("bt2020nc")),
                ("color_transfer", json!("smpte2084")),
                ("color_primaries", json!("bt2020")),
            ],
        );
    }));
    assert_eq!(v.refusals.len(), 3, "{:?}", v.refusals);
    assert!(v.refusals[0].starts_with("colour primaries bt2020 (BT.2020)"));
    assert!(v.refusals[1].starts_with("transfer smpte2084 (PQ (HDR10))"));
    // interlaced.mov: 30000/1001, field order tb (tinterlace=interleave_top).
    let v = classify(&canned(|st| {
        set(
            st,
            &[
                ("r_frame_rate", json!("30000/1001")),
                ("avg_frame_rate", json!("30000/1001")),
                ("field_order", json!("tb")),
            ],
        );
    }));
    assert_eq!(v.refusals.len(), 2, "{:?}", v.refusals);
    assert!(
        v.refusals.iter().any(|r| r
            == "interlaced (field order tb): set the camera to 1080p59.94 progressive, not 1080i"),
        "{:?}",
        v.refusals
    );
    assert!(
        v.refusals
            .iter()
            .any(|r| r.starts_with("29.97 fps (30000/1001): set the camera to 59.94 fps")),
        "{:?}",
        v.refusals
    );
    assert!(v.format.starts_with("1920x1080i29.97"), "{}", v.format);
    // p2997.mov: progressive 29.97, never frame-doubled.
    let v = classify(&canned(|st| {
        set(
            st,
            &[
                ("r_frame_rate", json!("30000/1001")),
                ("avg_frame_rate", json!("30000/1001")),
            ],
        );
    }));
    assert_eq!(v.refusals.len(), 1, "{:?}", v.refusals);
    assert!(
        v.refusals[0].contains("set the camera to 59.94 fps"),
        "{:?}",
        v.refusals
    );
    // prores-hq.mov tagged, h264-420 and hevc-420 (any bit rate, D-051): accepted for ingest.
    accepted(&canned(|_| {}));
    accepted(&canned(|st| h264(st, "yuv420p", "High", 56)));
    accepted(&canned(|st| {
        h264(st, "yuv420p", "Main", 51);
        set(st, &[("codec_name", json!("hevc"))]);
    }));
}

#[test]
fn refuses_non_square_pixels_and_display_rotation() {
    refused_with(
        &canned(|st| set(st, &[("sample_aspect_ratio", json!("4:3"))])),
        "non-square pixels (sample aspect ratio 4:3): set the camera to 1920x1080 with square pixels, not an anamorphic or stretched mode",
    );
    for ok in ["1:1", "0:1", "N/A"] {
        accepted(&canned(|st| set(st, &[("sample_aspect_ratio", json!(ok))])));
    }
    // ffprobe's Display Matrix side data.
    refused_with(
        &canned(|st| {
            set(
                st,
                &[(
                    "side_data_list",
                    json!([{"side_data_type": "Display Matrix", "displaymatrix": "...", "rotation": -90}]),
                )],
            );
        }),
        "display rotation -90 degrees in the file: mount the camera upright and turn off auto-rotate and image flip",
    );
    // An older writer's rotate tag.
    refused_with(
        &canned(|st| set(st, &[("tags", json!({"rotate": "180"}))])),
        "display rotation 180 degrees",
    );
    // A matrix with no rotation (identity) is fine.
    accepted(&canned(|st| {
        set(
            st,
            &[(
                "side_data_list",
                json!([{"side_data_type": "Display Matrix", "rotation": 0}]),
            )],
        );
    }));
}

#[test]
fn refuses_variable_frame_rate_from_the_packet_timestamps() {
    // The rates agree but the timestamps do not: a 59.94 and a 29.97
    // segment concatenated.
    let mut p = canned(|_| {});
    p.pts_intervals = Some((1001.0 / 60_000.0, 2002.0 / 60_000.0));
    refused_with(
        &p,
        "variable frame rate (frame intervals from 16.683 ms to 33.367 ms in the file): set the camera to a fixed 59.94 fps recording, not variable frame rate",
    );
    // Regular, but not the declared 59.94.
    p.pts_intervals = Some((2002.0 / 60_000.0, 2002.0 / 60_000.0));
    refused_with(
        &p,
        "frame interval 33.367 ms does not match the declared 59.94 fps (16.683 ms)",
    );
    // Regular 59.94 to within a 90 kHz tick: accepted.
    p.pts_intervals = Some((1501.0 / 90_000.0, 1502.0 / 90_000.0));
    accepted(&p);
    // MXF reports no average rate: judged on r_frame_rate and the intervals.
    let v = accepted(&canned(|st| set(st, &[("avg_frame_rate", json!("0/0"))])));
    assert!(
        v.notes
            .iter()
            .any(|n| n.contains("average frame rate not reported by the container")),
        "{:?}",
        v.notes
    );
    refused_with(
        &canned(|st| {
            set(
                st,
                &[
                    ("r_frame_rate", json!("25/1")),
                    ("avg_frame_rate", json!("0/0")),
                ],
            )
        }),
        "25 fps (25/1): set the camera to 59.94 fps",
    );
}

/// A 59.94 file at track timescale `ts` with ffprobe's figures for 120
/// frames (measured with FFmpeg 9.0.2 on libx264 and prores_ks files
/// written with `-video_track_timescale`, review r1 F1).
fn at_timescale(ts: u64, avg: &str, duration: &str, ticks: (u64, u64)) -> MediaProbe {
    let mut p = canned(|st| {
        set(
            st,
            &[
                ("avg_frame_rate", json!(avg)),
                ("time_base", json!(format!("1/{ts}"))),
                ("duration", json!(duration)),
                ("nb_frames", json!("120")),
            ],
        )
    });
    p.pts_intervals = Some((ticks.0 as f64 / ts as f64, ticks.1 as f64 / ts as f64));
    p
}

#[test]
fn a_5994_file_at_a_timescale_that_rounds_its_average_is_not_variable_frame_rate() {
    // 3a0de28 refused all of these as "variable frame rate" (review r1 F1).
    for (ts, avg, dur, ticks) in [
        (90_000, "10800000/180181", "2.002011", (1501, 1502)),
        (30_000, "3600000/60061", "2.002033", (500, 501)),
        (600, "72000/1201", "2.001667", (10, 11)),
        (1_000, "120000/2003", "2.003000", (16, 17)),
    ] {
        let p = at_timescale(ts, avg, dur, ticks);
        let v = accepted(&p);
        assert!(
            v.notes.iter().any(|n| n
                .starts_with(&format!("average frame rate {avg} is 60000/1001 to "))
                && n.contains(&format!("time base 1/{ts}: timestamp rounding"))),
            "{ts}: {:?}",
            v.notes
        );
        // The footage directory takes only exact timing: ingest it.
        let f = classify_footage(&p);
        assert!(
            f.refusals.iter().any(|r| r.starts_with(&format!(
                "frame timing r_frame_rate 60000/1001 avg_frame_rate {avg} (internal files are exactly 60000/1001 on both): not the internal format; {RUN_INGEST}"
            ))),
            "{ts}: {:?}",
            f.refusals
        );
    }
    // 121 frames at 90 kHz with B-frames: half a tick.
    let mut p = at_timescale(90_000, "5445000/90841", "2.018689", (1501, 1502));
    p.video.as_mut().unwrap().nb_frames = Some(121);
    accepted(&p);
}

#[test]
fn an_average_further_off_than_rounding_or_irregular_intervals_stay_refused() {
    let vfr = "variable frame rate (r_frame_rate 60000/1001, avg_frame_rate";
    // Two ticks over 2 s at 90 kHz: not rounding.
    refused_with(
        &at_timescale(90_000, "10800000/180182", "2.002022", (1501, 1502)),
        vfr,
    );
    // No packet intervals to judge regularity on: the rates must agree.
    let mut p = at_timescale(90_000, "10800000/180181", "2.002011", (1501, 1502));
    p.pts_intervals = None;
    refused_with(&p, vfr);
    // No time base: no tick to judge the average by.
    let mut p = at_timescale(90_000, "10800000/180181", "2.002011", (1501, 1502));
    p.video.as_mut().unwrap().time_base.clear();
    refused_with(&p, vfr);
    // The average rounds, but the frames do not come regularly.
    refused_with(
        &at_timescale(90_000, "10800000/180181", "2.002011", (1001, 2002)),
        "variable frame rate (frame intervals from 11.122 ms to 22.244 ms in the file)",
    );
    // A coarse tick allows one tick of jitter, not two.
    refused_with(
        &at_timescale(600, "72000/1201", "2.001667", (9, 11)),
        "variable frame rate (frame intervals from 15.000 ms to 18.333 ms in the file)",
    );
    // 60.00 fps timing under a declared 59.94: the average is 180 ticks
    // off at 90 kHz, far past rounding (one interval alone is within 0.1 ms
    // of 16.683 ms, so the average is what catches it).
    refused_with(
        &at_timescale(90_000, "60/1", "2.000000", (1500, 1500)),
        "variable frame rate (r_frame_rate 60000/1001, avg_frame_rate 60/1)",
    );
    // 60.00 fps at a coarse tick: r_frame_rate decides.
    let mut p = at_timescale(600, "60/1", "2.000000", (10, 10));
    p.video.as_mut().unwrap().r_frame_rate = "60/1".into();
    refused_with(&p, "60 fps (60/1): set the camera to 59.94 fps");
    // Unchanged: an exact 60000 timescale file needs no note.
    let v = accepted(&at_timescale(
        60_000,
        "60000/1001",
        "2.002000",
        (1001, 1001),
    ));
    assert!(
        !v.notes.iter().any(|n| n.contains("timestamp rounding")),
        "{:?}",
        v.notes
    );
    assert!(
        classify_footage(&at_timescale(
            60_000,
            "60000/1001",
            "2.002000",
            (1001, 1001)
        ))
        .accepted()
    );
}

#[test]
fn the_footage_directory_takes_only_the_internal_format() {
    // What ingest and record-ndi write: accepted.
    let v = classify_footage(&canned(|_| {}));
    assert!(v.accepted(), "{:?}", v.refusals);
    // Tagged v210 (the synthetic clips, FileOutput's lossless codec): accepted.
    let v = classify_footage(&canned(|st| {
        v210(st);
        set(
            st,
            &[
                ("color_range", json!("tv")),
                ("color_space", json!("bt709")),
                ("color_transfer", json!("bt709")),
                ("color_primaries", json!("bt709")),
            ],
        );
    }));
    assert!(v.accepted(), "{:?}", v.refusals);
    // A camera file that `classify` accepts for ingest is refused here.
    let v = classify_footage(&canned(|st| h264(st, "yuv420p", "High", 100)));
    assert!(classify(&canned(|st| h264(st, "yuv420p", "High", 100))).accepted());
    assert!(
        v.refusals
            .iter()
            .any(|r| r == &format!("codec h264: not the internal format; {RUN_INGEST}")),
        "{:?}",
        v.refusals
    );
    assert!(
        v.refusals.iter().any(|r| r.starts_with(
            "pixel format yuv420p (internal is yuv422p10le): not the internal format"
        )),
        "{:?}",
        v.refusals
    );
    assert!(
        v.refusals
            .iter()
            .any(|r| r.contains("run `notele-tools ingest` on it"))
    );
    // Untagged v210 and ProRes: refused here (no assumptions in the footage set).
    let v = classify_footage(&canned(v210));
    assert_eq!(
        v.refusals,
        vec![format!(
            "colour tags range untagged, primaries untagged, transfer untagged, matrix untagged (internal files are tagged tv, bt709, bt709, bt709): not the internal format; {RUN_INGEST}"
        )]
    );
    assert!(
        v.notes.iter().all(|n| !n.starts_with(UNTAGGED_NOTE)),
        "{:?}",
        v.notes
    );
    let v = classify_footage(&canned(|st| {
        set(
            st,
            &[
                ("color_space", Value::Null),
                ("color_transfer", Value::Null),
                ("color_primaries", Value::Null),
            ],
        )
    }));
    assert_eq!(v.refusals.len(), 1, "{:?}", v.refusals);
    assert!(
        v.refusals[0]
            .starts_with("colour tags primaries untagged, transfer untagged, matrix untagged")
    );
    // Wrong tags, other profiles, unrecorded scan.
    assert!(
        classify_footage(&canned(|st| set(st, &[("color_range", json!("pc"))])))
            .refusals
            .len()
            >= 2
    );
    let v = classify_footage(&canned(|st| set(st, &[("profile", json!("LT"))])));
    assert!(
        v.refusals
            .iter()
            .any(|r| r.starts_with("ProRes profile \"LT\": not the internal format")),
        "{:?}",
        v.refusals
    );
    let v = classify_footage(&canned(|st| set(st, &[("field_order", Value::Null)])));
    assert_eq!(
        v.refusals,
        vec![format!(
            "field order \"\" (internal files record progressive): not the internal format; {RUN_INGEST}"
        )]
    );
    assert!(v.notes.iter().all(|n| !n.contains("assumed progressive")));
}

// ---- timecode (A14) ----------------------------------------------------------

fn tc(s: &str) -> SmpteTimecode {
    SmpteTimecode::parse(s).unwrap()
}

#[test]
fn drop_frame_arithmetic_at_the_minute_and_ten_minute_boundaries() {
    // Minute 1: frame numbers 0 to 3 are skipped.
    assert_eq!(tc("00:00:59;59").plus_frames(1).to_string(), "00:01:00;04");
    assert_eq!(
        tc("00:01:00;04").to_frame_count() - tc("00:00:59;59").to_frame_count(),
        1
    );
    // Minute 10: no skip.
    assert_eq!(tc("00:09:59;59").plus_frames(1).to_string(), "00:10:00;00");
    // Minute 11: skip again; minute 60 (an hour): no skip.
    assert_eq!(tc("00:10:59;59").plus_frames(1).to_string(), "00:11:00;04");
    assert_eq!(tc("00:59:59;59").plus_frames(1).to_string(), "01:00:00;00");
    // One real minute of 59.94 is 3596.4 frames: 3596 or 3597 frame numbers
    // between the same positions, 3600 nominal minus the 4 dropped.
    assert_eq!(tc("00:01:00;04").to_frame_count(), 3600);
    assert_eq!(tc("00:10:00;00").to_frame_count(), 36_000 - 4 * 9);
    assert_eq!(tc("01:00:00;00").to_frame_count(), 216_000 - 4 * 54);
    // Non-drop counts straight through.
    assert_eq!(tc("00:00:59:59").plus_frames(1).to_string(), "00:01:00:00");
    assert_eq!(tc("01:00:00:00").to_frame_count(), 216_000);
    // A day.
    assert_eq!(day_frames(true), 5_178_816);
    assert_eq!(day_frames(false), 5_184_000);
    assert_eq!(tc("23:59:59;59").plus_frames(1).to_string(), "00:00:00;00");
    // Every frame number of a day round-trips in both modes.
    for df in [true, false] {
        let mut prev = None;
        for n in (0..day_frames(df)).step_by(7) {
            let t = SmpteTimecode::from_frame_count(n, df);
            assert_eq!(t.to_frame_count(), n, "{t} (drop {df})");
            assert!(SmpteTimecode::parse(&t.to_string()).is_ok(), "{t}");
            if let Some(p) = prev {
                assert!(t.to_frame_count() > p, "{t} not after frame {p}");
            }
            prev = Some(n);
        }
    }
}

#[test]
fn timecode_parsing_refuses_malformed_and_dropped_numbers() {
    assert_eq!(
        tc("01:02:03;04"),
        SmpteTimecode {
            hours: 1,
            minutes: 2,
            seconds: 3,
            frames: 4,
            drop_frame: true
        }
    );
    assert!(!tc("01:02:03:04").drop_frame);
    assert!(tc("01:02:03,04").drop_frame);
    assert!(tc("01:02:03.04").drop_frame);
    for bad in [
        "1:02:03;04",
        "01:02:03;60",
        "24:00:00;00",
        "01:60:00:00",
        "01:02:03",
        "01:02:03;4",
        "01-02-03-04",
        "aa:bb:cc;dd",
        "",
    ] {
        assert!(SmpteTimecode::parse(bad).is_err(), "{bad:?}");
    }
    // Dropped frame numbers do not exist in drop-frame.
    let e = SmpteTimecode::parse("00:01:00;02").unwrap_err();
    assert!(e.contains("drop-frame skips frame numbers 00 to 03"), "{e}");
    assert!(SmpteTimecode::parse("00:10:00;02").is_ok());
    assert!(SmpteTimecode::parse("00:01:00:02").is_ok());
    assert!(SmpteTimecode::parse("00:01:00;04").is_ok());
}

#[test]
fn frame_of_a_timecode_refuses_outside_and_other_mode() {
    let start = tc("00:59:59;50");
    assert_eq!(frame_of(start, 100, tc("00:59:59;50")).unwrap(), 0);
    assert_eq!(frame_of(start, 100, tc("01:00:00;00")).unwrap(), 10);
    assert_eq!(frame_of(start, 100, tc("01:00:01;29")).unwrap(), 99);
    let e = frame_of(start, 100, tc("01:00:01;30")).unwrap_err();
    assert!(
        e.contains("is frame 100 of the clip, which holds 100 frames (00:59:59;50 to 01:00:01;29)"),
        "{e}"
    );
    let e = frame_of(start, 100, tc("00:59:59;49")).unwrap_err();
    assert!(
        e.contains("1 frame(s) before the clip's first frame"),
        "{e}"
    );
    let e = frame_of(start, 100, tc("01:00:00:00")).unwrap_err();
    assert!(
        e.contains("is non-drop (:) but the clip's timecode is drop-frame (;)")
            && e.contains("write it as 01:00:00;00"),
        "{e}"
    );
    // Across a drop minute the clip frame counts real frames, not numbers.
    let start = tc("00:58:59;50");
    assert_eq!(frame_of(start, 100, tc("00:59:00;04")).unwrap(), 10);
    assert_eq!(frame_of(start, 100, tc("00:59:00;05")).unwrap(), 11);
}

/// FFmpeg's own drop-frame counting as the oracle: `mpeg2video -g 1` writes
/// a GOP header with the timecode of every frame (`av_timecode_*`), and
/// ffprobe reports each GOP header's timecode as "GOP timecode" side data
/// on the frame output just before it (the decoder's one-frame delay; the
/// last frame carries none). So `reported[k - 1]` is frame k's timecode.
#[test]
fn drop_frame_timecodes_agree_with_ffmpegs_over_a_drop_and_a_non_drop_minute() {
    if !tools_or_not_run() {
        return;
    }
    let d = scratch("tc-oracle");
    let start = "00:09:59;50";
    let frames = 3620usize; // minute 10 (no drop) at frame 10, minute 11 (drop) at frame 3610
    let mpg = d.join("oracle.mpg");
    let st = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=64x64:rate=60000/1001",
        ])
        .args([
            "-frames:v",
            &frames.to_string(),
            "-c:v",
            "mpeg2video",
            "-g",
            "1",
            "-timecode",
            start,
            "-b:v",
            "2M",
        ])
        .arg(&mpg)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    let out = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-select_streams",
            "v:0",
            "-show_frames",
            "-show_entries",
            "frame=side_data_list",
            "-of",
            "json",
        ])
        .arg(&mpg)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success());
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    let reported: Vec<Option<String>> = v["frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| {
            f["side_data_list"].as_array().and_then(|l| {
                l.iter()
                    .find(|sd| sd["side_data_type"] == "GOP timecode")
                    .and_then(|sd| sd["timecode"].as_str().map(str::to_owned))
            })
        })
        .collect();
    assert_eq!(reported.len(), frames);
    assert!(
        reported[frames - 1].is_none(),
        "the last frame has no following GOP header"
    );
    let start = tc(start);
    let mut checked = 0;
    for k in 1..frames {
        let want = start.plus_frames(k as u64).to_string();
        let got = reported[k - 1].as_deref().unwrap_or("none");
        assert_eq!(got, want, "frame {k}");
        assert_eq!(frame_of(start, frames as u64, tc(got)).unwrap(), k as u64);
        checked += 1;
    }
    assert_eq!(checked, frames - 1);
    // The boundaries, spelled out.
    // Frame 10 is 00:10:00;00 (minute 10: no numbers skipped); minute 10
    // then holds 3600 frame numbers, so frame 3610 is 00:11:00;04 (numbers
    // 00 to 03 skipped) and frame 3609 is 00:10:59;59.
    assert_eq!(reported[9].as_deref(), Some("00:10:00;00"));
    assert_eq!(reported[3610 - 1].as_deref(), Some("00:11:00;04"));
    assert_eq!(reported[3609 - 1].as_deref(), Some("00:10:59;59"));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn ingest_records_the_source_timecode_and_frame_maps_a_timecode_to_a_clip_frame() {
    if !tools_or_not_run() {
        return;
    }
    let d = scratch("tc-ingest");
    let input = d.join("camera-tc.mov");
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
            "-timecode",
            "01:00:00;00",
        ],
    );
    let out = d.join("cam1-wide-001.mov");
    assert!(
        main(&s(&[
            input.to_str().unwrap(),
            "--out",
            out.to_str().unwrap()
        ]))
        .unwrap()
    );
    let side = read_sidecar(&out);
    assert_eq!(side["source_timecode"]["start"], "01:00:00;00");
    assert_eq!(side["source_timecode"]["drop_frame"], true);
    assert_eq!(
        side["manifest_shot_note"],
        "source TC 01:00:00;00 (drop-frame), frames count from 0 at it"
    );
    // Provenance (A7 b).
    assert_eq!(
        side["input"]["sha256"].as_str().unwrap(),
        sha256(&input).unwrap()
    );
    assert_eq!(side["tool_commit"], TOOL_COMMIT);
    assert!(!TOOL_COMMIT.is_empty());
    assert_eq!(side["plan"], "remux");
    let fmt = side["manifest_format"].as_str().unwrap();
    assert!(fmt.starts_with("ProRes 422 HQ 10-bit 4:2:2 (from 1920x1080p59.94 ProRes 422 HQ 4:2:2 10-bit, remuxed without re-encoding; source sha256 "), "{fmt}");
    assert!(fmt.contains(&format!("; ingest {TOOL_COMMIT})")), "{fmt}");
    // frame: inside, past the end, before the start, other mode, malformed.
    let o = out.to_str().unwrap();
    assert!(main(&s(&["frame", o, "01:00:00;00"])).unwrap());
    assert!(main(&s(&["frame", o, "01:00:00;07"])).unwrap());
    assert!(!main(&s(&["frame", o, "01:00:00;08"])).unwrap());
    assert!(!main(&s(&["frame", o, "00:59:59;59"])).unwrap());
    assert!(!main(&s(&["frame", o, "01:00:00:03"])).unwrap());
    assert!(main(&s(&["frame", o, "01:00:00;3"])).is_err());
    assert!(
        main(&s(&[
            "frame",
            d.join("nothing.mov").to_str().unwrap(),
            "01:00:00;00"
        ]))
        .is_err()
    );
    // A source without timecode: recorded as none; frame says so (exit 1).
    let plain = d.join("camera-plain.mov");
    lavfi(
        &plain,
        4,
        HD5994,
        &[
            "-pix_fmt",
            "yuv422p10le",
            "-c:v",
            "prores_ks",
            "-profile:v",
            "3",
        ],
    );
    let out2 = d.join("cam1-wide-002.mov");
    assert!(
        main(&s(&[
            plain.to_str().unwrap(),
            "--out",
            out2.to_str().unwrap()
        ]))
        .unwrap()
    );
    let side = read_sidecar(&out2);
    assert!(side["source_timecode"].is_null());
    assert_eq!(side["manifest_shot_note"], "source TC none");
    assert!(!main(&s(&["frame", out2.to_str().unwrap(), "01:00:00;00"])).unwrap());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn an_8_bit_420_source_stays_described_as_such_in_the_manifest_row() {
    if !tools_or_not_run() || !has_encoder("libx264") {
        return;
    }
    let d = scratch("provenance");
    let input = d.join("camera.mp4");
    lavfi(
        &input,
        4,
        HD5994,
        &["-pix_fmt", "yuv420p", "-c:v", "libx264", "-qp", "1"],
    );
    let out = d.join("cam1-wide-001.mov");
    assert!(
        main(&s(&[
            input.to_str().unwrap(),
            "--out",
            out.to_str().unwrap()
        ]))
        .unwrap()
    );
    let side = read_sidecar(&out);
    let fmt = side["manifest_format"].as_str().unwrap();
    assert!(
        fmt.starts_with("ProRes 422 HQ 10-bit 4:2:2 (from 1920x1080p59.94 H.264 4:2:0 8-bit "),
        "{fmt}"
    );
    assert!(fmt.contains("Mb/s, transcoded; source sha256 "), "{fmt}");
    assert!(fmt.contains(&sha256(&input).unwrap()), "{fmt}");
    assert!(
        side["input"]["format"]
            .as_str()
            .unwrap()
            .contains("H.264 4:2:0 8-bit")
    );
    assert_eq!(side["plan"], "transcode");
    // The ingested file passes the footage judgement; the source does not.
    assert!(main(&s(&["check", "--footage", out.to_str().unwrap()])).unwrap());
    assert!(!main(&s(&["check", "--footage", input.to_str().unwrap()])).unwrap());
    assert!(main(&s(&["check", input.to_str().unwrap()])).unwrap());
    let c = classify_footage_path(&input).unwrap();
    let Classification::Refuse { reasons, .. } = c else {
        panic!("accepted")
    };
    assert!(
        reasons
            .iter()
            .any(|r| r
                .contains("codec h264: not the internal format; run `notele-tools ingest` on it")),
        "{reasons:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// The audit's v210 fixtures rebuilt the same way: a v210 QuickTime with
/// an `nclx` colour atom (the synthetic generator's writer), then the atom
/// patched in place: range flag set (fullrange-v210), PQ/BT.2020 values
/// (pq-v210), a bt2020nc matrix (hdr-tags), or the atom renamed away
/// (untagged-v210). Judged from what ffprobe reports, through the public
/// `classify_path` and `classify_footage_path`.
#[test]
fn patched_v210_fixtures_are_judged_as_the_audit_matrix_says() {
    if !tools_or_not_run() {
        return;
    }
    use crate::synth::mov::MovWriter;
    let d = scratch("v210-matrix");
    let tagged = d.join("tagged-v210.mov");
    {
        let mut w = MovWriter::create(&tagged, 1920, 1080).unwrap();
        let frame = vec![0u8; 1920 / 6 * 16 * 1080];
        w.write_frame(&frame).unwrap();
        w.write_frame(&frame).unwrap();
        w.finish().unwrap();
    }
    let bytes = std::fs::read(&tagged).unwrap();
    let at = bytes
        .windows(8)
        .position(|w| w == b"colrnclx")
        .expect("the writer's nclx atom");
    let patched = |name: &str, f: &dyn Fn(&mut Vec<u8>)| -> PathBuf {
        let mut b = bytes.clone();
        f(&mut b);
        let p = d.join(name);
        std::fs::write(&p, &b).unwrap();
        p
    };
    // colr nclx: primaries(2) transfer(2) matrix(2) full_range_flag(1).
    let fullrange = patched("fullrange-v210.mov", &|b| b[at + 14] = 0x80);
    let pq = patched("pq-v210.mov", &|b| {
        b[at + 8..at + 14].copy_from_slice(&[0, 9, 0, 16, 0, 9])
    });
    let hdr = patched("hdr-tags-v210.mov", &|b| {
        b[at + 8..at + 14].copy_from_slice(&[0, 1, 0, 1, 0, 9])
    });
    let untagged = patched("untagged-v210.mov", &|b| {
        b[at..at + 4].copy_from_slice(b"free")
    });

    let Classification::Accept {
        format,
        notes,
        plan,
        probe,
    } = classify_path(&tagged).unwrap()
    else {
        panic!("tagged v210 refused")
    };
    assert_eq!(format, "1920x1080p59.94 v210 4:2:2 10-bit");
    assert!(
        notes.iter().all(|n| !n.starts_with(UNTAGGED_NOTE)),
        "{notes:?}"
    );
    assert_eq!(plan, Plan::Transcode);
    assert_eq!(probe.video.as_ref().unwrap().color_range, "tv");
    assert!(classify_footage_path(&tagged).unwrap().accepted());

    let Classification::Refuse { reasons, .. } = classify_path(&fullrange).unwrap() else {
        panic!("fullrange accepted")
    };
    assert_eq!(reasons, vec!["full range (pc): set the camera's recording range to legal/video (64 to 940), not full/data".to_owned()]);
    let Classification::Refuse { reasons, .. } = classify_path(&pq).unwrap() else {
        panic!("pq accepted")
    };
    assert!(
        reasons
            .iter()
            .any(|r| r.starts_with("colour primaries bt2020 (BT.2020)")),
        "{reasons:?}"
    );
    assert!(
        reasons
            .iter()
            .any(|r| r.starts_with("transfer smpte2084 (PQ (HDR10))")),
        "{reasons:?}"
    );
    assert!(
        reasons
            .iter()
            .any(|r| r.starts_with("colour matrix bt2020nc (BT.2020)")),
        "{reasons:?}"
    );
    let Classification::Refuse { reasons, .. } = classify_path(&hdr).unwrap() else {
        panic!("hdr-tags accepted")
    };
    assert_eq!(
        reasons,
        vec![
            "colour matrix bt2020nc (BT.2020): set the camera to Rec.709 SDR, not BT.2020"
                .to_owned()
        ]
    );
    let Classification::Accept { notes, .. } = classify_path(&untagged).unwrap() else {
        panic!("untagged v210 refused")
    };
    assert!(
        notes
            .iter()
            .any(|n| n.starts_with("colour untagged: assumed BT.709 limited range")),
        "{notes:?}"
    );
    // In the footage directory every one of the four is refused; the
    // untagged one with "run ingest".
    for (p, needle) in [
        (&fullrange, "colour tags range pc"),
        (&pq, "colour primaries bt2020"),
        (&hdr, "colour matrix bt2020nc"),
        (
            &untagged,
            "colour tags range untagged, primaries untagged, transfer untagged, matrix untagged",
        ),
    ] {
        let Classification::Refuse { reasons, .. } = classify_footage_path(p).unwrap() else {
            panic!("{} accepted as footage", p.display())
        };
        assert!(
            reasons.iter().any(|r| r.contains(needle)),
            "{}: {reasons:?}",
            p.display()
        );
    }
    let Classification::Refuse { reasons, .. } = classify_footage_path(&untagged).unwrap() else {
        panic!()
    };
    assert!(
        reasons.iter().any(|r| r.ends_with(RUN_INGEST)),
        "{reasons:?}"
    );
    // The untagged v210 ingests to tagged ProRes 422 HQ, which the footage judgement takes.
    let out = d.join("cam1-wide-001.mov");
    assert!(
        main(&s(&[
            untagged.to_str().unwrap(),
            "--out",
            out.to_str().unwrap()
        ]))
        .unwrap()
    );
    assert!(classify_footage_path(&out).unwrap().accepted());
    let side = read_sidecar(&out);
    assert_eq!(side["frames"], 2);
    assert!(side["manifest_format"].as_str().unwrap().starts_with(
        "ProRes 422 HQ 10-bit 4:2:2 (from 1920x1080p59.94 v210 4:2:2 10-bit, transcoded;"
    ));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn rotated_anamorphic_and_variable_rate_files_are_refused_end_to_end() {
    if !tools_or_not_run() {
        return;
    }
    let d = scratch("more-refusals");
    let base = d.join("base.mov");
    lavfi(
        &base,
        4,
        HD5994,
        &[
            "-pix_fmt",
            "yuv422p10le",
            "-c:v",
            "prores_ks",
            "-profile:v",
            "3",
        ],
    );
    // Display rotation: the matrix a camera writes when held sideways.
    let rot = d.join("rotated.mov");
    let st = Command::new("ffmpeg")
        .args([
            "-v",
            "error",
            "-nostdin",
            "-y",
            "-display_rotation",
            "90",
            "-i",
        ])
        .arg(&base)
        .args(["-map", "0:v:0", "-c", "copy"])
        .arg(&rot)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    let Classification::Refuse { reasons, .. } = classify_path(&rot).unwrap() else {
        panic!("rotated accepted")
    };
    assert_eq!(reasons, vec!["display rotation 90 degrees in the file: mount the camera upright and turn off auto-rotate and image flip".to_owned()]);
    // Non-square pixels.
    let sar = d.join("sar.mov");
    lavfi(
        &sar,
        4,
        HD5994,
        &[
            "-vf",
            "setsar=4/3",
            "-pix_fmt",
            "yuv422p10le",
            "-c:v",
            "prores_ks",
            "-profile:v",
            "3",
        ],
    );
    let Classification::Refuse { reasons, .. } = classify_path(&sar).unwrap() else {
        panic!("sar accepted")
    };
    assert!(
        reasons
            .iter()
            .any(|r| r.starts_with("non-square pixels (sample aspect ratio 4:3)")),
        "{reasons:?}"
    );
    // Variable frame rate: a 59.94 and a 29.97 segment joined (concat demuxer).
    let b = d.join("b.mov");
    lavfi(
        &b,
        4,
        "size=1920x1080:rate=30000/1001",
        &[
            "-pix_fmt",
            "yuv422p10le",
            "-c:v",
            "prores_ks",
            "-profile:v",
            "3",
        ],
    );
    let list = d.join("list.txt");
    std::fs::write(
        &list,
        format!("file '{}'\nfile '{}'\n", base.display(), b.display()),
    )
    .unwrap();
    let vfr = d.join("vfr.mov");
    let st = Command::new("ffmpeg")
        .args([
            "-v", "error", "-nostdin", "-y", "-f", "concat", "-safe", "0", "-i",
        ])
        .arg(&list)
        .args(["-c", "copy", "-fps_mode", "passthrough"])
        .arg(&vfr)
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(st.success());
    let Classification::Refuse { reasons, probe, .. } = classify_path(&vfr).unwrap() else {
        panic!("vfr accepted")
    };
    assert!(
        reasons.iter().any(|r| r.starts_with("variable frame rate")),
        "{reasons:?}"
    );
    let (lo, hi) = probe.unwrap().pts_intervals.unwrap();
    assert!(hi - lo > 0.001, "intervals {lo} {hi}");
    // The 29.97 segment alone: refused on its rate, never frame-doubled.
    let Classification::Refuse { reasons, .. } = classify_path(&b).unwrap() else {
        panic!("29.97 accepted")
    };
    assert!(
        reasons
            .iter()
            .any(|r| r.starts_with("29.97 fps (30000/1001): set the camera to 59.94 fps")),
        "{reasons:?}"
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// Review r1 F1 end to end: FFmpeg-written 59.94 files whose track
/// timescale cannot hold 1001/60000 s (90 kHz, 30 kHz) pass `ingest
/// check`, and `ingest` writes them with exactly 60000/1001 on
/// both rates and every frame 1001 ticks of 1/60000 apart: a ProRes remux
/// decodes bit-identically, and T-FILEIO passes inside `ingest`. On 3a0de28
/// every one was refused as "variable frame rate".
#[test]
fn files_at_90k_and_30k_timescales_are_accepted_and_ingested_at_exactly_5994() {
    if !tools_or_not_run() {
        return;
    }
    let x264 = has_encoder("libx264");
    if !x264 {
        assert!(
            std::env::var_os("NOTELE_REQUIRE_FFMPEG").is_none(),
            "ffmpeg has no libx264 encoder: the H.264 timescale cases need it"
        );
        eprintln!("NOT RUN (H.264 cases): ffmpeg has no libx264 encoder");
    }
    let d = scratch("timescale");
    // 15 frames: enough for a rounded track duration (each fixture asserts
    // its average really is off 60000/1001). QuickTime's 600 is left to the
    // canned probes: on 15 frames ffprobe guesses its r_frame_rate as 60/1.
    const FRAMES: u32 = 15;
    let prores = [
        "-pix_fmt",
        "yuv422p10le",
        "-c:v",
        "prores_ks",
        "-profile:v",
        "3",
        "-vendor",
        "apl0",
    ];
    // libx264 defaults: B-frames and an edit list, as a camera MP4 has.
    let h264 = ["-pix_fmt", "yuv420p", "-c:v", "libx264", "-qp", "1"];
    let mut cases: Vec<(String, Vec<&str>, &str)> = Vec::new();
    for ts in ["90000", "30000"] {
        cases.push((format!("prores-{ts}.mov"), prores.to_vec(), ts));
    }
    if x264 {
        for ts in ["90000", "30000"] {
            cases.push((format!("h264-{ts}.mp4"), h264.to_vec(), ts));
        }
    }
    let exact = |path: &Path| {
        let p = ff::ffprobe(path).unwrap();
        assert_eq!(
            (p.r_frame_rate.as_str(), p.avg_frame_rate.as_str()),
            ("60000/1001", "60000/1001"),
            "{}",
            path.display()
        );
        let (lo, hi) = probe::pts_intervals(path).unwrap().unwrap();
        let period = 1001.0 / 60_000.0;
        assert!(
            (lo - period).abs() < 2e-6 && (hi - period).abs() < 2e-6,
            "{}: intervals {lo} {hi}",
            path.display()
        );
    };
    for (name, codec, ts) in &cases {
        let input = d.join(name);
        let mut args = codec.clone();
        args.extend(["-video_track_timescale", ts]);
        lavfi(&input, FRAMES, HD5994, &args);
        // The fixture really is a tick off: ffprobe's average is not
        // 60000/1001 (what 3a0de28 refused).
        let src = probe::probe(&input).unwrap();
        let v = src.video.as_ref().unwrap();
        assert_eq!(v.r_frame_rate, "60000/1001", "{name}");
        assert_ne!(
            v.avg_frame_rate, "60000/1001",
            "{name}: fixture not off a tick"
        );
        assert_eq!(v.time_base, format!("1/{ts}"), "{name}");
        let verdict = classify(&src);
        assert!(verdict.accepted(), "{name}: {:?}", verdict.refusals);
        assert!(
            verdict
                .notes
                .iter()
                .any(|n| n.contains("timestamp rounding")),
            "{name}: {:?}",
            verdict.notes
        );
        assert!(
            main(&s(&["check", input.to_str().unwrap()])).unwrap(),
            "{name}"
        );
        // Not internal timing: the footage directory refuses it.
        assert!(
            !main(&s(&["check", "--footage", input.to_str().unwrap()])).unwrap(),
            "{name}"
        );

        let out = d.join(format!("ts-{}.mov", name.replace('.', "-")));
        assert!(
            main(&s(&[
                input.to_str().unwrap(),
                "--out",
                out.to_str().unwrap()
            ]))
            .unwrap(),
            "{name}: ingest refused"
        );
        exact(&out);
        let p = ff::ffprobe(&out).unwrap();
        let problems = ff::probe_problems_for(&p, "prores", u64::from(FRAMES), 1920, 1080);
        assert!(problems.is_empty(), "{name}: {problems:?}");
        let side = read_sidecar(&out);
        assert_eq!(side["frames"], FRAMES, "{name}");
        if name.starts_with("prores") {
            assert_eq!(side["plan"], "remux", "{name}");
            assert_eq!(side["checks"]["remux_bit_identical"], true, "{name}");
            assert_eq!(framemd5(&input).unwrap(), framemd5(&out).unwrap(), "{name}");
        } else {
            assert_eq!(side["plan"], "transcode", "{name}");
            assert_eq!(framemd5(&out).unwrap().len(), FRAMES as usize, "{name}");
        }
        assert!(
            side["command"].as_str().unwrap().contains(RETIME_BSF),
            "{name}"
        );
        // The ingested file is what the footage directory takes.
        assert!(
            main(&s(&["check", "--footage", out.to_str().unwrap()])).unwrap(),
            "{name}"
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}
