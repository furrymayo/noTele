//! [`super::super::run`] over the real rings (SPEC §5.3, §5.4, §15 R2;
//! review r1 F2/F3). A test video core publishes the frame ring and reads
//! the layer ring for each frame the way the core does
//! (`LayerRingOwner::read_with` at the frame's deadline: a layer committed
//! after it, or for another frame, is never mixed). The core paces the
//! render one frame at a time (it publishes the next frame once the render
//! has recorded the last, `RunOptions::on_record`), so the outcome does not
//! depend on the host's speed:
//!
//! - virtual clock: capture stamps far ahead of the real clock, so every
//!   frame meets its deadline however slow the GPU (lavapipe in CI); late
//!   frames are scripted misses ([`FaultKind::Miss`]). Used for the
//!   degraded state and its re-show.
//! - real clock: capture stamps are the publish time, and faults wait past
//!   the real deadline ([`FaultKind::PastDeadline`], [`FaultKind::AtCommit`]).
//!   Used for the clock paths.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use notele_core::ChannelId;
use notele_core::time::{FrameId, MonoNs, RunId, Stage};
use notele_core::video::PixelLayout;
use notele_ipc::frame_ring::FRAME_RING_SLOTS;
use notele_ipc::{
    FrameMeta, FrameRingSpec, FrameRingWriter, InputSignal, LayerRingOwner, ReadMiss, ShmNames, now,
};

use super::super::degraded::{HOLD_NS, WINDOW_NS};
use super::super::records::{FrameRecord, budget_us, outcome};
use super::super::{FaultKind, Faults, RunOptions, RunSummary, layer_spec, run};
use super::*;
use crate::compositor::layer::TILE_BYTES;

/// 59.94 Hz.
const PERIOD_NS: u64 = 16_683_350;
/// How far the virtual clock leads the real one.
const LEAD_NS: u64 = 1_000_000_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Clock {
    Virtual,
    Real,
}

/// One frame as the render recorded it and the core saw it.
#[derive(Clone, Debug)]
struct Seen {
    rec: FrameRecord,
    /// The core's read at the deadline: the layer's byte sum, or the miss
    /// (the frame goes out clean).
    core: Result<u64, ReadMiss>,
}

struct Outcome {
    frames: Vec<Seen>,
    summary: RunSummary,
}

fn prefix() -> String {
    use std::sync::atomic::AtomicU32;
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("r{}{n}", std::process::id() % 100_000)
}

/// Runs the render over `frames` frames of the fixture with `scene`
/// (`None`: no graphics) and `faults`.
fn drive(
    clock: Clock,
    frames: u64,
    scene_graphics: Option<Vec<Graphic>>,
    faults: Faults,
) -> Outcome {
    drive_with_stalls(clock, frames, scene_graphics, faults, &[])
}

/// The record a frame the render never took gets here (not a render code).
const NOT_TAKEN: u8 = u8::MAX;

