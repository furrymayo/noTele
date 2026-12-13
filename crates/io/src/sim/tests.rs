use std::time::Duration;

use notele_core::geometry::ImageSize;
use notele_core::time::MonoNs;
use notele_core::video::PixelLayout;

use super::*;
use crate::{ANC_MAX_PACKETS, AncBuf, FrameBufMut, IoError, SignalStatus, VideoInput};

fn fixed_clock() -> MonoNs {
    MonoNs(1_234_567)
}

fn spec(layout: PixelLayout, channels: u16, anc: bool) -> SimSpec {
    SimSpec {
        raster: ImageSize {
            width: 96,
            height: 8,
        },
        layout,
        audio_channels: channels,
        anc,
        clock: fixed_clock,
    }
}

struct Bufs {
    video: Vec<u8>,
    audio: Vec<i32>,
    anc: AncBuf,
}

impl Bufs {
    fn new(s: &SimSpec) -> Bufs {
        Bufs {
            video: vec![0u8; picture_bytes(s.layout, s.raster)],
            audio: vec![0i32; 801 * 16],
            anc: AncBuf::with_capacity(ANC_MAX_PACKETS),
        }
    }

    fn frame(&mut self, layout: PixelLayout) -> FrameBufMut<'_> {
        FrameBufMut {
            layout,
            video: &mut self.video,
            audio: &mut self.audio,
            anc: &mut self.anc,
        }
    }
}

fn frame_code_round_trip(layout: PixelLayout) {
    let s = spec(layout, 2, true);
    let mut input = SimInput::new(s).unwrap();
    let mut bufs = Bufs::new(&s);
    let mut expected = vec![0u8; picture_bytes(layout, s.raster)];
    for n in 0..70u64 {
        let info = input.capture(bufs.frame(layout), Duration::ZERO).unwrap();
        assert_eq!(info.device_sequence, n);
        assert_eq!(info.signal, SignalStatus::Valid);
        assert_eq!(info.received_at, MonoNs(1_234_567));
        assert_eq!(info.timecode, Some(expected_timecode(n)));
        assert_eq!(frame_code(&bufs.video, layout, s.raster), Some(n));
        expected_picture(&s, n, &mut expected);
        assert!(
            bufs.video == expected,
            "frame {n}: capture differs from expected_picture"
        );
    }
    assert_eq!(input.frames_delivered(), 70);
    // Large frame numbers use every code bit.
    let n = 0x8000_0000_0000_0001u64;
    expected_picture(&s, n, &mut expected);
    assert_eq!(frame_code(&expected, layout, s.raster), Some(n));
    // A black frame has no code.
    let mut black = vec![0u8; expected.len()];
    match layout {
        PixelLayout::Planar16 => crate::v210::fill_black_planar16(&mut black, 96, 8),
        PixelLayout::V210 => crate::v210::fill_black_v210(&mut black, 96, 8),
    }
    assert_eq!(frame_code(&black, layout, s.raster), Some(0));
    // A disturbed code sample is not a code.
    let mut mixed = expected.clone();
    match layout {
        PixelLayout::Planar16 => mixed[0..2].copy_from_slice(&500u16.to_le_bytes()),
        PixelLayout::V210 => {
            let mut y = vec![0u16; 96];
            let mut cb = vec![0u16; 48];
            let mut cr = vec![0u16; 48];
            crate::v210::unpack_row(&mixed[..256], &mut y, &mut cb, &mut cr);
            y[3] = 700;
            crate::v210::pack_row(&y, &cb, &cr, &mut mixed[..256]);
        }
    }
    assert_eq!(frame_code(&mixed, layout, s.raster), None);
}

#[test]
fn frame_code_round_trip_planar16() {
    frame_code_round_trip(PixelLayout::Planar16);
}

#[test]
fn frame_code_round_trip_v210() {
    frame_code_round_trip(PixelLayout::V210);
}

#[test]
fn picture_bytes_match_ipc_values() {
    let hd = ImageSize::HD_1080;
    assert_eq!(picture_bytes(PixelLayout::Planar16, hd), 1920 * 1080 * 4);
    assert_eq!(picture_bytes(PixelLayout::V210, hd), 5120 * 1080);
    let small = ImageSize {
        width: 384,
        height: 288,
    };
    assert_eq!(picture_bytes(PixelLayout::V210, small), 1024 * 288);
}

