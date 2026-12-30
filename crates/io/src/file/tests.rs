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

/// A written trace's data rows (16 fields each).
fn trace_rows(path: &std::path::Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .filter(|l| !l.starts_with('#') && !l.starts_with("mono_ns,"))
        .map(|l| l.split(',').map(str::to_owned).collect::<Vec<_>>())
        .filter(|c| c.len() == 16)
        .collect()
}

/// The slots the trace's `selected` rows name (by stream id through the
/// `stream_id` rows, or directly by pad ancestry).
fn selected_slots(rows: &[Vec<String>]) -> std::collections::HashSet<String> {
    let mut out = std::collections::HashSet::new();
    for r in rows.iter().filter(|r| r[2] == "selected") {
        match r[4].as_str() {
            "0" => {
                for i in rows
                    .iter()
                    .filter(|i| i[2] == "stream_id" && i[14] == r[14])
                {
                    out.insert(i[15].clone());
                }
            }
            "1" => {
                out.insert(r[15].clone());
            }
            _ => {}
        }
    }
    out
}

/// A stage's records on a set of stream slots: (seq, a = PTS).
fn on(
    rows: &[Vec<String>],
    point: &str,
    slots: &std::collections::HashSet<String>,
) -> Vec<(u64, u64)> {
    rows.iter()
        .filter(|r| r[2] == point && slots.contains(&r[15]))
        .map(|r| (r[3].parse().unwrap(), r[4].parse().unwrap_or(u64::MAX)))
        .collect()
}

/// Writes `trace` to `csv` (after the input has been used and dropped).
fn written(trace: &crate::trace::Trace, csv: &std::path::Path) -> Vec<Vec<String>> {
    let w = trace.start_writer(csv).unwrap();
    w.finish().unwrap();
    trace_rows(csv)
}