/// [`drive`] with render stalls: each `(p, g)` holds the render inside its
/// record of frame `p` while the core publishes `g` more frames, so the
/// render never takes them (review r2 F6); it is released once frame
/// `p + g + 1` is published and takes that one next.
fn drive_with_stalls(
    clock: Clock,
    frames: u64,
    scene_graphics: Option<Vec<Graphic>>,
    faults: Faults,
    stalls: &[(u64, u64)],
) -> Outcome {
    let ch = ChannelId(0);
    let raster = ImageSize {
        width: W,
        height: H,
    };
    let prefix = prefix();
    let names = ShmNames::new(&prefix).unwrap();
    let run_id = RunId(7);
    let mut writer = FrameRingWriter::create(
        &names.frame_ring(ch),
        FrameRingSpec {
            channel: ch,
            layout: PixelLayout::Planar16,
            raster,
            slots: FRAME_RING_SLOTS,
            audio_capacity: 0,
            anc_capacity: 0,
        },
        run_id,
    )
    .unwrap();
    writer.set_unlink_on_drop(true);
    let mut owner = LayerRingOwner::create(
        &names.layer_ring(ch),
        layer_spec(ch, raster).unwrap(),
        run_id,
    )
    .unwrap();
    owner.set_unlink_on_drop(true);
    let deadline_ns = u64::from(budget_us(Stage::LayerDeadline).unwrap()) * 1_000;
    let fx = Frames::new();
    let mut picture = Vec::new();
    for plane in [&fx.y, &fx.cb, &fx.cr] {
        for s in plane.iter() {
            picture.extend_from_slice(&s.to_le_bytes());
        }
    }
    let matte: Arc<[u16]> = fx.matte.clone().into();
    let (tx, rx) = mpsc::channel::<FrameRecord>();
    let (go_tx, go_rx) = mpsc::channel::<()>();
    let stall_at: Vec<u64> = stalls.iter().map(|s| s.0).collect();
    let stop = AtomicBool::new(false);
    let mut opts = RunOptions::new(&prefix, ch);
    opts.faults = faults;
    opts.stale_after = Duration::from_secs(600);
    opts.scene = scene_graphics.map(|g| scene(1, g, Vec::new()));
    opts.matte_for = Some(Box::new(move |_| Some(matte.clone())));
    opts.on_record = Some(Box::new(move |r| {
        let _ = tx.send(*r);
        if stall_at.contains(&r.frame) {
            // The render stalls here until the core says go.
            let _ = go_rx.recv_timeout(Duration::from_secs(120));
        }
    }));
    std::thread::scope(|s| {
        let mut p = pipeline(Some(map(0.005)), ImageLoader::new(None).unwrap());
        let stop = &stop;
        let render = s.spawn(move || run(&mut p, opts, stop));
        let base = now().0 + if clock == Clock::Virtual { LEAD_NS } else { 0 };
        let mut seen = Vec::with_capacity(frames as usize);
        let mut next_real = now().0;
        // Frames still to publish while the render is stalled, then the
        // release once the frame after them is published.
        let (mut gap_left, mut release) = (0u64, false);
        let mut read_core = |n: u64, captured_at: u64| {
            owner
                .read_with(FrameId(n), MonoNs(captured_at + deadline_ns), |v| {
                    let mut tile = vec![0u8; TILE_BYTES];
                    let mut sum = 0u64;
                    for t in v.info().mask.iter() {
                        assert!(v.read_tile(t, &mut tile));
                        sum += tile.iter().map(|&b| u64::from(b)).sum::<u64>();
                    }
                    sum
                })
                .map(|(info, sum)| {
                    assert_eq!(info.frame, FrameId(n));
                    sum
                })
        };
        for n in 0..frames {
            let captured_at = match clock {
                Clock::Virtual => base + n * PERIOD_NS,
                Clock::Real => {
                    // Paced at the frame rate, stamped when published.
                    let t = now().0;
                    if t < next_real {
                        std::thread::sleep(Duration::from_nanos(next_real - t));
                    }
                    next_real = next_real.max(now().0) + PERIOD_NS;
                    now().0
                }
            };
            writer
                .publish(
                    &FrameMeta {
                        frame: FrameId(n),
                        captured_at: MonoNs(captured_at),
                        device_sequence: n,
                        timecode: None,
                        signal: InputSignal::Valid,
                        source_bit_depth: 10,
                        audio_samples: 0,
                    },
                    Some(&picture),
                    &[],
                    &[],
                )
                .unwrap();
            if gap_left > 0 {
                // The render is stalled: it never takes this frame, so the
                // core finds no layer at the deadline and sends it clean.
                gap_left -= 1;
                release = gap_left == 0;
                seen.push(Seen {
                    rec: FrameRecord {
                        frame: n,
                        captured_at,
                        outcome: NOT_TAKEN,
                        ..FrameRecord::default()
                    },
                    core: read_core(n, captured_at),
                });
                continue;
            }
            if std::mem::take(&mut release) {
                go_tx.send(()).unwrap();
            }
            let rec = rx
                .recv_timeout(Duration::from_secs(120))
                .unwrap_or_else(|_| panic!("the render never recorded frame {n}"));
            assert_eq!(rec.frame, n, "the render took another frame");
            assert_eq!(rec.captured_at, captured_at);
            if let Some(&(_, g)) = stalls.iter().find(|s| s.0 == n) {
                gap_left = g;
                release = g == 0;
            }
            let core = read_core(n, captured_at);
            seen.push(Seen { rec, core });
        }
        if release || gap_left > 0 {
            let _ = go_tx.send(());
        }
        stop.store(true, Ordering::Release);
        let summary = render.join().unwrap().unwrap();
        Outcome {
            frames: seen,
            summary,
        }
    })
}