#[test]
fn base_pictures_are_legal_and_vary() {
    let s = spec(PixelLayout::Planar16, 0, false);
    let mut pic = vec![0u8; picture_bytes(s.layout, s.raster)];
    let mut distinct = std::collections::HashSet::new();
    for n in 0..4u64 {
        expected_picture(&s, n, &mut pic);
        for v in pic.as_chunks::<2>().0 {
            let v = u16::from_le_bytes(*v);
            assert!((64..=960).contains(&v), "code {v} out of range");
        }
        distinct.insert(pic.clone());
    }
    assert_eq!(distinct.len(), 4);
}

#[test]
fn audio_cadence_and_click() {
    let mut total = 0u64;
    for n in 0..600u64 {
        let s = audio_samples_in_frame(n);
        assert!(s == 800 || s == 801, "frame {n}: {s} samples");
        total += u64::from(s);
        if n % 5 == 4 {
            assert_eq!(total, 4004, "five frames ending at {n}");
            total = 0;
        }
        for c in 0..16u16 {
            let click = click_index(n, c);
            assert!(click < s);
            let mut clicks = 0;
            for i in 0..s {
                let v = expected_audio_sample(n, c, i);
                if v == CLICK {
                    clicks += 1;
                    assert_eq!(i, click);
                } else {
                    assert_eq!(v & 0xFF, 0, "24-bit left-justified");
                }
            }
            assert_eq!(clicks, 1, "frame {n} channel {c}: exactly one click");
        }
    }
    let s = spec(PixelLayout::Planar16, 16, false);
    let mut input = SimInput::new(s).unwrap();
    let mut bufs = Bufs::new(&s);
    for n in 0..10u64 {
        let info = input.capture(bufs.frame(s.layout), Duration::ZERO).unwrap();
        let samples = audio_samples_in_frame(n);
        assert_eq!(info.audio_samples, samples);
        for c in 0..16u16 {
            for i in 0..samples {
                assert_eq!(
                    bufs.audio[i as usize * 16 + c as usize],
                    expected_audio_sample(n, c, i),
                    "frame {n} channel {c} sample {i}"
                );
            }
        }
        assert!(bufs.anc.is_empty());
    }
    // A short audio buffer is an error, never a panic.
    let mut short = vec![0i32; 100];
    let mut anc = AncBuf::with_capacity(ANC_MAX_PACKETS);
    let r = input.capture(
        FrameBufMut {
            layout: s.layout,
            video: &mut bufs.video,
            audio: &mut short,
            anc: &mut anc,
        },
        Duration::ZERO,
    );
    assert!(matches!(r, Err(IoError::Device(_))));
}

#[test]
fn no_audio_when_unconfigured() {
    let s = spec(PixelLayout::V210, 0, false);
    let mut input = SimInput::new(s).unwrap();
    assert_eq!(input.audio_format(), None);
    assert_eq!(input.format().raster, s.raster);
    let mut video = vec![0u8; picture_bytes(s.layout, s.raster)];
    let mut audio: Vec<i32> = Vec::new();
    let mut anc = AncBuf::with_capacity(ANC_MAX_PACKETS);
    let info = input
        .capture(
            FrameBufMut {
                layout: s.layout,
                video: &mut video,
                audio: &mut audio,
                anc: &mut anc,
            },
            Duration::ZERO,
        )
        .unwrap();
    assert_eq!(info.audio_samples, 0);
    assert!(anc.is_empty());
}

