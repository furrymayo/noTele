//! Tests of the NDI receive path (card M2-01; docs/ACCEPTANCE.md T-NDI's
//! widening and no-runtime cases, SPEC §6.1, §12.3).
//!
//! Nothing here needs an NDI sender. The format, widening and continuity
//! code is exercised through GStreamer test sources (`videotestsrc`), which
//! feed the same capture path as `ndisrcdemux`; the NDI-specific part
//! (`ndisrc`, discovery) is checked only for its behaviour without the NDI
//! runtime, or reports what it found on a host that has one.

use super::*;

const T: Duration = Duration::from_secs(30);

fn house(pixel_format: &str, bit_depth: u32) -> StreamFormat {
    StreamFormat {
        pixel_format: pixel_format.into(),
        width: 1920,
        height: 1080,
        fps_num: 60_000,
        fps_den: 1_001,
        progressive: true,
        bit_depth,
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
fn widening_is_times_four_for_every_code_and_keeps_plane_order() {
    // Two rows of 256 pixel pairs, every 8-bit code in each position, plus
    // 8 bytes of row padding that must be skipped.
    let width = 512;
    let height = 2;
    let stride = width * 2 + 8;
    let mut src = vec![0xEEu8; stride * height];
    for r in 0..height {
        for i in 0..width / 2 {
            let c = i as u8;
            let o = r * stride + 4 * i;
            // Cb, Y'0, Cr, Y'1: distinct per position so a swap shows.
            src[o] = c;
            src[o + 1] = c.wrapping_add(1);
            src[o + 2] = c.wrapping_add(2);
            src[o + 3] = c.wrapping_add(3 + r as u8);
        }
    }
    let mut out = vec![0u8; (width * height + 2 * (width / 2) * height) * 2];
    let stats = widen_uyvy8(&src, stride, width, height, &mut out).unwrap();
    let rd = |plane_off: usize, idx: usize| {
        u16::from_le_bytes([out[plane_off + 2 * idx], out[plane_off + 2 * idx + 1]])
    };
    let cb_off = width * height * 2;
    let cr_off = cb_off + (width / 2) * height * 2;
    let mut reserved = 0u64;
    for r in 0..height {
        for i in 0..width / 2 {
            let c = i as u8;
            let (cb, y0, cr, y1) = (
                c,
                c.wrapping_add(1),
                c.wrapping_add(2),
                c.wrapping_add(3 + r as u8),
            );
            reserved += [cb, y0, cr, y1]
                .iter()
                .filter(|&&v| v == 0 || v == 255)
                .count() as u64;
            assert_eq!(rd(0, r * width + 2 * i), u16::from(y0) * 4);
            assert_eq!(rd(0, r * width + 2 * i + 1), u16::from(y1) * 4);
            assert_eq!(rd(cb_off, r * (width / 2) + i), u16::from(cb) * 4);
            assert_eq!(rd(cr_off, r * (width / 2) + i), u16::from(cr) * 4);
        }
    }
    assert_eq!(stats.reserved_codes, reserved);
    assert!(reserved > 0, "the fixture covers codes 0 and 255");
}

#[test]
fn widening_maps_the_t_ndi_codes() {
    // docs/ACCEPTANCE.md T-NDI: 16, 128, 235, 240 become 64, 512, 940, 960.
    let src = [16u8, 235, 240, 128];
    let mut out = vec![0u8; 8];
    let s = widen_uyvy8(&src, 4, 2, 1, &mut out).unwrap();
    let v: Vec<u16> = out
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&b| u16::from_le_bytes(b))
        .collect();
    // Planar16: Y'0, Y'1, Cb, Cr.
    assert_eq!(v, vec![940, 512, 64, 960]);
    assert_eq!(s.reserved_codes, 0);
}

#[test]
fn widening_refuses_short_or_odd_buffers() {
    let mut out = vec![0u8; 64];
    assert!(widen_uyvy8(&[0; 4], 4, 3, 1, &mut out).is_err());
    assert!(widen_uyvy8(&[0; 3], 4, 2, 1, &mut out).is_err());
    assert!(widen_uyvy8(&[0; 8], 2, 2, 2, &mut out).is_err());
    assert!(widen_uyvy8(&[0; 4], 4, 2, 1, &mut [0u8; 7]).is_err());
}

#[test]
fn judge_accepts_only_the_house_format() {
    assert_eq!(judge(&house("UYVY", 8)), Ok(Samples::Uyvy8));
    assert_eq!(judge(&house("I422_10LE", 10)), Ok(Samples::Planar10));
    let refused = |f: StreamFormat, needle: &str| {
        let p = judge(&f).unwrap_err();
        assert!(
            p.iter().any(|m| m.contains(needle)),
            "{needle:?} not in {p:?}"
        );
    };
    let mut f = house("UYVY", 8);
    (f.fps_num, f.fps_den) = (60, 1);
    refused(f, "frame rate 60/1");
    let mut f = house("UYVY", 8);
    (f.fps_num, f.fps_den) = (50, 1);
    refused(f, "frame rate 50/1");
    let mut f = house("UYVY", 8);
    (f.fps_num, f.fps_den) = (30_000, 1_001);
    refused(f, "frame rate 30000/1001");
    let mut f = house("UYVY", 8);
    (f.width, f.height) = (1280, 720);
    refused(f, "raster 1280x720");
    let mut f = house("UYVY", 8);
    f.progressive = false;
    refused(f, "interlaced");
    refused(house("BGRA", 8), "pixel format BGRA");
    refused(house("NV12", 8), "pixel format NV12");
    refused(house("v210", 10), "pixel format v210");
    let mut f = house("UYVY", 8);
    f.limited_range = false;
    refused(f, "full range");
    let mut f = house("UYVY", 8);
    f.bt709_primaries = false;
    refused(f, "BT.709");
}

#[test]
fn sender_ref_tells_names_from_addresses() {
    let name = |s: &str| assert_eq!(SenderRef::parse(s).unwrap(), SenderRef::Name(s.into()));
    let addr = |s: &str| assert_eq!(SenderRef::parse(s).unwrap(), SenderRef::Address(s.into()));
    name("STUDIO-PC (Camera 1)");
    name("HOST (out:1)");
    name("HOST (x)");
    name("just-a-name");
    addr("sender-host:5961");
    addr("sender-host.local:5962");
    // Not addresses: no port, port out of range, spaces.
    name("sender-host:");
    name("sender-host:70000");
    name("sender-host:0");
    name("a b:5961");
    assert!(SenderRef::parse("  ").is_err());
}

/// The raw frames of a test pipeline, pulled straight from an appsink: the
/// independent reference for what [`NdiInput`] receives.
fn raw_frames(description: &str) -> Vec<(gst_video::VideoInfo, Vec<u8>)> {
    crate::file::init().unwrap();
    let pipeline = gst::parse::launch(&format!("{description} ! appsink name=raw sync=false"))
        .unwrap()
        .downcast::<gst::Pipeline>()
        .unwrap();
    let sink = pipeline
        .by_name("raw")
        .unwrap()
        .downcast::<gst_app::AppSink>()
        .unwrap();
    pipeline.set_state(gst::State::Playing).unwrap();
    let mut out = Vec::new();
    while let Some(s) = sink.try_pull_sample(crate::file::clock(T)) {
        let info = gst_video::VideoInfo::from_caps(s.caps().unwrap()).unwrap();
        let map = s.buffer().unwrap().map_readable().unwrap();
        out.push((info, map.as_slice().to_vec()));
    }
    pipeline.set_state(gst::State::Null).unwrap();
    out
}

fn capture_all(input: &mut NdiInput) -> Vec<(CaptureInfo, Option<SourceFrame>, Vec<u8>)> {
    let mut buf = vec![0u8; FRAME_BYTES];
    let (mut audio, mut anc): (Vec<i32>, crate::AncBuf) = (Vec::new(), crate::AncBuf::default());
    let mut out = Vec::new();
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
            Ok(info) => out.push((info, input.last_frame().cloned(), buf.clone())),
            Err(IoError::EndOfStream) => return out,
            Err(e) => panic!("capture: {e}"),
        }
    }
}

