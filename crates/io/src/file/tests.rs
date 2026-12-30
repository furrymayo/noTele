//! Tests of the file backend (card M2-06; docs/ACCEPTANCE.md T-FILEIO).
//!
//! The GStreamer tests need the plugins of `scripts/bootstrap.sh` (they run
//! only with `--features file`). The D-012 end-of-stream regression test
//! also needs the FFmpeg CLI: without it the test prints NOT RUN, and with
//! `NOTELE_REQUIRE_FFMPEG=1` (set by `scripts/ci-local.sh --require-ffmpeg`,
//! as on CI) a missing FFmpeg fails it.

use super::*;
use crate::{FrameBuf, FrameBufMut, IoError, SignalStatus, VideoInput, VideoOutput};
use notele_core::video::{AncPacket, PixelLayout};
use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

const T: Duration = Duration::from_secs(60);

/// A scratch directory under the target dir, unique per test.
fn scratch(name: &str) -> PathBuf {
    let base = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join(format!("notele-io-file-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_frames(path: &std::path::Path, codec: FileCodec, n: u64) -> FileOutputSummary {
    let mut out = FileOutput::create(path, codec).unwrap();
    assert_eq!(out.format(), FORMAT);
    assert!(!out.timing().real_time);
    let mut buf = vec![0u8; FRAME_BYTES];
    for i in 0..n {
        let tick = out.wait_tick(T).unwrap();
        assert_eq!(tick.index, i);
        fill_test_frame(i, &mut buf);
        let r = out
            .present(
                FrameBuf {
                    layout: PixelLayout::Planar16,
                    video: &buf,
                    audio: &[],
                    anc: &[],
                },
                T,
            )
            .unwrap();
        assert_eq!(r.tick.index, i);
        assert_eq!(r.tick.at.0, frame_pts_ns(i, FORMAT.rate));
    }
    out.finish(T).unwrap()
}

/// Reads every frame; returns them (or calls `each` and keeps none).
fn read_all(input: &mut FileInput, mut each: impl FnMut(u64, &[u8])) -> Result<u64, IoError> {
    let mut buf = vec![0u8; FRAME_BYTES];
    let mut audio = Vec::new();
    let mut anc = crate::AncBuf::default();
    loop {
        let r = input.capture(
            FrameBufMut {
                layout: PixelLayout::Planar16,
                video: &mut buf,
                audio: &mut audio,
                anc: &mut anc,
            },
            T,
        );
        match r {
            Ok(info) => {
                assert_eq!(info.signal, SignalStatus::Valid);
                assert_eq!(info.audio_samples, 0);
                each(info.device_sequence, &buf);
            }
            Err(IoError::EndOfStream) => return Ok(input.frames_delivered()),
            Err(e) => return Err(e),
        }
    }
}

// --- Pure helpers ---------------------------------------------------------

#[test]
fn timestamps_are_exact_and_invert() {
    let r = FORMAT.rate;
    assert_eq!(frame_pts_ns(0, r), 0);
    assert_eq!(frame_pts_ns(1, r), 16_683_333);
    assert_eq!(frame_pts_ns(3, r), 50_050_000);
    assert_eq!(frame_pts_ns(60_000, r), 1_001_000_000_000);
    for n in (0..200_000u64).step_by(7) {
        assert_eq!(frame_index_at(frame_pts_ns(n, r), r), n);
        // Half a frame either way still names the same frame.
        let p = frame_pts_ns(n, r);
        assert_eq!(frame_index_at(p + 8_000_000, r), n);
        if n > 0 {
            assert_eq!(frame_index_at(p - 8_000_000, r), n);
        }
    }
    // A 600-frame QuickTime duration (600 x 1001 / 60000 s) is 600 frames.
    assert_eq!(frame_index_at(10_010_000_000, r), 600);
}

#[test]
fn frame_size_is_the_planar16_size() {
    assert_eq!(FRAME_BYTES, 1920 * 1080 * 2 * 2);
}

#[test]
fn test_frames_are_legal_and_distinct() {
    let mut a = vec![0u8; FRAME_BYTES];
    let mut b = vec![0u8; FRAME_BYTES];
    fill_test_frame(0, &mut a);
    fill_test_frame(1, &mut b);
    assert_ne!(a, b);
    let y_bytes = 1920 * 1080 * 2;
    for (k, s) in a.as_chunks::<2>().0.iter().enumerate() {
        let v = u16::from_le_bytes([s[0], s[1]]);
        let hi = if k * 2 < y_bytes { 940 } else { 960 };
        assert!((64..=hi).contains(&v), "sample {k} = {v}");
    }
}

fn house() -> StreamFormat {
    StreamFormat {
        pixel_format: "I422_10LE".into(),
        width: 1920,
        height: 1080,
        fps_num: 60000,
        fps_den: 1001,
        progressive: true,
        bit_depth: 10,
        is_yuv: true,
        chroma_sub: (1, 0),
        colorimetry: "bt709".into(),
        limited_range: true,
        bt709_matrix: true,
        bt709_transfer: true,
        bt709_primaries: true,
    }
}

#[test]
fn house_format_passes_and_every_difference_is_named() {
    assert!(house().problems().is_empty());
    assert!(house().refusal("x").is_none());

    let mut f = house();
    f.width = 1280;
    f.height = 720;
    f.fps_num = 50;
    f.fps_den = 1;
    match f.refusal("x") {
        Some(IoError::UnsupportedFormat(v)) => {
            assert_eq!((v.raster.width, v.raster.height), (1280, 720));
            assert_eq!((v.rate.num, v.rate.den), (50, 1));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(f.problems().len(), 2);

    // 120000/2002 is the same rate.
    let mut f = house();
    f.fps_num = 120_000;
    f.fps_den = 2002;
    assert!(f.problems().is_empty());

    let mut f = house();
    f.bit_depth = 8;
    f.pixel_format = "UYVY".into();
    assert!(matches!(f.refusal("x"), Some(IoError::UnsupportedFormat(v)) if v.bit_depth == 8));

    for (what, f) in [
        ("interlaced", {
            let mut f = house();
            f.progressive = false;
            f
        }),
        ("4:2:2", {
            let mut f = house();
            f.chroma_sub = (1, 1);
            f
        }),
        ("full range", {
            let mut f = house();
            f.limited_range = false;
            f
        }),
        ("BT.709", {
            let mut f = house();
            f.bt709_primaries = false;
            f
        }),
    ] {
        match f.refusal("clip.mov") {
            Some(IoError::Device(m)) => {
                assert!(m.contains(what), "{what}: {m}");
                assert!(m.contains("clip.mov"), "{m}");
            }
            other => panic!("{what}: {other:?}"),
        }
    }
}

// --- GStreamer ------------------------------------------------------------

#[test]
fn required_elements_are_installed() {
    let missing = missing_elements().unwrap();
    assert!(
        missing.is_empty(),
        "missing GStreamer elements {missing:?} ({}): see scripts/bootstrap.sh tier 2",
        gstreamer_version().unwrap()
    );
}

/// v210 is lossless: what goes in comes out, frame for frame, and the
/// stream ends after exactly the frames written.
#[test]
fn v210_round_trip_is_bit_exact() {
    let d = scratch("v210");
    let path = d.join("rt.mov");
    let s = write_frames(&path, FileCodec::V210, 7);
    assert_eq!(
        (s.frames_presented, s.frames_muxed, s.frames_in_file),
        (7, 7, 7)
    );
    // The colour atom states BT.709 and limited range (nclx, flag 0).
    let bytes = std::fs::read(&path).unwrap();
    let colr = bytes.windows(4).rposition(|w| w == b"colr").unwrap();
    assert_eq!(
        &bytes[colr - 4..colr + 15],
        b"\0\0\0\x13colrnclx\0\x01\0\x01\0\x01\0"
    );
    let mut input = FileInput::open(&path).unwrap();
    assert_eq!(input.format(), FORMAT);
    assert_eq!(input.audio_format(), None);
    let info = input.info().clone();
    assert_eq!(info.decoded.pixel_format, "v210", "{info:?}");
    assert_eq!(info.decoder, "none (raw video)", "{info:?}");
    assert_eq!(info.expected_frames, Some(7));
    assert!(info.decoded.problems().is_empty());
    let mut want = vec![0u8; FRAME_BYTES];
    let n = read_all(&mut input, |i, got| {
        fill_test_frame(i, &mut want);
        assert!(got == want.as_slice(), "frame {i} differs");
    })
    .unwrap();
    assert_eq!(n, 7);
    // After the end, the input stays at the end.
    let mut buf = vec![0u8; FRAME_BYTES];
    let r = input.capture(
        FrameBufMut {
            layout: PixelLayout::Planar16,
            video: &mut buf,
            audio: &mut Vec::new(),
            anc: &mut crate::AncBuf::default(),
        },
        T,
    );
    assert_eq!(r, Err(IoError::EndOfStream));
    let _ = std::fs::remove_dir_all(&d);
}

/// The end-of-stream count on a GStreamer-written ProRes file (both ends
/// GStreamer, as in the spike's run E, D-012), and the decode is
/// deterministic.
#[test]
fn prores_round_trip_delivers_every_frame() {
    let d = scratch("prores");
    let path = d.join("rt.mov");
    let s = write_frames(&path, FileCodec::ProresHq, 31);
    assert_eq!(
        (s.frames_presented, s.frames_muxed, s.frames_in_file),
        (31, 31, 31)
    );
    let mut first: Vec<Vec<u8>> = Vec::new();
    let mut input = FileInput::open(&path).unwrap();
    assert!(
        input.info().decoder.starts_with("avdec_"),
        "{:?}",
        input.info()
    );
    let mut want = vec![0u8; FRAME_BYTES];
    let n = read_all(&mut input, |i, got| {
        // Lossy, but close: mean absolute error per sample, in codes.
        fill_test_frame(i, &mut want);
        let (mut sum, mut cnt) = (0u64, 0u64);
        for (a, b) in got
            .as_chunks::<2>()
            .0
            .iter()
            .zip(want.as_chunks::<2>().0.iter())
            .step_by(97)
        {
            let (a, b) = (
                i32::from(u16::from_le_bytes([a[0], a[1]])),
                i32::from(u16::from_le_bytes([b[0], b[1]])),
            );
            sum += u64::from((a - b).unsigned_abs());
            cnt += 1;
        }
        assert!(sum / cnt < 40, "frame {i}: mean error {}", sum / cnt);
        first.push(got.to_vec());
    })
    .unwrap();
    assert_eq!(n, 31);
    let mut again = FileInput::open(&path).unwrap();
    read_all(&mut again, |i, got| {
        assert!(got == first[i as usize].as_slice(), "decode {i} differs");
    })
    .unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

/// The input trace (D-069 b) on both codecs: every stage the file
/// pipeline has records each frame once, the demuxer's records come from
/// the thread that reads, the converter's from another (the multiqueue's),
/// and every capture is one `pull` on the calling thread, the end of the
/// stream included. The header names the element each probe sits on.
#[test]
fn traced_file_input_records_every_stage() {
    use crate::trace::{Trace, TraceStage, pull};
    use std::collections::HashMap;

    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    fn mono() -> u64 {
        T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
    let d = scratch("traced");
    for (codec, name) in [(FileCodec::V210, "v210"), (FileCodec::ProresHq, "prores")] {
        let path = d.join(format!("{name}.mov"));
        write_frames(&path, codec, 31);
        let trace = Trace::new(4096, mono);
        let me = trace.register_current_thread("test");
        let mut input = FileInput::open_traced(&path, Some(trace.clone())).unwrap();
        assert_eq!(read_all(&mut input, |_, _| {}).unwrap(), 31);
        drop(input);
        let mut recs = Vec::new();
        trace.drain(&mut recs);
        assert_eq!(trace.dropped(), 0);
        let mut by: HashMap<TraceStage, Vec<&crate::trace::TraceRecord>> = HashMap::new();
        for r in &recs {
            by.entry(r.stage).or_default().push(r);
        }
        let n = |s: TraceStage| by.get(&s).map_or(0, Vec::len);
        let raw = input_is_raw(&path);
        eprintln!(
            "{name} (raw {raw}): {:?}",
            TraceStage::ALL.map(|s| (s.name(), n(s)))
        );
        assert!(n(TraceStage::Read) >= 31, "{name}: every frame is read");
        assert_eq!(n(TraceStage::Demux), 31, "{name}");
        assert_eq!(n(TraceStage::DecOut), 31, "{name}");
        assert_eq!(n(TraceStage::DecIn), if raw { 0 } else { 31 }, "{name}");
        assert_eq!(n(TraceStage::Conv), 31, "{name}");
        let pulls = &by[&TraceStage::Pull];
        assert_eq!(pulls.len(), 32, "{name}: 31 frames and the end");
        assert!(
            pulls[..31]
                .iter()
                .all(|r| r.b == pull::TAKEN && r.tid == me)
        );
        assert_eq!(pulls[31].b, pull::END);
        let tid = |s: TraceStage| by[&s][0].tid;
        // The first reads are typefind's (its own thread, while decodebin
        // autoplugs); the frames are read by the demuxer, which pulls.
        let last_read = by[&TraceStage::Read].last().map(|r| r.tid);
        assert_eq!(last_read, Some(tid(TraceStage::Demux)), "{name}");
        assert_ne!(tid(TraceStage::Demux), tid(TraceStage::Conv), "{name}");
        assert_eq!(tid(TraceStage::DecOut), tid(TraceStage::Conv), "{name}");
        // PTS of frame k on every decoded stage, in order.
        for s in [TraceStage::DecOut, TraceStage::Conv] {
            for (k, r) in by[&s].iter().enumerate() {
                assert_eq!(r.a, frame_pts_ns(k as u64, FORMAT.rate), "{name} {s:?} {k}");
            }
        }
        let notes = trace_notes(&trace, &d.join(format!("{name}.csv")));
        assert!(notes.contains("probe read: src:src (filesrc)"), "{notes}");
        assert!(
            notes.contains("probe conv: convert:src (videoconvert)"),
            "{notes}"
        );
        assert!(notes.contains("probe demux candidate: qtdemux"), "{notes}");
        assert!(notes.contains("# selected stream: "), "{notes}");
        assert_eq!(
            notes.contains("dec_out is decodebin's output"),
            raw,
            "{notes}"
        );
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Review S3: a file with streams besides the one FileInput delivers. The
/// trace's demux, dec_in and dec_out records must be the delivered video
/// stream's alone: here raw v210, so no dec_in, and dec_out (decodebin's
/// output) once per frame, PTS in order. `extra` are FFmpeg arguments for
/// the other input and its stream (an AAC audio track, or a second,
/// ProRes video track).
fn traced_selected_stream_only(name: &str, extra_input: &str, extra_args: &[&str], need: &[&str]) {
    use crate::trace::{Trace, TraceStage};
    if !ffmpeg_present() {
        assert!(
            !ffmpeg_required(),
            "NOTELE_REQUIRE_FFMPEG=1 but ffmpeg is not on PATH (scripts/bootstrap.sh)"
        );
        eprintln!("NOT RUN: {name}: ffmpeg not on PATH (bootstrap tier 2)");
        return;
    }
    if let Some(m) = need.iter().find(|f| !element_available(f).unwrap_or(false)) {
        eprintln!("NOT RUN: {name}: GStreamer has no {m}");
        return;
    }
    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    fn mono() -> u64 {
        T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
    const N: usize = 30;
    let d = scratch(name);
    let path = d.join(format!("{name}.mov"));
    let st = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=1920x1080:rate=60000/1001")
        .args(["-f", "lavfi", "-i", extra_input])
        .args(["-map", "0:v"])
        .args(extra_args)
        .args([
            "-frames:v",
            &N.to_string(),
            "-pix_fmt",
            "yuv422p10le",
            "-c:v:0",
            "v210",
        ])
        .args(["-color_primaries", "bt709", "-color_trc", "bt709"])
        .args(["-colorspace", "bt709", "-color_range", "tv"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(st.success(), "{name}: ffmpeg encode failed");
    let trace = Trace::new(4096, mono);
    trace.register_current_thread("test");
    let mut input = FileInput::open_traced(&path, Some(trace.clone())).unwrap();
    assert_eq!(read_all(&mut input, |_, _| {}).unwrap(), N as u64, "{name}");
    drop(input);
    let mut recs = Vec::new();
    trace.drain(&mut recs);
    let of = |s: TraceStage| {
        recs.iter()
            .filter(move |r| r.stage == s)
            .collect::<Vec<_>>()
    };
    let n = |s: TraceStage| of(s).len();
    eprintln!("{name}: {:?}", TraceStage::ALL.map(|s| (s.name(), n(s))));
    assert_eq!(
        n(TraceStage::Demux),
        N,
        "{name}: demux of the delivered stream only"
    );
    assert_eq!(
        n(TraceStage::DecIn),
        0,
        "{name}: no decoder on the delivered (raw) stream"
    );
    assert_eq!(
        n(TraceStage::DecOut),
        N,
        "{name}: decodebin's output of the delivered stream"
    );
    assert_eq!(n(TraceStage::Conv), N, "{name}");
    for s in [TraceStage::Demux, TraceStage::DecOut, TraceStage::Conv] {
        let pts: Vec<u64> = of(s).iter().map(|r| r.a).collect();
        let want: Vec<u64> = (0..N as u64)
            .map(|k| frame_pts_ns(k, FORMAT.rate))
            .collect();
        assert_eq!(
            pts, want,
            "{name}: {s:?} carries the delivered stream's frames, in order"
        );
    }
    let notes = trace_notes(&trace, &d.join(format!("{name}.csv")));
    assert!(notes.contains("# selected stream: "), "{notes}");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn traced_raw_video_with_compressed_audio_records_the_video_only() {
    traced_selected_stream_only(
        "trace-raw-aac",
        "sine=frequency=1000:sample_rate=48000:duration=0.4",
        &["-map", "1:a", "-c:a", "aac"],
        &["avdec_aac"],
    );
}

#[test]
fn traced_first_of_two_video_tracks_records_that_track_only() {
    traced_selected_stream_only(
        "trace-two-video",
        "smptehdbars=size=1920x1080:rate=60000/1001",
        &["-map", "1:v", "-c:v:1", "prores_ks", "-profile:v:1", "3"],
        &["avdec_prores"],
    );
}

/// Whether decodebin found no decoder for this file (raw video).
fn input_is_raw(path: &std::path::Path) -> bool {
    FileInput::open(path).unwrap().info().decoder == "none (raw video)"
}

/// The trace's notes as its writer's header has them.
fn trace_notes(trace: &crate::trace::Trace, csv: &std::path::Path) -> String {
    let w = trace.start_writer(csv).unwrap();
    w.finish().unwrap();
    std::fs::read_to_string(csv).unwrap()
}

/// Files that are not the house format are refused at open, never
/// converted.
#[test]
fn wrong_formats_are_refused() {
    let d = scratch("wrong");
    let make = |name: &str, caps: &str, enc: &str| {
        let p = d.join(name);
        let desc = format!(
            "videotestsrc num-buffers=3 ! {caps} ! {enc} qtmux ! filesink location=\"{}\"",
            p.display()
        );
        let pipe = gst::parse::launch(&desc)
            .unwrap()
            .downcast::<gst::Pipeline>()
            .unwrap();
        pipe.set_state(gst::State::Playing).unwrap();
        let bus = pipe.bus().unwrap();
        let m = bus
            .timed_pop_filtered(
                gst::ClockTime::from_seconds(60),
                &[gst::MessageType::Eos, gst::MessageType::Error],
            )
            .unwrap();
        assert!(matches!(m.view(), gst::MessageView::Eos(..)), "{m:?}");
        pipe.set_state(gst::State::Null).unwrap();
        p
    };
    init().unwrap();
    let hd = "width=1920,height=1080,interlace-mode=progressive,colorimetry=bt709";
    // 720p, house rate and depth: describable.
    let p = make(
        "720p.mov",
        "video/x-raw,format=I422_10LE,width=1280,height=720,framerate=60000/1001,colorimetry=bt709",
        "avenc_prores_ks !",
    );
    match FileInput::open(&p) {
        Err(IoError::UnsupportedFormat(f)) => {
            assert_eq!((f.raster.width, f.raster.height), (1280, 720));
        }
        other => panic!("720p: {:?}", other.err()),
    }
    // 50 Hz.
    let p = make(
        "50p.mov",
        &format!("video/x-raw,format=I422_10LE,{hd},framerate=50/1"),
        "avenc_prores_ks !",
    );
    match FileInput::open(&p) {
        Err(IoError::UnsupportedFormat(f)) => assert_eq!((f.rate.num, f.rate.den), (50, 1)),
        other => panic!("50p: {:?}", other.err()),
    }
    // 8-bit 4:2:2 (raw 2vuy): not widened.
    let p = make(
        "8bit.mov",
        &format!("video/x-raw,format=UYVY,{hd},framerate=60000/1001"),
        "",
    );
    match FileInput::open(&p) {
        Err(IoError::UnsupportedFormat(f)) => assert_eq!(f.bit_depth, 8),
        other => panic!("8-bit: {:?}", other.err()),
    }
    // Not a video file.
    let junk = d.join("junk.mov");
    std::fs::write(&junk, b"not a movie").unwrap();
    assert!(matches!(FileInput::open(&junk), Err(IoError::Device(_))));
    assert!(matches!(
        FileInput::open(&d.join("missing.mov")),
        Err(IoError::Device(m)) if m.contains("no such file")
    ));
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn wrong_buffers_and_side_data_are_refused() {
    let d = scratch("refuse");
    let path = d.join("x.mov");
    let mut out = FileOutput::create(&path, FileCodec::V210).unwrap();
    let buf = vec![0u8; FRAME_BYTES];
    let anc = [AncPacket {
        did: 0x60,
        sdid: 0x60,
        line: 9,
        luma_stream: true,
        user_data: vec![1, 2, 3],
    }];
    for (what, frame) in [
        (
            "V210",
            FrameBuf {
                layout: PixelLayout::V210,
                video: &buf,
                audio: &[],
                anc: &[],
            },
        ),
        (
            "bytes",
            FrameBuf {
                layout: PixelLayout::Planar16,
                video: &buf[1..],
                audio: &[],
                anc: &[],
            },
        ),
        (
            "audio",
            FrameBuf {
                layout: PixelLayout::Planar16,
                video: &buf,
                audio: &[0; 2],
                anc: &[],
            },
        ),
        (
            "ancillary",
            FrameBuf {
                layout: PixelLayout::Planar16,
                video: &buf,
                audio: &[],
                anc: &anc,
            },
        ),
    ] {
        match out.present(frame, T) {
            Err(IoError::Device(m)) => assert!(m.contains(what), "{what}: {m}"),
            other => panic!("{what}: {other:?}"),
        }
    }
    assert_eq!(out.frames_presented(), 0);
    drop(out);

    let path = d.join("one.mov");
    write_frames(&path, FileCodec::V210, 1);
    let mut input = FileInput::open(&path).unwrap();
    let mut small = vec![0u8; FRAME_BYTES - 1];
    let mut big = vec![0u8; FRAME_BYTES];
    for (layout, video) in [
        (PixelLayout::V210, &mut big),
        (PixelLayout::Planar16, &mut small),
    ] {
        let r = input.capture(
            FrameBufMut {
                layout,
                video,
                audio: &mut Vec::new(),
                anc: &mut crate::AncBuf::default(),
            },
            T,
        );
        assert!(matches!(r, Err(IoError::Device(_))), "{r:?}");
    }
    assert_eq!(input.frames_delivered(), 0);
    let _ = std::fs::remove_dir_all(&d);
}

// --- D-012 end-of-stream regression (FFmpeg-written ProRes) ---------------

fn ffmpeg_required() -> bool {
    std::env::var("NOTELE_REQUIRE_FFMPEG").as_deref() == Ok("1")
}

fn ffmpeg_present() -> bool {
    Command::new("ffmpeg")
        .arg("-version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// The D-012 setup: a ProRes 422 HQ file written by the FFmpeg CLI
/// (`prores_ks`, BT.709 limited range set on the frames), decoded by
/// GStreamer. Every frame must arrive, and each must equal FFmpeg's own
/// decode of the same file (the reference path), compared in lockstep.
#[test]
fn d012_eos_regression_ffmpeg_prores() {
    if !ffmpeg_present() {
        assert!(
            !ffmpeg_required(),
            "NOTELE_REQUIRE_FFMPEG=1 but ffmpeg is not on PATH (scripts/bootstrap.sh)"
        );
        eprintln!("NOT RUN: D-012 regression: ffmpeg not on PATH (bootstrap tier 2)");
        return;
    }
    const N: u64 = 120;
    let d = scratch("d012");
    let path = d.join("ffmpeg-prores.mov");
    let st = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "lavfi", "-i"])
        .arg("testsrc2=size=1920x1080:rate=60000/1001")
        .args(["-frames:v", &N.to_string()])
        .args([
            "-vf",
            "setparams=range=tv:color_primaries=bt709:color_trc=bt709:colorspace=bt709",
        ])
        .args(["-pix_fmt", "yuv422p10le"])
        .args(["-c:v", "prores_ks", "-profile:v", "3", "-vendor", "apl0"])
        .args(["-color_primaries", "bt709", "-color_trc", "bt709"])
        .args(["-colorspace", "bt709", "-color_range", "tv"])
        .arg(&path)
        .status()
        .unwrap();
    assert!(st.success(), "ffmpeg encode failed");

    let mut reference = FfmpegFrames::spawn(&path);
    let mut input = FileInput::open(&path).unwrap();
    assert_eq!(input.info().expected_frames, Some(N), "{:?}", input.info());
    assert!(
        input
            .info()
            .notes
            .iter()
            .any(|n| n.contains("avdec_prores run with slice threading")),
        "D-012 workaround not applied: {:?}",
        input.info()
    );
    let mut want = vec![0u8; FRAME_BYTES];
    let got = read_all(&mut input, |i, frame| {
        assert!(reference.next(&mut want), "FFmpeg ended before frame {i}");
        assert!(
            frame == want.as_slice(),
            "frame {i} differs from FFmpeg's decode"
        );
    });
    // The backend's own end-of-stream check speaks first (D-012).
    assert_eq!(
        got,
        Ok(N),
        "GStreamer delivered {got:?} of {N} frames (D-012)"
    );
    assert!(
        !reference.next(&mut want),
        "FFmpeg decoded more frames than GStreamer"
    );
    reference.finish();
    eprintln!(
        "D-012 regression: {} delivered {N} of {N} frames, decoder {}, all equal to FFmpeg's decode",
        gstreamer_version().unwrap(),
        input.info().decoder
    );
    let _ = std::fs::remove_dir_all(&d);
}

/// FFmpeg's decode of a file as raw `yuv422p10le` frames over a pipe.
struct FfmpegFrames {
    child: Child,
}

impl FfmpegFrames {
    fn spawn(path: &std::path::Path) -> FfmpegFrames {
        let child = Command::new("ffmpeg")
            .args(["-v", "error", "-nostdin", "-i"])
            .arg(path)
            .args(["-f", "rawvideo", "-pix_fmt", "yuv422p10le", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        FfmpegFrames { child }
    }

    /// Reads one whole frame; false at the end.
    fn next(&mut self, buf: &mut [u8]) -> bool {
        let out = self.child.stdout.as_mut().unwrap();
        let mut filled = 0;
        while filled < buf.len() {
            let n = out.read(&mut buf[filled..]).unwrap();
            if n == 0 {
                assert_eq!(filled, 0, "FFmpeg ended mid-frame");
                return false;
            }
            filled += n;
        }
        true
    }

    fn finish(mut self) {
        assert!(self.child.wait().unwrap().success());
    }
}
