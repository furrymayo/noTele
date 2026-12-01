//! T-IPC stress checks (docs/ACCEPTANCE.md T-IPC; card M4-01). `#[ignore]`d
//! in a plain `cargo test`; run in release:
//!
//! ```text
//! cargo test -p notele-ipc --release -- --ignored --test-threads=1 stress
//! ```
//!
//! With `NOTELE_IPC_METRICS=<dir>` each test also writes `<dir>/<test>.txt`,
//! one `name=value` per line; `scripts/ci-local.sh` turns them into the
//! T-IPC report. Timing values are whatever host runs them (a developer box
//! or a CI runner): they show that no reader or peer makes a producer wait,
//! not how fast the target machine is.
//!
//! The checks:
//! - frame ring: a writer at full speed with readers that copy the oldest
//!   and the newest slots; every copy that was accepted is verified byte by
//!   byte against the frame it claims to be, and torn copies must have been
//!   detected (`frame_torn_accepted == 0`, `frame_torn_detected > 0`);
//! - frame ring: the writer's publish times alone and with a reader stalled
//!   inside a slot copy (the stalled reader must not slow the writer);
//! - layer ring: the same verification for a render committing every 20 µs
//!   and the video core reading the oldest and newest layers;
//! - messages: a sender to a peer that never reads keeps a bounded queue and
//!   never waits;
//! - a render process killed inside a layer slot: the video core outputs that
//!   frame clean and takes the next render's layers;
//! - version mismatch: a ring of another protocol version is refused.

use notele_core::ChannelId;
use notele_core::geometry::ImageSize;
use notele_core::time::{FrameId, MonoNs, RunId};
use notele_core::video::PixelLayout;
use notele_ipc::msg::{Conn, MsgKind};
use notele_ipc::sys::{Access, Mapping};
use notele_ipc::{
    Error, FrameBuf, FrameMeta, FrameRingReader, FrameRingSpec, FrameRingWriter, InputSignal,
    LayerRingOwner, LayerRingSpec, LayerRingWriter, PROTOCOL_VERSION, ReadMiss, now,
};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// One frame period at 59.94 Hz, in nanoseconds (1001/60 ms).
const FRAME_NS: u64 = 16_683_333;

fn name(tag: &str) -> String {
    format!("/ts{}-{tag}", std::process::id() % 1_000_000)
}

fn metrics(test: &str, kv: &[(&str, f64)]) {
    for (k, v) in kv {
        println!("{test}: {k}={v}");
    }
    if let Ok(dir) = std::env::var("NOTELE_IPC_METRICS") {
        let body: String = kv.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
        let path = std::path::Path::new(&dir).join(format!("{test}.txt"));
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, body)) {
            panic!("writing {}: {e}", path.display());
        }
    }
}

fn percentile(sorted: &[u64], p: f64) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let i = ((sorted.len() - 1) as f64 * p).round() as usize;
    sorted[i]
}

fn spec() -> FrameRingSpec {
    FrameRingSpec {
        channel: ChannelId(0),
        layout: PixelLayout::Planar16,
        // A 1920 x 64 strip: whole HD rows, small enough that three threads
        // fit on a CI runner.
        raster: ImageSize {
            width: 1920,
            height: 64,
        },
        slots: 16,
        audio_capacity: 4096,
        anc_capacity: 256,
    }
}

fn meta(n: u64) -> FrameMeta {
    FrameMeta {
        frame: FrameId(n),
        captured_at: MonoNs(n),
        device_sequence: n,
        timecode: None,
        signal: InputSignal::Valid,
        source_bit_depth: 10,
        audio_samples: 801,
    }
}

/// Frame `n`'s picture: its id in the first and last 8 bytes, a byte derived
/// from it everywhere else. A copy mixing two frames fails [`check_picture`].
fn fill_picture(buf: &mut [u8], n: u64) {
    let b = (n.wrapping_mul(31) % 251) as u8;
    buf.fill(b);
    let id = n.to_le_bytes();
    let len = buf.len();
    buf[..8].copy_from_slice(&id);
    buf[len - 8..].copy_from_slice(&id);
}