const UYVY_SRC: &str = "videotestsrc pattern=smpte num-buffers=4 ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001,interlace-mode=progressive";

#[test]
fn test_source_uyvy_is_widened_sample_for_sample() {
    let reference = raw_frames(UYVY_SRC);
    assert_eq!(reference.len(), 4);
    let mut input = NdiInput::open_test_source(UYVY_SRC).unwrap();
    assert!(!input.is_ndi());
    assert!(input.origin().contains("not NDI"));
    let got = capture_all(&mut input);
    assert_eq!(got.len(), 4);
    for (k, ((info, src, frame), (vinfo, raw))) in got.iter().zip(&reference).enumerate() {
        assert_eq!(info.signal, SignalStatus::Valid);
        assert_eq!(info.device_sequence, k as u64);
        let src = src.as_ref().unwrap();
        assert_eq!(src.samples, Some(Samples::Uyvy8));
        assert!(src.problems.is_empty());
        // Independent naive widening of the reference bytes.
        let stride = vinfo.stride()[0] as usize;
        let (w, h) = (1920usize, 1080usize);
        let rd = |plane: usize, i: usize| {
            u16::from_le_bytes([frame[plane + 2 * i], frame[plane + 2 * i + 1]])
        };
        let cb_off = w * h * 2;
        let cr_off = cb_off + (w / 2) * h * 2;
        for y in (0..h).step_by(7) {
            for x in 0..w {
                let px = y * stride + (x / 2) * 4;
                let luma = raw[px + 1 + 2 * (x % 2)];
                assert_eq!(
                    rd(0, y * w + x),
                    u16::from(luma) * 4,
                    "Y' at {x},{y} frame {k}"
                );
                if x % 2 == 0 {
                    assert_eq!(rd(cb_off, y * (w / 2) + x / 2), u16::from(raw[px]) * 4);
                    assert_eq!(rd(cr_off, y * (w / 2) + x / 2), u16::from(raw[px + 2]) * 4);
                }
            }
        }
        // Every sample is a widened 8-bit code.
        assert!(
            frame
                .as_chunks::<2>()
                .0
                .iter()
                .all(|&b| u16::from_le_bytes(b).is_multiple_of(4))
        );
    }
}