#[test]
fn anc_reuses_capacity_after_frame_zero() {
    let mut out = AncBuf::with_capacity(ANC_MAX_PACKETS);
    expected_anc(0, &mut out);
    assert_eq!(out.len(), 2);
    let p = out.packets();
    assert_eq!(p[0].did, 0x60);
    assert_eq!(p[0].sdid, 0x60);
    assert_eq!(p[0].line, 9);
    assert!(p[0].luma_stream);
    assert_eq!(p[0].user_data, 0u64.to_le_bytes());
    assert_eq!(p[1].did, 0x50);
    assert_eq!(p[1].sdid, 0x01);
    assert_eq!(p[1].line, 12);
    assert!(!p[1].luma_stream);
    assert_eq!(p[1].user_data, vec![0u8]);
    let ptrs: Vec<*const u8> = p.iter().map(|p| p.user_data.as_ptr()).collect();
    let vec_ptr = p.as_ptr();
    for n in 1..2000u64 {
        expected_anc(n, &mut out);
        assert_eq!(out.len(), 2);
        assert_eq!(out.refused(), 0);
        let p = out.packets();
        assert_eq!(p[0].user_data, n.to_le_bytes());
        assert_eq!(p[1].user_data.len(), (n % 7 + 1) as usize);
        assert!(p[1].user_data.iter().all(|&b| b == (n % 251) as u8));
        for (i, q) in p.iter().enumerate() {
            assert_eq!(
                q.user_data.as_ptr(),
                ptrs[i],
                "frame {n} packet {i} reallocated"
            );
            assert_eq!(q.user_data.capacity(), ANC_PAYLOAD_CAPACITY);
        }
        assert_eq!(p.as_ptr(), vec_ptr);
    }
    // A pool too small for two packets refuses and counts, never grows.
    let mut one = AncBuf::with_capacity(1);
    expected_anc(6, &mut one);
    assert_eq!((one.len(), one.refused(), one.capacity()), (1, 1, 1));
    assert_eq!(one.packets()[0].user_data, 6u64.to_le_bytes());

    // Through capture too.
    let s = spec(PixelLayout::Planar16, 2, true);
    let mut input = SimInput::new(s).unwrap();
    let mut bufs = Bufs::new(&s);
    input.capture(bufs.frame(s.layout), Duration::ZERO).unwrap();
    let p0 = bufs.anc.packets()[0].user_data.as_ptr();
    let p1 = bufs.anc.packets()[1].user_data.as_ptr();
    let mut want = AncBuf::with_capacity(2);
    for n in 1..50u64 {
        input.capture(bufs.frame(s.layout), Duration::ZERO).unwrap();
        expected_anc(n, &mut want);
        assert_eq!(bufs.anc.packets(), want.packets());
        assert_eq!(bufs.anc.packets()[0].user_data.as_ptr(), p0);
        assert_eq!(bufs.anc.packets()[1].user_data.as_ptr(), p1);
    }
}

#[test]
fn timecode_counts_at_sixty() {
    let tc = expected_timecode(0);
    assert_eq!((tc.hours, tc.minutes, tc.seconds, tc.frames), (0, 0, 0, 0));
    let tc = expected_timecode(59);
    assert_eq!(tc.frames, 59);
    let tc = expected_timecode(60);
    assert_eq!((tc.seconds, tc.frames), (1, 0));
    let tc = expected_timecode(216_000 * 24 + 3600 * 61 + 60 * 7 + 5);
    assert_eq!((tc.hours, tc.minutes, tc.seconds, tc.frames), (1, 1, 7, 5));
    assert!(!tc.drop_frame);
}

#[test]
fn rejects_bad_specs() {
    let mut s = spec(PixelLayout::Planar16, 2, true);
    s.raster.width = 100;
    assert!(matches!(
        SimInput::new(s),
        Err(IoError::UnsupportedFormat(_))
    ));
    let mut s = spec(PixelLayout::Planar16, 2, true);
    s.raster.width = 60;
    assert!(matches!(
        SimInput::new(s),
        Err(IoError::UnsupportedFormat(_))
    ));
    let s = spec(PixelLayout::Planar16, 17, true);
    assert!(matches!(SimInput::new(s), Err(IoError::Device(_))));
    // Wrong buffer layout or size is an error.
    let s = spec(PixelLayout::Planar16, 2, true);
    let mut input = SimInput::new(s).unwrap();
    let mut bufs = Bufs::new(&s);
    assert!(matches!(
        input.capture(bufs.frame(PixelLayout::V210), Duration::ZERO),
        Err(IoError::Device(_))
    ));
    let mut tiny = vec![0u8; 10];
    let mut audio = vec![0i32; 801 * 2];
    let mut anc = AncBuf::with_capacity(ANC_MAX_PACKETS);
    assert!(matches!(
        input.capture(
            FrameBufMut {
                layout: s.layout,
                video: &mut tiny,
                audio: &mut audio,
                anc: &mut anc,
            },
            Duration::ZERO,
        ),
        Err(IoError::Device(_))
    ));
    assert_eq!(
        input.frames_delivered(),
        0,
        "a failed capture delivers nothing"
    );
}

#[test]
fn scripted_faults_keep_the_anc_payloads() {
    // A11: no signal / wrong format clear the pool's count only; the
    // payload buffers in use before the fault are the ones after it.
    let s = spec(PixelLayout::Planar16, 2, true);
    let script = FaultScript {
        no_signal: vec![(1, 3)],
        wrong_format: vec![(4, 5)],
        timeout: vec![],
        end_at: None,
    };
    let mut input = Scripted::new(SimInput::new(s).unwrap(), script);
    let mut bufs = Bufs::new(&s);
    input.capture(bufs.frame(s.layout), Duration::ZERO).unwrap();
    let ptrs: Vec<*const u8> = bufs
        .anc
        .packets()
        .iter()
        .map(|p| p.user_data.as_ptr())
        .collect();
    for n in 1..8u64 {
        input.capture(bufs.frame(s.layout), Duration::ZERO).unwrap();
        // Ranges are half-open: frames 1, 2 (no signal) and 4 (wrong
        // format) are faulted, 3 is a clean frame between the two faults.
        if matches!(n, 1 | 2 | 4) {
            assert!(bufs.anc.is_empty(), "frame {n}");
        } else {
            assert_eq!(bufs.anc.len(), 2, "frame {n}");
            for (p, ptr) in bufs.anc.packets().iter().zip(&ptrs) {
                assert_eq!(p.user_data.as_ptr(), *ptr, "frame {n} reallocated");
            }
        }
        assert_eq!(bufs.anc.capacity(), ANC_MAX_PACKETS);
    }
}