fn check_picture(buf: &[u8], n: u64) -> bool {
    let b = (n.wrapping_mul(31) % 251) as u8;
    let id = n.to_le_bytes();
    let len = buf.len();
    buf[..8] == id && buf[len - 8..] == id && buf[8..len - 8].iter().all(|&x| x == b)
}

/// Publishes `count` frames starting at `*next`, returning each publish's
/// duration in nanoseconds.
fn publish_run(w: &mut FrameRingWriter, next: &mut u64, count: usize, pic: &mut [u8]) -> Vec<u64> {
    let audio = [0u8; 3204];
    let mut d = Vec::with_capacity(count);
    for _ in 0..count {
        fill_picture(pic, *next);
        let t = Instant::now();
        if let Err(e) = w.publish(&meta(*next), Some(pic), &audio, &[]) {
            panic!("publish {next}: {e}");
        }
        d.push(t.elapsed().as_nanos() as u64);
        *next += 1;
    }
    d.sort_unstable();
    d
}

#[test]
#[ignore = "T-IPC stress; run with --release -- --ignored stress"]
fn stress_frame_ring_torn_reads_are_detected_and_discarded() {
    let n = name("ft");
    let s = spec();
    let mut w = FrameRingWriter::create(&n, s, RunId(1)).unwrap();
    w.set_unlink_on_drop(true);
    let stop = Arc::new(AtomicBool::new(false));
    let mut readers = Vec::new();
    for oldest in [false, true] {
        let (n, stop) = (n.clone(), stop.clone());
        readers.push(std::thread::spawn(move || {
            let mut r = FrameRingReader::open(&n).unwrap();
            let mut buf = FrameBuf::new(&s).unwrap();
            let (mut ok, mut bad, mut other) = (0u64, 0u64, 0u64);
            while !stop.load(Ordering::Relaxed) {
                let Some(latest) = r.latest() else { continue };
                // The oldest slot is the next one the writer overwrites.
                let want = if oldest {
                    FrameId(latest.0.saturating_sub(u64::from(s.slots) - 1))
                } else {
                    latest
                };
                match r.read(want, &mut buf) {
                    Ok(info) => {
                        ok += 1;
                        if info.meta.frame != want || !check_picture(&buf.picture, want.0) {
                            bad += 1;
                        }
                    }
                    Err(ReadMiss::Torn) => {}
                    Err(_) => other += 1,
                }
            }
            (ok, bad, other, r.torn_reads())
        }));
    }
    let mut pic = vec![0u8; w.picture_bytes()];
    let mut next = 0;
    let t0 = Instant::now();
    let mut frames = 0usize;
    while t0.elapsed() < Duration::from_secs(3) {
        publish_run(&mut w, &mut next, 1000, &mut pic);
        frames += 1000;
    }
    stop.store(true, Ordering::Relaxed);
    let (mut ok, mut bad, mut other, mut torn) = (0, 0, 0, 0);
    for h in readers {
        let (a, b, c, d) = h.join().unwrap();
        ok += a;
        bad += b;
        other += c;
        torn += d;
    }
    metrics(
        "frame_ring_torn",
        &[
            ("frame_frames_written", frames as f64),
            ("frame_reads_accepted", ok as f64),
            ("frame_torn_detected", torn as f64),
            ("frame_torn_accepted", bad as f64),
            ("frame_other_misses", other as f64),
        ],
    );
    assert_eq!(bad, 0, "an accepted copy did not match its frame");
    assert!(ok > 100, "readers accepted only {ok} copies");
    assert!(
        torn > 0,
        "no torn copy was provoked; the check proved nothing"
    );
}