/// The input trace (D-069 b) on both codecs: every stage the file
/// pipeline has records each frame once on the delivered stream, which the
/// `selected` row names; the demuxer's records come from the thread that
/// reads, the converter's from another (the multiqueue's), and every
/// capture is one `pull` on the calling thread, the end of the stream
/// included. Raw v210 has no decoder: its dec_out is decodebin's output
/// (slot 8); ProRes has a decoder slot with dec_in and dec_out.
#[test]
fn traced_file_input_records_every_stage() {
    use crate::trace::{STREAM_DECODEBIN_OUT, Trace, pull};
    use std::collections::HashSet;

    static T0: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    fn mono() -> u64 {
        T0.get_or_init(std::time::Instant::now).elapsed().as_nanos() as u64
    }
    let d = scratch("traced");
    for (codec, name) in [(FileCodec::V210, "v210"), (FileCodec::ProresHq, "prores")] {
        let path = d.join(format!("{name}.mov"));
        write_frames(&path, codec, 31);
        let trace = Trace::new(4096, mono);
        let me = trace.register_current_thread("test").to_string();
        let mut input = FileInput::open_traced(&path, Some(trace.clone())).unwrap();
        assert_eq!(read_all(&mut input, |_, _| {}).unwrap(), 31);
        drop(input);
        let csv = d.join(format!("{name}.csv"));
        let rows = written(&trace, &csv);
        assert_eq!(trace.dropped(), 0);
        let raw = input_is_raw(&path);
        let sel = selected_slots(&rows);
        assert!(!sel.is_empty(), "{name}: a selected stream");
        let out: HashSet<String> = [STREAM_DECODEBIN_OUT.to_string()].into();
        let none: HashSet<String> = [String::new()].into();
        let n = |p: &str, s: &HashSet<String>| on(&rows, p, s).len();
        eprintln!(
            "{name} (raw {raw}): selected {sel:?}; demux {} dec_in {} dec_out {} (decodebin out {}) conv {}",
            n("demux", &sel),
            n("dec_in", &sel),
            n("dec_out", &sel),
            n("dec_out", &out),
            n("conv", &none)
        );
        assert!(n("read", &none) >= 31, "{name}: every frame is read");
        assert_eq!(n("demux", &sel), 31, "{name}");
        assert_eq!(n("dec_in", &sel), if raw { 0 } else { 31 }, "{name}");
        assert_eq!(n("dec_out", &sel), if raw { 0 } else { 31 }, "{name}");
        assert_eq!(n("dec_out", &out), 31, "{name}: decodebin's output, always");
        assert_eq!(n("conv", &none), 31, "{name}");
        let pulls: Vec<&Vec<String>> = rows.iter().filter(|r| r[2] == "pull").collect();
        assert_eq!(pulls.len(), 32, "{name}: 31 frames and the end");
        assert!(
            pulls[..31]
                .iter()
                .all(|r| r[5] == pull::TAKEN.to_string() && r[1] == me)
        );
        assert_eq!(pulls[31][5], pull::END.to_string());
        let tid = |p: &str| rows.iter().find(|r| r[2] == p).map(|r| r[1].clone());
        let last_read = rows
            .iter()
            .rev()
            .find(|r| r[2] == "read")
            .map(|r| r[1].clone());
        assert_eq!(
            last_read,
            tid("demux"),
            "{name}: the demuxer pulls the frames"
        );
        assert_ne!(tid("demux"), tid("conv"), "{name}");
        // Seq per stream and PTS of frame k, in order.
        for (p, s) in [("demux", &sel), ("dec_out", &out), ("conv", &none)] {
            for (k, (seq, pts)) in on(&rows, p, s).into_iter().enumerate() {
                assert_eq!(
                    (seq, pts),
                    (k as u64, frame_pts_ns(k as u64, FORMAT.rate)),
                    "{name} {p} {k}"
                );
            }
        }
        let text = std::fs::read_to_string(&csv).unwrap();
        assert!(
            text.contains("# probe read: src:src (filesrc)"),
            "{text:.3000}"
        );
        assert!(text.contains("# probe conv: convert:src (videoconvert)"));
        assert!(
            text.contains("# probe demux stream 0: qtdemux"),
            "{text:.3000}"
        );
        assert!(
            rows.iter().any(|r| r[2] == "selected" && r[4] == "0"),
            "{name}: selected by stream id"
        );
        // Amendment 2 (b): the decoder decision is declared, and every slot
        // lists its stages (the last slot row per slot).
        let sel_row = rows.iter().find(|r| r[2] == "selected").unwrap();
        assert_eq!(
            sel_row[5],
            if raw { "0" } else { "1" },
            "{name}: decoder declared"
        );
        let mut stages = std::collections::BTreeMap::new();
        for r in rows.iter().filter(|r| r[2] == "slot") {
            stages.insert(r[15].clone(), r[14].clone());
        }
        assert_eq!(
            stages.get("8").map(String::as_str),
            Some("dec_out"),
            "{name}"
        );
        let declared: HashSet<String> = sel.iter().filter_map(|s| stages.get(s).cloned()).collect();
        let want: HashSet<String> = if raw {
            ["demux".to_owned()].into()
        } else {
            ["demux".to_owned(), "dec_in+dec_out".to_owned()].into()
        };
        assert_eq!(
            declared, want,
            "{name}: the selected stream's slots and their stages"
        );
        // Fifth amendment (b): the untagged stages declare their probes
        // (`probe` rows: text the stage, a = 1 attached), pull with them.
        let probes: std::collections::BTreeMap<String, String> = rows
            .iter()
            .filter(|r| r[2] == "probe")
            .map(|r| (r[14].clone(), r[4].clone()))
            .collect();
        for stage in ["read", "conv", "pull"] {
            assert_eq!(
                probes.get(stage).map(String::as_str),
                Some("1"),
                "{name}: {stage} declared attached ({probes:?})"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}

/// Review S3, amendment (b): a file with streams besides the one FileInput
/// delivers. Every stream is traced on its own slot; the `selected` row
/// names the delivered one, whose demux records and decodebin output are
/// once per frame with its PTS in order and which has no decoder (raw
/// v210), while the other stream's records are there on other slots
/// (an AAC track and its decoder, or a second, ProRes video track).
fn traced_selected_stream_only(name: &str, extra_input: &str, extra_args: &[&str], need: &[&str]) {
    use crate::trace::{STREAM_DECODEBIN_OUT, Trace};
    use std::collections::HashSet;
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
    let rows = written(&trace, &d.join(format!("{name}.csv")));
    let sel = selected_slots(&rows);
    let all: HashSet<String> = rows
        .iter()
        .filter(|r| r[2] == "stream")
        .map(|r| r[15].clone())
        .collect();
    let others: HashSet<String> = all.difference(&sel).cloned().collect();
    let out: HashSet<String> = [STREAM_DECODEBIN_OUT.to_string()].into();
    eprintln!("{name}: slots {all:?}, selected {sel:?}");
    let want: Vec<u64> = (0..N as u64)
        .map(|k| frame_pts_ns(k, FORMAT.rate))
        .collect();
    let pts = |v: Vec<(u64, u64)>| v.into_iter().map(|(_, p)| p).collect::<Vec<_>>();
    assert_eq!(
        pts(on(&rows, "demux", &sel)),
        want,
        "{name}: the delivered stream's demux, in order"
    );
    assert!(
        on(&rows, "dec_in", &sel).is_empty(),
        "{name}: no decoder on the delivered (raw) stream"
    );
    assert_eq!(
        pts(on(&rows, "dec_out", &out)),
        want,
        "{name}: decodebin's output of it"
    );
    assert!(
        !on(&rows, "demux", &others).is_empty(),
        "{name}: the other stream is traced on its own slot"
    );
    assert!(
        !on(&rows, "dec_in", &others).is_empty(),
        "{name}: and its decoder on another"
    );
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

/// Amendment (a): the per-buffer probe on a real pad completes while
/// another thread holds every lock the trace has. The buffers go through
/// an `appsrc` pushed from this test, so their thread is a fresh one the
/// trace registers on its first record.
#[test]
fn a_probe_never_waits_for_a_lock_the_trace_holds() {
    use crate::trace::{Trace, TraceStage};
    use gstreamer as gst;
    use gstreamer::prelude::*;
    init().unwrap();
    fn mono() -> u64 {
        7
    }
    let trace = Trace::new(64, mono);
    let pipeline = gst::parse::launch("appsrc name=a format=time ! fakesink name=f sync=false")
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
    let src = pipeline
        .by_name("a")
        .unwrap()
        .downcast::<gstreamer_app::AppSrc>()
        .unwrap();
    let sink_pad = pipeline.by_name("f").unwrap().static_pad("sink").unwrap();
    assert!(add_trace_probe(
        &sink_pad,
        &trace,
        TraceStage::Demux,
        ProbeA::Pts,
        Some(0),
        ""
    ));
    pipeline.set_state(gst::State::Playing).unwrap();
    let held = trace.hold_every_lock_for_test();
    let (tx, rx) = std::sync::mpsc::channel();
    let pusher = std::thread::spawn(move || {
        for k in 0..3u64 {
            let mut b = gst::Buffer::with_size(16).unwrap();
            b.get_mut()
                .unwrap()
                .set_pts(gst::ClockTime::from_nseconds(k));
            src.push_buffer(b).unwrap();
        }
        let _ = tx.send(());
    });
    let pushed = rx.recv_timeout(std::time::Duration::from_secs(2)).is_ok();
    // The probe ran on the streaming thread; wait for its three records.
    let t0 = std::time::Instant::now();
    let mut recs = Vec::new();
    while recs.len() < 3 && t0.elapsed() < std::time::Duration::from_secs(2) {
        trace.drain(&mut recs);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    drop(held);
    pusher.join().unwrap();
    pipeline.set_state(gst::State::Null).unwrap();
    assert!(pushed, "pushing waited");
    assert_eq!(
        recs.len(),
        3,
        "the probe recorded every buffer while the trace's locks were held"
    );
    assert!(recs.iter().all(|r| r.stream == Some(0)));
}

/// Amendment (b): selection by pad ancestry when there is no stream id:
/// the traced slot whose pads are upstream of the linked pad is found
/// (here before any data, so no pad has a stream id yet), and one not
/// upstream is not.
#[test]
fn a_stream_without_an_id_is_selected_by_its_pads() {
    use super::input::{StreamPads, ancestry_slots_for_test};
    use gstreamer as gst;
    use gstreamer::prelude::*;
    init().unwrap();
    let pipeline = gst::parse::launch(
        "videotestsrc name=v ! identity name=i ! queue name=q ! fakesink videotestsrc name=w ! identity name=j ! fakesink",
    )
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let pad = |e: &str, p: &str| pipeline.by_name(e).unwrap().static_pad(p).unwrap();
    let pads = StreamPads::default();
    pads.add_for_test(0, &[pad("i", "src")]);
    pads.add_for_test(1, &[pad("j", "src")]);
    assert!(pad("q", "src").stream_id().is_none());
    assert_eq!(ancestry_slots_for_test(&pad("q", "src"), &pads), vec![0]);
}

/// Amendment 2 (b): the decoder decision comes from the elements upstream
/// of the linked pad, whether or not the decoder got a stream slot.
#[test]
fn the_decoder_decision_reads_the_elements_upstream() {
    use super::input::decoder_upstream_for_test;
    use gstreamer as gst;
    use gstreamer::prelude::*;
    init().unwrap();
    if !element_available("jpegdec").unwrap_or(false)
        || !element_available("jpegenc").unwrap_or(false)
    {
        eprintln!("NOT RUN: decoder decision: no jpegenc/jpegdec");
        return;
    }
    let pipeline = gst::parse::launch(
        "videotestsrc ! jpegenc ! jpegdec ! queue name=q ! fakesink videotestsrc ! identity ! queue name=r ! fakesink",
    )
    .unwrap()
    .downcast::<gst::Pipeline>()
    .unwrap();
    let src = |e: &str| pipeline.by_name(e).unwrap().static_pad("src").unwrap();
    assert!(decoder_upstream_for_test(&src("q")), "jpegdec is upstream");
    assert!(!decoder_upstream_for_test(&src("r")), "no decoder upstream");
}

/// Whether decodebin found no decoder for this file (raw video).
fn input_is_raw(path: &std::path::Path) -> bool {
    FileInput::open(path).unwrap().info().decoder == "none (raw video)"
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