#[test]
fn scripted_ranges_and_frame_advance() {
    let s = spec(PixelLayout::Planar16, 2, true);
    let script = FaultScript {
        no_signal: vec![(3, 5)],
        wrong_format: vec![(7, 8)],
        timeout: vec![(9, 11)],
        end_at: Some(14),
    };
    let mut input = Scripted::new(SimInput::new(s).unwrap(), script.clone());
    assert_eq!(input.format(), format_for(s.raster));
    assert!(input.audio_format().is_some());
    let mut bufs = Bufs::new(&s);
    let mut inner_count = 0u64;
    for n in 0..14u64 {
        assert_eq!(input.frames_seen(), n);
        let r = input.capture(bufs.frame(s.layout), Duration::from_millis(1));
        let faulted = script.is_faulted(n);
        match n {
            3 | 4 => {
                let info = r.unwrap();
                assert_eq!(info.signal, SignalStatus::NoSignal);
                assert_eq!(info.audio_samples, 0);
                assert_eq!(info.device_sequence, n);
                assert_eq!(info.timecode, None);
                assert!(bufs.anc.is_empty());
                assert!(faulted);
            }
            7 => {
                let info = r.unwrap();
                assert_eq!(info.signal, SignalStatus::WrongFormat(wrong_format()));
                assert_eq!(info.audio_samples, 0);
                assert_eq!(info.device_sequence, n);
                assert!(bufs.anc.is_empty());
                assert!(faulted);
            }
            9 | 10 => {
                assert_eq!(r, Err(IoError::Timeout));
                assert!(faulted);
            }
            _ => {
                let info = r.unwrap();
                assert_eq!(info.signal, SignalStatus::Valid);
                assert_eq!(info.device_sequence, n, "outer count, not the inner's");
                // The inner input numbers its own frames; the picture code
                // is the inner's count.
                assert_eq!(
                    frame_code(&bufs.video, s.layout, s.raster),
                    Some(inner_count)
                );
                assert_eq!(n - script.faulted_before(n), inner_count);
                assert_eq!(bufs.anc.len(), 2);
                inner_count += 1;
                assert!(!faulted);
            }
        }
        assert_eq!(input.inner().frames_delivered(), inner_count);
    }
    assert_eq!(inner_count, 14 - 5);
    assert_eq!(script.faulted_before(0), 0);
    assert_eq!(script.faulted_before(4), 1);
    assert_eq!(script.faulted_before(100), 5);
    // Overlapping ranges count each frame once.
    let overlap = FaultScript {
        no_signal: vec![(2, 6)],
        wrong_format: vec![(4, 8)],
        timeout: vec![(7, 9), (20, 30)],
        end_at: None,
    };
    assert_eq!(overlap.faulted_before(9), 7);
    assert_eq!(overlap.faulted_before(25), 12);
    assert_eq!(
        input.capture(bufs.frame(s.layout), Duration::ZERO),
        Err(IoError::EndOfStream)
    );
    assert_eq!(
        input.capture(bufs.frame(s.layout), Duration::ZERO),
        Err(IoError::EndOfStream)
    );
    assert_eq!(input.frames_seen(), 14);
    assert_eq!(input.script(), &script);
    let wf = wrong_format();
    assert_eq!((wf.raster.width, wf.raster.height), (1280, 720));
}

#[test]
fn default_script_is_transparent() {
    let s = spec(PixelLayout::V210, 0, false);
    let mut input = Scripted::new(SimInput::new(s).unwrap(), FaultScript::default());
    let mut bufs = Bufs::new(&s);
    for n in 0..20u64 {
        let info = input.capture(bufs.frame(s.layout), Duration::ZERO).unwrap();
        assert_eq!(info.device_sequence, n);
        assert_eq!(frame_code(&bufs.video, s.layout, s.raster), Some(n));
    }
}