#[test]
#[ignore = "T-IPC stress; run with --release -- --ignored stress"]
fn stress_frame_ring_writer_timing_unchanged_by_a_stalled_reader() {
    let n = name("fs");
    let s = spec();
    let mut w = FrameRingWriter::create(&n, s, RunId(1)).unwrap();
    w.set_unlink_on_drop(true);
    let mut pic = vec![0u8; w.picture_bytes()];
    let mut next = 0;
    const FRAMES: usize = 20_000;
    publish_run(&mut w, &mut next, 2_000, &mut pic); // warm up
    let alone = publish_run(&mut w, &mut next, FRAMES, &mut pic);

    // A reader that stalls inside a slot copy for 2 s (a process stopped or
    // descheduled mid-read).
    let (rn, entered) = (n.clone(), Arc::new(AtomicBool::new(false)));
    let entered2 = entered.clone();
    let stalled = std::thread::spawn(move || {
        let mut r = FrameRingReader::open(&rn).unwrap();
        let latest = r.latest().unwrap();
        r.read_with(latest, |_| {
            entered2.store(true, Ordering::Release);
            std::thread::sleep(Duration::from_secs(2));
        })
        .map(|_| ())
    });
    while !entered.load(Ordering::Acquire) {
        std::hint::spin_loop();
    }
    let t = Instant::now();
    let with_stall = publish_run(&mut w, &mut next, FRAMES, &mut pic);
    let during = t.elapsed();
    let stalled_result = stalled.join().unwrap();

    let (a50, a99, amax) = (
        percentile(&alone, 0.5),
        percentile(&alone, 0.99),
        *alone.last().unwrap(),
    );
    let (s50, s99, smax) = (
        percentile(&with_stall, 0.5),
        percentile(&with_stall, 0.99),
        *with_stall.last().unwrap(),
    );
    metrics(
        "frame_ring_stalled_reader",
        &[
            ("writer_publish_p50_ns_alone", a50 as f64),
            ("writer_publish_p99_ns_alone", a99 as f64),
            ("writer_publish_max_ns_alone", amax as f64),
            ("writer_publish_p50_ns_stalled_reader", s50 as f64),
            ("writer_publish_p99_ns_stalled_reader", s99 as f64),
            ("writer_publish_max_ns_stalled_reader", smax as f64),
            (
                "writer_p99_ratio_stalled_over_alone",
                s99 as f64 / a99.max(1) as f64,
            ),
            ("writer_frames_during_stall", FRAMES as f64),
            (
                "writer_ms_for_frames_during_stall",
                during.as_secs_f64() * 1e3,
            ),
            (
                "stalled_reader_copy_discarded",
                f64::from(u8::from(stalled_result == Err(ReadMiss::Torn))),
            ),
        ],
    );
    // The writer published all its frames while the reader sat inside a slot
    // (the stall lasts 2 s; the frames take far less), and the copy the
    // stalled reader made was discarded.
    assert!(during < Duration::from_secs(2), "writer waited: {during:?}");
    assert_eq!(stalled_result, Err(ReadMiss::Torn));
    // No single publish took a frame period: nothing it does can wait.
    assert!(
        smax < FRAME_NS,
        "a publish took {smax} ns with a stalled reader"
    );
}