/// The invariant of every run: the core mixes a frame's layer exactly when
/// the render committed it on time; everything else goes out clean.
fn assert_core_mixes_only_on_time_commits(o: &Outcome) {
    for s in &o.frames {
        let on_time = s.rec.outcome == outcome::COMMITTED;
        assert_eq!(
            s.core.is_ok(),
            on_time,
            "frame {}: outcome {} core {:?}",
            s.rec.frame,
            outcome::name(s.rec.outcome),
            s.core
        );
    }
    let not_taken = o.frames.iter().filter(|s| s.rec.outcome == NOT_TAKEN);
    assert_eq!(o.summary.frames_not_taken, not_taken.count() as u64);
}

fn count(o: &Outcome, code: u8) -> usize {
    o.frames.iter().filter(|s| s.rec.outcome == code).count()
}

/// F2 (SPEC §5.4, §15 R2): three late frames within one second put the
/// render in degraded: graphics off for one second (every frame clean),
/// then back through the normal pre-roll and fade-in, exactly as at the
/// first show. Frames 0..60 are the committing control.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_run_three_misses_degrade_for_one_second_then_the_normal_fade_in() {
    const MISS: (u64, u64) = (60, 62);
    const N: u64 = 230;
    let o = drive(
        Clock::Virtual,
        N,
        Some(vec![colour_area()]),
        Faults::every(FaultKind::Miss, MISS),
    );
    assert_one_degrade_then_the_first_show_again(&o, MISS, &[outcome::SKIPPED_LATE; 3]);
}

/// F6 (review r2; SPEC §5.4, §15 R2): a render stall is misses too. The
/// render stalls for three frame periods after frame 59, so it never takes
/// frames 60-62 and the core sends them clean: three misses within a second
/// degrade the render, the frame it takes after the stall (63) is held with
/// the rest of the second, and the graphic comes back through the normal
/// pre-roll and fade-in, not straight back at full. Fails with the
/// not-taken frames uncounted (frame 63 is committed with the graphic on).
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_run_a_three_frame_render_stall_degrades_then_the_normal_fade_in() {
    const GAP: (u64, u64) = (60, 62);
    let o = drive_with_stalls(
        Clock::Virtual,
        230,
        Some(vec![colour_area()]),
        Faults::NONE,
        &[(GAP.0 - 1, GAP.1 - GAP.0 + 1)],
    );
    assert_eq!(o.summary.frames_not_taken, 3);
    assert_eq!(o.frames[63].rec.outcome, outcome::DEGRADED, "frame 63");
    assert_one_degrade_then_the_first_show_again(&o, GAP, &[NOT_TAKEN; 3]);
}

/// F6: one or two frames not taken never degrade on their own, and the
/// graphic is back unchanged on the next frame; but they count, so two
/// frames not taken and one late frame within a second degrade. Fails with
/// the not-taken frames uncounted (the second run never degrades).
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_run_a_one_or_two_frame_stall_degrades_only_with_a_third_miss() {
    // Frames 60-61 not taken, then (1.5 s later) frame 150.
    let o = drive_with_stalls(
        Clock::Virtual,
        200,
        Some(vec![colour_area()]),
        Faults::NONE,
        &[(59, 2), (149, 1)],
    );
    assert_core_mixes_only_on_time_commits(&o);
    assert_eq!(o.summary.frames_not_taken, 3);
    assert_eq!(o.summary.degraded_entries, 0);
    assert_eq!(count(&o, outcome::DEGRADED), 0);
    let sums: Vec<u64> = o
        .frames
        .iter()
        .map(|s| *s.core.as_ref().unwrap_or(&0))
        .collect();
    assert!(sums[59] > 0);
    assert_eq!((sums[60], sums[61], sums[150]), (0, 0, 0));
    assert_eq!(sums[62], sums[59], "not straight back after two");
    assert_eq!(sums[151], sums[59], "not straight back after one");
    // Two not taken and one late within a second: degraded from frame 62.
    let d = drive_with_stalls(
        Clock::Virtual,
        200,
        Some(vec![colour_area()]),
        Faults::every(FaultKind::Miss, (62, 62)),
        &[(59, 2)],
    );
    assert_one_degrade_then_the_first_show_again(
        &d,
        (60, 62),
        &[NOT_TAKEN, NOT_TAKEN, outcome::SKIPPED_LATE],
    );
}