#[test]
fn test_source_10bit_passes_unchanged() {
    let desc = "videotestsrc pattern=ball num-buffers=3 ! video/x-raw,format=I422_10LE,width=1920,height=1080,framerate=60000/1001,interlace-mode=progressive";
    let reference = raw_frames(desc);
    let mut input = NdiInput::open_test_source(desc).unwrap();
    let got = capture_all(&mut input);
    assert_eq!(got.len(), reference.len());
    for ((info, src, frame), (vinfo, raw)) in got.iter().zip(&reference) {
        assert_eq!(info.signal, SignalStatus::Valid);
        assert_eq!(src.as_ref().unwrap().samples, Some(Samples::Planar10));
        let mut off = 0;
        for (plane, (row_bytes, rows, stride)) in crate::file::plane_rows(vinfo).iter().enumerate()
        {
            let base = vinfo.offset()[plane];
            for r in 0..*rows {
                assert_eq!(
                    &frame[off..off + row_bytes],
                    &raw[base + r * stride..base + r * stride + row_bytes]
                );
                off += row_bytes;
            }
        }
    }
}

#[test]
fn test_source_other_formats_are_wrong_format_not_converted() {
    for (desc, needle) in [
        (
            "videotestsrc num-buffers=2 ! video/x-raw,format=UYVY,width=1280,height=720,framerate=60000/1001",
            "raster 1280x720",
        ),
        (
            "videotestsrc num-buffers=2 ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=50/1",
            "frame rate 50/1",
        ),
        (
            "videotestsrc num-buffers=2 ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60/1",
            "frame rate 60/1",
        ),
        (
            "videotestsrc num-buffers=2 ! video/x-raw,format=BGRA,width=1920,height=1080,framerate=60000/1001",
            "pixel format BGRA",
        ),
        (
            "videotestsrc num-buffers=2 ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001,interlace-mode=interleaved",
            "interlaced",
        ),
    ] {
        let mut input = NdiInput::open_test_source(desc).unwrap();
        let mut buf = vec![0x5Au8; FRAME_BYTES];
        let (mut audio, mut anc): (Vec<i32>, crate::AncBuf) =
            (Vec::new(), crate::AncBuf::default());
        let info = input
            .capture(
                FrameBufMut {
                    layout: PixelLayout::Planar16,
                    video: &mut buf,
                    audio: &mut audio,
                    anc: &mut anc,
                },
                T,
            )
            .unwrap();
        assert!(
            matches!(info.signal, SignalStatus::WrongFormat(_)),
            "{desc}: {:?}",
            info.signal
        );
        let src = input.last_frame().unwrap();
        assert_eq!(src.samples, None);
        assert!(
            src.problems.iter().any(|p| p.contains(needle)),
            "{desc}: {:?}",
            src.problems
        );
        assert!(
            buf.iter().all(|&b| b == 0x5A),
            "{desc}: no picture is written"
        );
    }
}

#[test]
fn a_lost_frame_shows_as_a_sequence_jump() {
    // `identity` drops every buffer with probability 0.5; 64 frames
    // without a single drop has probability 2^-64.
    let desc = "videotestsrc num-buffers=64 ! video/x-raw,format=UYVY,width=1920,height=1080,framerate=60000/1001 ! identity drop-probability=0.5";
    let mut input = NdiInput::open_test_source(desc).unwrap();
    let got = capture_all(&mut input);
    let seqs: Vec<u64> = got.iter().map(|(i, _, _)| i.device_sequence).collect();
    assert!(seqs.len() < 64);
    assert!(seqs.windows(2).all(|w| w[1] > w[0]), "{seqs:?}");
    assert!(seqs.windows(2).any(|w| w[1] > w[0] + 1), "{seqs:?}");
    // Relative to the first frame received, whichever that was.
    assert_eq!(seqs.first(), Some(&0));
}

#[test]
fn ndi_without_runtime_is_reported_unavailable() {
    match availability() {
        Availability::Available { plugin_version } => {
            // A host with the runtime: discovery must run (it may find
            // nothing), and a name nobody sends must not crash anything.
            println!("NDI available (plugin {plugin_version}); listing senders");
            let s = list_senders(Duration::from_secs(2)).unwrap();
            println!("{} sender(s): {s:?}", s.len());
        }
        Availability::Unavailable(why) => {
            println!("NDI unavailable on this host: {why}");
            assert!(why.contains("NDI"), "{why}");
            let e = NdiInput::open(
                &SenderRef::Name("NOBODY (nothing)".into()),
                &OpenOptions::default(),
            )
            .err()
            .unwrap();
            assert!(e.to_string().contains("NDI unavailable"), "{e}");
            if why != PLUGIN_MISSING {
                let e = list_senders(Duration::from_millis(10)).unwrap_err();
                assert!(e.to_string().contains("NDI unavailable"), "{e}");
            }
        }
    }
}