#[test]
#[ignore = "T-IPC stress; run with --release -- --ignored stress"]
fn stress_layer_ring_torn_layers_are_never_applied() {
    let n = name("lt");
    let ls = LayerRingSpec {
        channel: ChannelId(0),
        slots: 8,
        tile_count: 300,
        tile_bytes: 4096,
        meta_capacity: 64,
    };
    let mut owner = LayerRingOwner::create(&n, ls, RunId(3)).unwrap();
    owner.set_unlink_on_drop(true);
    let committed = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(AtomicBool::new(false));
    let render = {
        let (n, committed, stop) = (n.clone(), committed.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut w = LayerRingWriter::attach(&n, &ls).unwrap();
            let mut tile = vec![0u8; ls.tile_bytes as usize];
            let mut f = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let started = Instant::now();
                let mut s = w.begin(RunId(3), FrameId(f)).unwrap();
                // A frame's set tiles and their bytes both derive from its id.
                for t in (f % 7..300).step_by(6) {
                    tile.fill((f.wrapping_mul(13) % 251) as u8);
                    tile[..8].copy_from_slice(&f.to_le_bytes());
                    s.write_tile(t as u32, &tile).unwrap();
                }
                s.set_meta(&f.to_le_bytes()).unwrap();
                s.commit(f).unwrap();
                committed.store(f + 1, Ordering::Release);
                f += 1;
                // One commit per 20 µs at most (800 times real time): an
                // unpaced render on a fast runner laps the 8 slots faster
                // than one copy, so nothing but the newest layer would ever
                // be read whole. The oldest slot still tears often.
                while started.elapsed() < Duration::from_micros(20) {
                    std::hint::spin_loop();
                }
            }
            f
        })
    };
    let (mut ok, mut bad, mut other) = (0u64, 0u64, 0u64);
    let t0 = Instant::now();
    let mut tile = vec![0u8; ls.tile_bytes as usize];
    let mut k = 0u64;
    while t0.elapsed() < Duration::from_secs(3) {
        let c = committed.load(Ordering::Acquire);
        if c == 0 {
            continue;
        }
        k += 1;
        // Mostly the oldest layer the ring still holds: the next overwritten.
        let want = FrameId((c - 1).saturating_sub(if k.is_multiple_of(4) { 0 } else { 7 }));
        let r = owner.read_with(want, MonoNs(u64::MAX), |v| {
            let f = want.0;
            let mut good = v.info().scene_revision == f;
            let expect: Vec<u32> = (f % 7..300).step_by(6).map(|t| t as u32).collect();
            good &= v.info().mask.iter().collect::<Vec<_>>() == expect;
            for t in expect {
                good &= v.read_tile(t, &mut tile)
                    && tile[..8] == f.to_le_bytes()
                    && tile[8..]
                        .iter()
                        .all(|&x| x == (f.wrapping_mul(13) % 251) as u8);
            }
            let mut m = [0u8; 8];
            good &= v.read_meta(&mut m) == 8 && m == f.to_le_bytes();
            good
        });
        match r {
            Ok((_, true)) => ok += 1,
            Ok((_, false)) => bad += 1,
            Err(ReadMiss::Torn) => {}
            Err(_) => other += 1,
        }
    }
    stop.store(true, Ordering::Relaxed);
    let frames = render.join().unwrap();
    let torn = owner.torn_reads();
    metrics(
        "layer_ring_torn",
        &[
            ("layer_frames_committed", frames as f64),
            ("layer_reads_accepted", ok as f64),
            ("layer_torn_detected", torn as f64),
            ("layer_torn_accepted", bad as f64),
            ("layer_other_misses", other as f64),
        ],
    );
    assert_eq!(bad, 0, "an applied layer did not match its frame");
    assert!(ok > 100, "only {ok} layers applied");
    assert!(
        torn > 0,
        "no torn layer was provoked; the check proved nothing"
    );
}

#[test]
#[ignore = "T-IPC stress; run with --release -- --ignored stress"]
fn stress_message_sender_never_waits_for_a_stalled_peer() {
    let (mut tx, rx) = Conn::pair().unwrap();
    let kinds = [
        MsgKind::POSE_ESTIMATE,
        MsgKind::GATE_STATUS,
        MsgKind::VIDEO_COUNTERS,
    ];
    let payload = vec![0x5a; 2048];
    const SENDS: usize = 100_000;
    let mut d = Vec::with_capacity(SENDS);
    let mut max_queue = 0;
    for i in 0..SENDS {
        let t = Instant::now();
        tx.send(kinds[i % kinds.len()], &payload).unwrap();
        d.push(t.elapsed().as_nanos() as u64);
        max_queue = max_queue.max(tx.queued());
    }
    d.sort_unstable();
    let s = tx.stats();
    metrics(
        "msg_stalled_peer",
        &[
            ("msg_sends", SENDS as f64),
            ("msg_send_p50_ns", percentile(&d, 0.5) as f64),
            ("msg_send_p99_ns", percentile(&d, 0.99) as f64),
            ("msg_send_max_ns", *d.last().unwrap() as f64),
            ("msg_max_queued", max_queue as f64),
            ("msg_superseded", s.superseded as f64),
        ],
    );
    drop(rx);
    // One message per kind plus one partly written, whatever the peer does.
    assert!(max_queue <= kinds.len() + 1, "queue grew to {max_queue}");
    assert!(s.superseded > 0);
    assert!(*d.last().unwrap() < FRAME_NS, "a send took a frame period");
}