/// One degraded entry at the last of the `misses` frames (each missed with
/// its outcome in `codes`): every frame captured within the following second is held clean,
/// then the graphic comes back exactly as at the first show (frames from 0).
fn assert_one_degrade_then_the_first_show_again(o: &Outcome, misses: (u64, u64), codes: &[u8]) {
    assert_eq!(codes.len() as u64, misses.1 - misses.0 + 1);
    assert_core_mixes_only_on_time_commits(o);
    let f = &o.frames;
    let entry_at = f[misses.1 as usize].rec.captured_at;
    let held = |s: &Seen| s.rec.captured_at > entry_at && s.rec.captured_at < entry_at + HOLD_NS;
    for s in f {
        let n = s.rec.frame;
        let want = if (misses.0..=misses.1).contains(&n) {
            codes[(n - misses.0) as usize]
        } else if held(s) {
            outcome::DEGRADED
        } else {
            outcome::COMMITTED
        };
        assert_eq!(
            s.rec.outcome,
            want,
            "frame {n}: {}",
            outcome::name(s.rec.outcome)
        );
    }
    let hold_frames = f.iter().filter(|s| held(s)).count();
    assert_eq!(hold_frames, 59, "one second of 59.94 Hz frames");
    assert_eq!(count(o, outcome::DEGRADED), hold_frames);
    assert_eq!(o.summary.frames_degraded, hold_frames as u64);
    assert_eq!(o.summary.degraded_entries, 1);
    assert!(
        o.summary.alarms.iter().any(|a| a.contains("degraded")),
        "{:?}",
        o.summary.alarms
    );
    // Every frame from the first miss to the end of the hold went out
    // clean, and the graphic was on just before.
    let sums: Vec<u64> = f.iter().map(|s| *s.core.as_ref().unwrap_or(&0)).collect();
    let resume = (misses.1 + 1) as usize + hold_frames;
    assert!(sums[misses.0 as usize..resume].iter().all(|&s| s == 0));
    let steady = sums[misses.0 as usize - 1];
    assert!(steady > 0, "the graphic was not on before the misses");
    // The re-show is the first show again: the same pre-roll (nothing
    // drawn) and the same fade-in, frame for frame.
    let first: Vec<u64> = sums[..misses.0 as usize].to_vec();
    let again: Vec<u64> = sums[resume..resume + first.len()].to_vec();
    assert_eq!(again, first, "the re-show differs from the first show");
    let fading = first.iter().filter(|&&s| s > 0 && s < steady).count();
    assert!(
        fading >= 5,
        "no fade-in ({fading} partial frames): {first:?}"
    );
    let on = first.iter().position(|&s| s > 0).expect("never shown");
    assert!(on >= 10, "shown at frame {on}, before the gate's pre-roll");
    // Steady once the fade-in is over (within the sport's fade-in frames).
    let fade_in = GateThresholds::for_limit(COURT_LIMIT_M).fade_in_frames as usize;
    assert!(
        first[on + fade_in..].iter().all(|&s| s == steady),
        "{first:?}"
    );
}

/// Two misses never degrade: each missed frame goes out clean on its own
/// and the next frame carries the graphic again, unchanged.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_run_two_misses_are_two_clean_frames_and_no_degrade() {
    let o = drive(
        Clock::Virtual,
        90,
        Some(vec![colour_area()]),
        Faults::every(FaultKind::Miss, (60, 61)),
    );
    assert_core_mixes_only_on_time_commits(&o);
    assert_eq!(o.summary.degraded_entries, 0);
    assert_eq!(count(&o, outcome::DEGRADED), 0);
    assert_eq!(count(&o, outcome::SKIPPED_LATE), 2);
    let sums: Vec<u64> = o
        .frames
        .iter()
        .map(|s| *s.core.as_ref().unwrap_or(&0))
        .collect();
    assert!(sums[59] > 0);
    assert_eq!((sums[60], sums[61]), (0, 0));
    assert_eq!(sums[62], sums[59], "the graphic did not come straight back");
}

