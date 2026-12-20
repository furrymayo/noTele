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
    let stop = AtomicBool::new(false);
    let mut opts = RunOptions::new(&prefix, ch);
    opts.faults = faults;
    opts.stale_after = Duration::from_secs(600);
    opts.scene = scene_graphics.map(|g| scene(1, g, Vec::new()));
    opts.matte_for = Some(Box::new(move |_| Some(matte.clone())));
    opts.on_record = Some(Box::new(move |r| {
        let _ = tx.send(*r);
    }));
    std::thread::scope(|s| {
        let mut p = pipeline(Some(map(0.005)), ImageLoader::new(None).unwrap());
        let stop = &stop;
        let render = s.spawn(move || run(&mut p, opts, stop));
        let base = now().0 + if clock == Clock::Virtual { LEAD_NS } else { 0 };
        let mut seen = Vec::with_capacity(frames as usize);
        let mut next_real = now().0;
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
            let rec = rx
                .recv_timeout(Duration::from_secs(120))
                .unwrap_or_else(|_| panic!("the render never recorded frame {n}"));
            assert_eq!(rec.frame, n, "the render took another frame");
            assert_eq!(rec.captured_at, captured_at);
            let core = owner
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
                });
            seen.push(Seen { rec, core });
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
    assert_eq!(o.summary.frames_not_taken, 0);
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
    assert_core_mixes_only_on_time_commits(&o);
    let f = &o.frames;
    let entry_at = f[MISS.1 as usize].rec.captured_at;
    let held = |s: &Seen| s.rec.captured_at > entry_at && s.rec.captured_at < entry_at + HOLD_NS;
    for s in f {
        let n = s.rec.frame;
        let want = if (MISS.0..=MISS.1).contains(&n) {
            outcome::SKIPPED_LATE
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
    assert_eq!(count(&o, outcome::DEGRADED), hold_frames);
    assert_eq!(o.summary.degraded_entries, 1);
    assert!(
        o.summary.alarms.iter().any(|a| a.contains("degraded")),
        "{:?}",
        o.summary.alarms
    );
    // Every frame from the first miss to the end of the hold went out
    // clean, and the graphic was on just before.
    let sums: Vec<u64> = f.iter().map(|s| *s.core.as_ref().unwrap_or(&0)).collect();
    let resume = (MISS.1 + 1) as usize + hold_frames;
    assert!(sums[MISS.0 as usize..resume].iter().all(|&s| s == 0));
    let steady = sums[MISS.0 as usize - 1];
    assert!(steady > 0, "the graphic was not on before the misses");
    // The re-show is the first show again: the same pre-roll (nothing
    // drawn) and the same fade-in, frame for frame.
    let first: Vec<u64> = sums[..MISS.0 as usize].to_vec();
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
/// deadline is never published, so every frame goes out clean; the third
/// miss degrades the render for a second.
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
    assert_eq!(
        count(&o, outcome::COMMITTED) + count(&o, outcome::COMMITTED_LATE),
        0
    );
    assert_eq!(
        count(&o, outcome::SKIPPED_LATE) + count(&o, outcome::DEGRADED),
        o.frames.len()
    );
    // Late from the start; degraded once three misses fall within a second
    // (the first frame may wait for the render's start-up), then every
    // frame captured within the hold is degraded.
    let first_held = o
        .frames
        .iter()
        .position(|s| s.rec.outcome == outcome::DEGRADED)
        .expect("never degraded");
    assert!(first_held >= 3, "degraded at frame {first_held}");
    for s in &o.frames[..first_held] {
        assert_eq!(
            s.rec.outcome,
            outcome::SKIPPED_LATE,
            "frame {}",
            s.rec.frame
        );
    }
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
    assert!(o.summary.degraded_entries >= 1);
    // Control: no fault, no graphics (fast on any GPU) - on-time commits.
    let c = drive(Clock::Real, 40, None, Faults::NONE);
    assert_core_mixes_only_on_time_commits(&c);
    assert!(
        count(&c, outcome::COMMITTED) > 0,
        "nothing committed on time without faults"
    );
}