/// Run as a child process by the next test: attaches to the layer ring as a
/// render, opens a slot, writes a tile and dies without committing.
#[test]
#[ignore = "child process of stress_render_killed_mid_slot"]
fn child_render_dies_mid_slot() {
    let Ok(n) = std::env::var("NOTELE_IPC_CHILD_RING") else {
        return;
    };
    let ls = layer_spec_small();
    let mut w = LayerRingWriter::attach(&n, &ls).unwrap();
    let mut s = w.begin(RunId(5), FrameId(1)).unwrap();
    s.write_tile(0, &[9; 64]).unwrap();
    std::process::abort();
}

fn layer_spec_small() -> LayerRingSpec {
    LayerRingSpec {
        channel: ChannelId(0),
        slots: 8,
        tile_count: 300,
        tile_bytes: 64,
        meta_capacity: 64,
    }
}

#[test]
#[ignore = "T-IPC stress; run with --release -- --ignored stress"]
fn stress_render_killed_mid_slot() {
    let n = name("lk");
    let ls = layer_spec_small();
    let mut owner = LayerRingOwner::create(&n, ls, RunId(5)).unwrap();
    owner.set_unlink_on_drop(true);
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "child_render_dies_mid_slot",
            "--ignored",
            "--nocapture",
        ])
        .env("NOTELE_IPC_CHILD_RING", &n)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(!status.success(), "the child render was meant to die");
    let far = MonoNs(u64::MAX);
    // The frame the dead render was writing goes out clean.
    let dead = owner.read_with(FrameId(1), far, |_| ()).map(|_| ());
    // A restarted render attaches and its next layer is used.
    let mut w = LayerRingWriter::attach(&n, &ls).unwrap();
    let mut s = w.begin(RunId(5), FrameId(2)).unwrap();
    s.write_tile(1, &[4; 64]).unwrap();
    s.commit(0).unwrap();
    let next = owner
        .read_with(FrameId(2), far, |v| {
            let mut t = [0u8; 64];
            v.read_tile(1, &mut t) && t == [4; 64]
        })
        .map(|(_, ok)| ok);
    // The slot the dead render left odd is reused cleanly 8 frames later.
    let mut s = w.begin(RunId(5), FrameId(9)).unwrap();
    s.write_tile(0, &[1; 64]).unwrap();
    s.commit(0).unwrap();
    let reused = owner.read_with(FrameId(9), far, |_| ()).is_ok();
    metrics(
        "render_killed_mid_slot",
        &[
            (
                "killed_slot_output_clean",
                f64::from(u8::from(dead == Err(ReadMiss::Busy))),
            ),
            (
                "next_render_layer_used",
                f64::from(u8::from(next == Ok(true))),
            ),
            ("killed_slot_reused", f64::from(u8::from(reused))),
        ],
    );
    assert_eq!(dead, Err(ReadMiss::Busy));
    assert_eq!(next, Ok(true));
    assert!(reused);
}

#[test]
#[ignore = "T-IPC stress; run with --release -- --ignored stress"]
fn stress_version_mismatch_refuses_to_attach() {
    let n = name("vm");
    let mut w = FrameRingWriter::create(&n, spec(), RunId(1)).unwrap();
    w.set_unlink_on_drop(true);
    assert!(FrameRingReader::open(&n).is_ok());
    // What a process built from another protocol version would find.
    let raw = Mapping::open(&n, Access::ReadWrite).unwrap();
    raw.write(8, &(PROTOCOL_VERSION + 1).to_le_bytes()).unwrap();
    let refused = matches!(
        FrameRingReader::open(&n),
        Err(Error::VersionMismatch { found, expected, .. })
            if found == PROTOCOL_VERSION + 1 && expected == PROTOCOL_VERSION
    );
    metrics(
        "version_mismatch",
        &[
            ("protocol_version", f64::from(PROTOCOL_VERSION)),
            ("version_mismatch_refused", f64::from(u8::from(refused))),
            ("clock_ns_sample_nonzero", f64::from(u8::from(now().0 > 0))),
        ],
    );
    assert!(refused);
}