/// F3 (SPEC §5.3) on the real clock: every frame finishing past its layer
/// deadline is never published, so every frame goes out clean. Late from the
/// first frame, the render never committed, so its misses do not degrade it
/// (D-068 k: start-up misses do not count); late from frame 20, after it has
/// committed, the third miss degrades it for a second (R2 unchanged).
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_run_every_frame_past_its_deadline_goes_out_clean() {
    let o = drive(
        Clock::Real,
        90,
        Some(vec![colour_area()]),
        Faults::every(FaultKind::PastDeadline, (0, u64::MAX)),
    );
    assert_core_mixes_only_on_time_commits(&o);
    assert!(o.frames.iter().all(|s| s.core.is_err()));
    assert_eq!(count(&o, outcome::SKIPPED_LATE), o.frames.len());
    assert_eq!(o.summary.degraded_entries, 0, "start-up misses degraded");
    // Late from frame 20, after on-time commits (no graphics: fast on any GPU).
    const FROM: u64 = 20;
    let o = drive(
        Clock::Real,
        90,
        None,
        Faults::every(FaultKind::PastDeadline, (FROM, u64::MAX)),
    );
    assert_core_mixes_only_on_time_commits(&o);
    assert!(
        o.frames[..FROM as usize]
            .iter()
            .any(|s| s.rec.outcome == outcome::COMMITTED),
        "nothing committed on time before the faults"
    );
    let late = &o.frames[FROM as usize..];
    assert!(late.iter().all(|s| s.core.is_err()));
    assert_eq!(
        late.iter()
            .filter(|s| s.rec.outcome == outcome::SKIPPED_LATE || s.rec.outcome == outcome::DEGRADED)
            .count(),
        late.len()
    );
    // Degraded once three misses fall within a second, then every frame
    // captured within the hold is degraded.
    let first_held = o
        .frames
        .iter()
        .position(|s| s.rec.outcome == outcome::DEGRADED)
        .expect("never degraded");
    assert!(
        first_held >= FROM as usize + 3,
        "degraded at frame {first_held}"
    );
    let entry_at = o.frames[first_held - 1].rec.captured_at;
    assert!(entry_at - o.frames[first_held - 3].rec.captured_at < WINDOW_NS);
    for s in &o.frames[first_held..] {
        if s.rec.captured_at < entry_at + HOLD_NS {
            assert_eq!(s.rec.outcome, outcome::DEGRADED, "frame {}", s.rec.frame);
        }
    }
    assert!(o.summary.degraded_entries >= 1);
}

/// F3 on the real clock: a layer that passed the deadline check but was
/// committed after the deadline is counted late and refused by the video
/// core's own clock (`ReadMiss::Late`): the frame goes out clean. Control:
/// the same run without the fault commits on time and is mixed.
#[test]
#[ignore = "needs a GPU adapter"]
fn gpu_run_a_layer_committed_after_its_deadline_is_refused_by_the_core() {
    let o = drive(
        Clock::Real,
        40,
        None,
        Faults::every(FaultKind::AtCommit, (0, u64::MAX)),
    );
    assert_core_mixes_only_on_time_commits(&o);
    let late = count(&o, outcome::COMMITTED_LATE);
    assert!(late >= 1, "{late} committed late");
    for s in &o.frames {
        if s.rec.outcome == outcome::COMMITTED_LATE {
            assert_eq!(s.core, Err(ReadMiss::Late), "frame {}", s.rec.frame);
            assert!(s.rec.publish_done > s.rec.captured_at);
        }
    }
    // Never committed on time: its misses are start-up misses (D-068 k).
    assert_eq!(o.summary.degraded_entries, 0);
    // Committed late from frame 20, after on-time commits: R2 degrades.
    let d = drive(
        Clock::Real,
        60,
        None,
        Faults::every(FaultKind::AtCommit, (20, u64::MAX)),
    );
    assert_core_mixes_only_on_time_commits(&d);
    assert!(d.summary.degraded_entries >= 1);
    // Control: no fault, no graphics (fast on any GPU) - on-time commits.
    let c = drive(Clock::Real, 40, None, Faults::NONE);
    assert_core_mixes_only_on_time_commits(&c);
    assert!(
        count(&c, outcome::COMMITTED) > 0,
        "nothing committed on time without faults"
    );
}
