//! The render process (card M4-04, SPEC §3.1, §5.3, §9.4, §11.3, §13):
//! takes the newest captured frame from the frame ring, applies the scene
//! snapshot, keys, gates and draws, and publishes the layer to the layer
//! ring before the frame's layer deadline, or not at all.
//!
//! This card ships the fixed-pose path (SPEC §7.6, D-031 e): the pose comes
//! from the venue file ([`fixed::FixedShot::from_venue`]), every graphic's
//! confidence from the venue's floor e95 map (D-054). The predicted-pose
//! path (analysis estimates) is card M4-03's.
//!
//! Deadlines (SPEC §5.3, `notele_core::time::STAGE_DEADLINES_US`): a layer
//! that is ready after the frame's layer deadline is not published; a
//! commit that returns after it is counted (`committed_late`) and the video
//! core refuses it by its own clock (card M4-02). Either way the frame goes
//! out clean and the render moves to the newest frame: a late layer is
//! never applied to a later frame. The render never blocks the video core:
//! it only reads the frame ring and writes its own layer slots. After three
//! misses within one second (late frames, and frames never taken because
//! the render was busy or stalled) the render is degraded for one second
//! (SPEC §5.4, R2; [`degraded`]): graphics off, then back through the normal
//! gate pre-roll and fade-in. Misses before the run's first frame committed
//! by its deadline do not count toward that (D-068 k).
//!
//! Thresholds: the render gates at the venue sport's limit
//! ([`fixed::FixedShot::limit`]); thresholds from control can make the gate
//! stricter, never looser ([`fixed::no_looser_than`]).
//!
//! Every frame the render takes leaves a [`records::FrameRecord`] (SPEC
//! §17.1); images are loaded on a separate thread ([`images`]) and never on
//! the frame path.

pub mod degraded;
pub mod fixed;
pub mod images;
pub mod link;
pub mod pipeline;
pub mod records;
pub mod registered;
pub mod show;

#[cfg(test)]
mod gpu_tests;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use notele_core::ChannelId;
use notele_core::gate::GateThresholds;
use notele_core::geometry::ImageSize;
use notele_core::scene::SceneSnapshot;
use notele_core::time::{FrameId, MonoNs, Stage};
use notele_core::video::PixelLayout;
use notele_ipc::frame_ring::InputSignal;
use notele_ipc::rtmon::{FaultCell, RtReport};
use notele_ipc::scene::{GateReport, RenderHealth};
use notele_ipc::status::STATUS_COUNTERS;
use notele_ipc::{
    FrameRingReader, LayerRingSpec, LayerRingWriter, ProcessRole, ShmNames, StatusWriter, now,
};
use notele_matte::frame::{FrameView, PlanarFrame, V210Frame};

use crate::compositor::TileLayer;
use crate::compositor::layer::{TILE_BYTES, TILE_WORDS, tile_grid};

use pipeline::Pipeline;
use records::{FrameRecord, outcome};

/// Scripted faults for the acceptance runs (T-LAYER) and the tests of the
/// deadline paths: on a fraction of the frames in `frames`, a delay at
/// `kind`'s point of the frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Faults {
    /// Fraction of frames faulted, `0..=1`.
    pub delay_fraction: f64,
    /// Largest delay; each faulted frame waits uniformly `0..=max`.
    pub delay_max: Duration,
    pub seed: u64,
    /// The frame ids (inclusive) faults may hit.
    pub frames: (u64, u64),
    pub kind: FaultKind,
}

/// Where a faulted frame loses its time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// Waits its delay after rendering, before the deadline check
    /// (T-LAYER's slow render).
    Delay,
    /// Waits until its layer deadline has passed, then its delay: late
    /// whatever the host's speed (skipped, never published).
    PastDeadline,
    /// Passes the deadline check, then waits until the deadline has passed
    /// and its delay before committing (a slow publish: committed late, and
    /// the video core must refuse it by its own clock).
    AtCommit,
    /// Declared late without waiting (a scripted miss): skipped, never
    /// published, counted as late. For tests whose host cannot keep real
    /// time (a software GPU); the wait-based kinds cover the clock paths.
    Miss,
}

impl Faults {
    pub const NONE: Faults = Faults {
        delay_fraction: 0.0,
        delay_max: Duration::ZERO,
        seed: 0,
        frames: (0, u64::MAX),
        kind: FaultKind::Delay,
    };

    /// T-LAYER's render delays: 0 to 40 ms on 1 % of frames.
    pub const T_LAYER: Faults = Faults {
        delay_fraction: 0.01,
        delay_max: Duration::from_millis(40),
        seed: 0x6e74_6c2d_6c61_7972,
        frames: (0, u64::MAX),
        kind: FaultKind::Delay,
    };

    /// Every frame in `frames` faulted by `kind`, 1 ms past the deadline
    /// for the wait-based kinds.
    pub const fn every(kind: FaultKind, frames: (u64, u64)) -> Faults {
        Faults {
            delay_fraction: 1.0,
            delay_max: Duration::from_millis(1),
            seed: 1,
            frames,
            kind,
        }
    }

    /// The scripted delay of frame `n` (deterministic in `seed` and `n`).
    pub fn delay_for(&self, n: u64) -> Duration {
        self.delayed(n).unwrap_or(Duration::ZERO)
    }

    /// `Some(delay)` when frame `n` is a faulted frame (the delay may be
    /// zero), `None` otherwise.
    pub fn delayed(&self, n: u64) -> Option<Duration> {
        if self.delay_fraction.is_nan()
            || self.delay_fraction <= 0.0
            || self.delay_max.is_zero()
            || n < self.frames.0
            || n > self.frames.1
        {
            return None;
        }
        let mut s = self.seed ^ n.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let a = unit(&mut s);
        if a >= self.delay_fraction {
            return None;
        }
        let b = unit(&mut s);
        Some(Duration::from_nanos(
            (b * self.delay_max.as_nanos() as f64) as u64,
        ))
    }
}

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn unit(state: &mut u64) -> f64 {
    (splitmix(state) >> 11) as f64 / (1u64 << 53) as f64
}

/// What [`run`] needs besides the pipeline.
pub struct RunOptions {
    pub shm_prefix: String,
    pub channel: ChannelId,
    /// Control's render socket; `None` runs on `scene` alone (tests, bench).
    pub control_socket: Option<PathBuf>,
    /// The scene to start with (before control sends one).
    pub scene: Option<SceneSnapshot>,
    /// Scripted scene changes (benches): each applied between frames once
    /// that many frames were taken.
    pub scenes: Vec<(u64, SceneSnapshot)>,
    pub thresholds: Option<GateThresholds>,
    pub faults: Faults,
    /// Stop after this many frames taken (`None`: until the video core stops).
    pub frames: Option<u64>,
    /// How long to wait for the video core's rings at start.
    pub attach_timeout: Duration,
    /// The frame ring not written for this long means the video core is
    /// gone: the render exits (the supervisor restarts both).
    pub stale_after: Duration,
    /// Records kept in memory for the summary (newest dropped past this).
    pub max_records: usize,
    /// Called with a frame's layer just before it is written to the layer
    /// ring, whether or not the video core then uses it (the bench checker
    /// must know every layer that could show). Not for production.
    #[allow(clippy::type_complexity, reason = "one hook")]
    pub on_publish: Option<Box<dyn FnMut(FrameId, &TileLayer) + Send>>,
    /// Each frame's matte for [`pipeline::MatteSource::Supplied`] (benches
    /// and tests on the synthetic suites' matte truth).
    #[allow(clippy::type_complexity, reason = "one hook")]
    pub matte_for: Option<Box<dyn FnMut(FrameId) -> Option<Arc<[u16]>> + Send>>,
    /// Every taken frame's record as it is made (tests and benches that
    /// pace the input to the render).
    #[allow(clippy::type_complexity, reason = "one hook")]
    pub on_record: Option<Box<dyn FnMut(&FrameRecord) + Send>>,
    /// The RT report control gets as `RENDER_RT` (D-075) before the
    /// monitor's first one (`None`: none is sent unless `rt_reports` has
    /// one).
    pub rt_initial: Option<RtReport>,
    /// The RT monitor's reports (on change and every second), read without
    /// blocking at the heartbeat; the newest goes to control.
    pub rt_reports: Option<mpsc::Receiver<RtReport>>,
    /// A qualification fault on the frame thread (`--fault-rt`, feature
    /// `fault-inject`; D-075): polled once per loop iteration.
    pub rt_fault: Option<Arc<FaultCell>>,
}

impl RunOptions {
    pub fn new(shm_prefix: &str, channel: ChannelId) -> RunOptions {
        RunOptions {
            shm_prefix: shm_prefix.to_owned(),
            channel,
            control_socket: None,
            scene: None,
            scenes: Vec::new(),
            thresholds: None,
            faults: Faults::NONE,
            frames: None,
            attach_timeout: Duration::from_secs(10),
            stale_after: Duration::from_secs(1),
            max_records: 216_000,
            on_publish: None,
            matte_for: None,
            on_record: None,
            rt_initial: None,
            rt_reports: None,
            rt_fault: None,
        }
    }
}

/// What a run did.
#[derive(Clone, Debug, Default)]
pub struct RunSummary {
    pub records: Vec<FrameRecord>,
    /// Frames captured while the render was busy with an earlier one (never
    /// taken; no layer, so they go out clean).
    pub frames_not_taken: u64,
    pub frames_taken: u64,
    pub counters: pipeline::PipelineCounters,
    pub alarms: Vec<String>,
    pub control_connects: u64,
    /// Times the render entered degraded (SPEC §5.4, R2).
    pub degraded_entries: u64,
    /// Taken frames that went out clean because the render was degraded
    /// (outcome `degraded`; card t_18ac951a).
    pub frames_degraded: u64,
    /// Frames committed by their deadline that showed every taken graphic
    /// at full gain ([`pipeline::all_taken_at_full_gain`]; status counter
    /// 9, D-068 j).
    pub frames_full: u64,
    /// The newest of those (status counter 10).
    pub last_full: Option<FrameId>,
    pub why_stopped: String,
}

/// The 10-bit luma of a raw picture of `layout` at `raster` (the frame
/// ring's bytes) into `out` (row-major): Planar16's Y plane decoded once,
/// V210 through [`luma_into`].
pub fn picture_luma_into(layout: PixelLayout, raster: ImageSize, bytes: &[u8], out: &mut Vec<u16>) {
    let n = (raster.width * raster.height) as usize;
    match layout {
        PixelLayout::Planar16 => {
            out.clear();
            out.extend(
                bytes[..(2 * n).min(bytes.len())]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes(*b)),
            );
        }
        PixelLayout::V210 => luma_into(
            &FrameView::V210(V210Frame {
                width: raster.width,
                height: raster.height,
                bytes,
            }),
            out,
        ),
    }
}

/// The render's 10-bit luma of `view` into `out` (row-major).
pub fn luma_into(view: &FrameView<'_>, out: &mut Vec<u16>) {
    let (w, h) = (view.width() as usize, view.height() as usize);
    out.clear();
    out.reserve(w * h);
    match view {
        FrameView::Planar16(p) => out.extend_from_slice(&p.y[..w * h]),
        FrameView::V210(v) => {
            let row_bytes = notele_matte::frame::v210_row_bytes(v.width);
            for r in 0..h {
                let row = &v.bytes[r * row_bytes..(r + 1) * row_bytes];
                let mut x = 0usize;
                for block in row.as_chunks::<16>().0 {
                    let word = |k: usize| {
                        u32::from_le_bytes([
                            block[4 * k],
                            block[4 * k + 1],
                            block[4 * k + 2],
                            block[4 * k + 3],
                        ])
                    };
                    let (w0, w1, w2, w3) = (word(0), word(1), word(2), word(3));
                    for y in [w0 >> 10, w1, w1 >> 20, w2 >> 10, w3, w3 >> 20] {
                        if x < w {
                            out.push((y & 0x3ff) as u16);
                        }
                        x += 1;
                    }
                    if x >= w {
                        break;
                    }
                }
            }
        }
    }
}

/// The view of a raw picture of `layout` at `raster`.
pub fn picture_view<'a>(
    layout: PixelLayout,
    raster: ImageSize,
    bytes: &'a [u8],
    planes: &'a mut Vec<u16>,
) -> FrameView<'a> {
    match layout {
        PixelLayout::V210 => FrameView::V210(V210Frame {
            width: raster.width,
            height: raster.height,
            bytes,
        }),
        PixelLayout::Planar16 => {
            let n = (raster.width * raster.height) as usize;
            planes.clear();
            planes.extend(
                bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|b| u16::from_le_bytes([b[0], b[1]])),
            );
            let (y, rest) = planes.split_at(n);
            let (cb, cr) = rest.split_at(n / 2);
            FrameView::Planar16(PlanarFrame {
                width: raster.width,
                height: raster.height,
                y,
                cb,
                cr,
            })
        }
    }
}

/// The layer ring shape this render writes (`raster` in whole tiles).
pub fn layer_spec(channel: ChannelId, raster: ImageSize) -> Result<LayerRingSpec, String> {
    let grid = tile_grid(raster).map_err(|e| e.to_string())?;
    Ok(LayerRingSpec {
        tile_count: grid.cols * grid.rows,
        tile_bytes: TILE_BYTES as u32,
        ..LayerRingSpec::house(channel, TILE_BYTES as u32)
    })
}

fn attach(
    opts: &RunOptions,
    raster: ImageSize,
    stop: &AtomicBool,
) -> Result<(FrameRingReader, LayerRingWriter), String> {
    let names = ShmNames::new(&opts.shm_prefix).map_err(|e| e.to_string())?;
    let spec = layer_spec(opts.channel, raster)?;
    let t0 = Instant::now();
    loop {
        let r = FrameRingReader::open(&names.frame_ring(opts.channel))
            .map_err(|e| e.to_string())
            .and_then(|r| {
                LayerRingWriter::attach(&names.layer_ring(opts.channel), &spec)
                    .map(|w| (r, w))
                    .map_err(|e| e.to_string())
            });
        match r {
            Ok((reader, writer)) => {
                let fs = reader.spec();
                if fs.raster != raster {
                    return Err(format!(
                        "frame ring is {}x{}, the fixed pose {}x{}",
                        fs.raster.width, fs.raster.height, raster.width, raster.height
                    ));
                }
                return Ok((reader, writer));
            }
            Err(e) if t0.elapsed() >= opts.attach_timeout || stop.load(Ordering::Acquire) => {
                return Err(format!("attaching to the video core's rings: {e}"));
            }
            Err(_) => std::thread::sleep(Duration::from_millis(20)),
        }
    }
}

/// The status block's counters (SPEC §13.3, §17.2): 0 frames taken, 1
/// committed by their deadline, 2 late (skipped or committed late), 3 not
/// taken, 4 images loaded, 5 images refused, 6 scene revisions applied, 7
/// degraded entries, 8 frames degraded, 9 frames committed by their
/// deadline with every taken graphic at full gain (at least one taken, no
/// fade in progress, none gated off; D-068 j), 10 the newest such frame's
/// `FrameId + 1` (0 = none yet). The crash test reads 9 and 10 to tell when
/// graphics are back.
fn status_counters(s: &RunSummary, committed: u64, late: u64) -> [u64; STATUS_COUNTERS] {
    let mut c = [0u64; STATUS_COUNTERS];
    c[0] = s.frames_taken;
    c[1] = committed;
    c[2] = late;
    c[3] = s.frames_not_taken;
    c[4] = s.counters.images_loaded;
    c[5] = s.counters.images_refused;
    c[6] = s.counters.scene_revisions;
    c[7] = s.degraded_entries;
    c[8] = s.frames_degraded;
    c[9] = s.frames_full;
    c[10] = s.last_full.map_or(0, |f| f.0.saturating_add(1));
    c
}

/// What the render sends control with each gate report (card t_18ac951a):
/// the same counters as the status block, for the missed-rate alarm.
fn render_health(s: &RunSummary, committed: u64, late: u64) -> RenderHealth {
    RenderHealth {
        frames_taken: s.frames_taken,
        frames_not_taken: s.frames_not_taken,
        frames_committed: committed,
        frames_late: late,
        frames_degraded: s.frames_degraded,
        degraded_entries: s.degraded_entries,
    }
}

/// The render loop (module docs). Returns when `stop` is set, after
/// `opts.frames` frames, when the video core stops writing, or on a ring
/// error.
pub fn run(
    pipeline: &mut Pipeline,
    mut opts: RunOptions,
    stop: &AtomicBool,
) -> Result<RunSummary, String> {
    let raster = pipeline.raster();
    let (mut reader, mut writer) = attach(&opts, raster, stop)?;
    let run_id = writer.run();
    let layout = reader.spec().layout;
    let picture_bytes =
        notele_ipc::frame_ring::picture_bytes(layout, raster).ok_or("frame ring picture size")?;
    let names = ShmNames::new(&opts.shm_prefix).map_err(|e| e.to_string())?;
    let (mut status, _) = StatusWriter::open_or_create(
        &names.status(ProcessRole::Render, Some(opts.channel)),
        ProcessRole::Render,
        Some(opts.channel),
    )
    .map_err(|e| e.to_string())?;
    status.set_unlink_on_drop(true);
    if let Some(t) = opts.thresholds {
        pipeline.apply_thresholds(t);
    }
    if let Some(s) = opts.scene.take() {
        pipeline.apply_scene(s);
    }
    let mut link = opts.control_socket.clone().map(link::ControlLink::new);
    let mut picture = vec![0u8; picture_bytes];
    let mut luma: Vec<u16> = Vec::with_capacity((raster.width * raster.height) as usize);
    let mut tile = vec![0u8; TILE_BYTES];
    let mut summary = RunSummary {
        records: Vec::with_capacity(opts.max_records.min(1 << 16)),
        ..RunSummary::default()
    };
    let mut last: Option<FrameId> = None;
    let mut last_committed: Option<FrameId> = None;
    let (mut committed, mut late) = (0u64, 0u64);
    let mut degraded = degraded::Degraded::default();
    let mut gaps = degraded::Gaps::default();
    let mut last_beat = Instant::now();
    let mut rt_latest = opts.rt_initial.take();
    let deadline_ns = records::budget_us(Stage::LayerDeadline)
        .map(|us| u64::from(us) * 1_000)
        .ok_or("no layer deadline in the stage table")?;
    loop {
        if stop.load(Ordering::Acquire) {
            summary.why_stopped = "stopped".into();
            break;
        }
        if opts.frames.is_some_and(|n| summary.frames_taken >= n) {
            summary.why_stopped = "frame count reached".into();
            break;
        }
        if let Some(f) = &opts.rt_fault {
            f.poll();
        }
        // Between frames: control messages, finished images, heartbeat.
        while opts
            .scenes
            .first()
            .is_some_and(|(k, _)| summary.frames_taken >= *k)
        {
            let (_, s) = opts.scenes.remove(0);
            pipeline.apply_scene(s);
        }
        if let Some(l) = link.as_mut() {
            let r = l.poll();
            if let Some(t) = r.thresholds {
                pipeline.apply_thresholds(t);
            }
            if let Some(s) = r.scene {
                pipeline.apply_scene(s);
            }
        }
        pipeline.poll_images();
        summary.alarms.extend(pipeline.take_alarms());
        if last_beat.elapsed() >= Duration::from_millis(100) {
            last_beat = Instant::now();
            summary.counters = pipeline.counters();
            let _ = status.beat(
                run_id,
                0,
                last_committed,
                &status_counters(&summary, committed, late),
            );
            if let Some(l) = link.as_mut() {
                l.report(&GateReport {
                    scene_revision: pipeline.scene_revision(),
                    frame: last_committed.unwrap_or(FrameId(0)),
                    graphics: pipeline.gates(),
                });
                l.health(&render_health(&summary, committed, late));
            }
            if let Some(rx) = &opts.rt_reports {
                while let Ok(r) = rx.try_recv() {
                    rt_latest = Some(r);
                }
            }
            if let (Some(l), Some(r)) = (link.as_mut(), &rt_latest) {
                l.rt(r);
            }
        }
        let Some(f) = reader.latest() else {
            std::thread::sleep(Duration::from_micros(200));
            continue;
        };
        if last == Some(f) {
            let quiet = now().0.saturating_sub(reader.last_write().0);
            if quiet > opts.stale_after.as_nanos() as u64 {
                summary.why_stopped = "the video core stopped writing frames".into();
                break;
            }
            std::thread::sleep(Duration::from_micros(200));
            continue;
        }
        if let Some(p) = last
            && f.0 > p.0 + 1
        {
            // Never taken: the core sends them clean at their deadline, so
            // each is a miss (SPEC §5.4), counted once a stamp is known.
            summary.frames_not_taken += f.0 - (p.0 + 1);
            gaps.not_taken(p.0 + 1, f.0 - 1);
        }
        last = Some(f);
        summary.frames_taken += 1;
        let mut rec = FrameRecord {
            frame: f.0,
            taken_at: now().0,
            ..FrameRecord::default()
        };
        let t_read = Instant::now();
        let read = reader.read_with(f, |v| v.read_picture(0, &mut picture));
        let info = match read {
            Ok((info, true)) => info,
            Ok((_, false)) | Err(_) => {
                rec.outcome = outcome::READ_MISS;
                push(&mut summary, &mut opts, rec);
                continue;
            }
        };
        if info.run != run_id {
            summary.why_stopped = "the video core restarted (run id changed)".into();
            break;
        }
        rec.captured_at = info.meta.captured_at.0;
        // Frames not taken before this one (a busy or stalled render) are
        // misses at their capture times: three within a second degrade the
        // render, and this frame then falls in the hold (review r2 F6).
        let (mut entries, mut at) = (0u64, f.0);
        gaps.stamped(f.0, rec.captured_at, |k, t| {
            if degraded.miss(t) {
                entries += 1;
                at = k;
            }
        });
        for _ in 0..entries {
            enter_degraded(pipeline, &mut summary, FrameId(at));
        }
        if degraded.holds(rec.captured_at) {
            // Degraded (SPEC §5.4): graphics off for the hold, nothing
            // rendered or published, so the frame goes out clean; the gates
            // were restarted on entry, so the graphics come back through
            // the normal pre-roll and fade-in.
            rec.outcome = outcome::DEGRADED;
            summary.frames_degraded += 1;
            push(&mut summary, &mut opts, rec);
            continue;
        }
        let deadline = MonoNs(rec.captured_at.saturating_add(deadline_ns));
        picture_luma_into(layout, raster, &picture, &mut luma);
        rec.read_ns = elapsed_ns(t_read);
        let input_lost = info.meta.signal != InputSignal::Valid;
        let supplied = opts.matte_for.as_mut().and_then(|m| m(f));
        let rendered =
            pipeline.render_raw(f, layout, &picture, &luma, input_lost, supplied.as_deref());
        rec.layer_done = now().0;
        let rendered = match rendered {
            Ok(r) => r,
            Err(e) => {
                rec.outcome = outcome::FAILED;
                if summary.alarms.len() < 64 {
                    summary.alarms.push(format!("frame {}: {e}", f.0));
                }
                push(&mut summary, &mut opts, rec);
                continue;
            }
        };
        // The picture is on the GPU and its matte keyed once upload and
        // matte are done (SPEC §17.1 RenderUpload); the fixed pose is
        // available at once (PoseWait).
        rec.upload_done = rec
            .layer_done
            .saturating_sub(rendered.gate_ns + rendered.draw_ns);
        rec.pose_done = rec.upload_done;
        rec.upload_ns = rendered.upload_ns;
        rec.matte_ns = rendered.matte_ns;
        rec.gate_ns = rendered.gate_ns;
        rec.draw_ns = rendered.draw_ns;
        rec.tiles = rendered.layer.active_tiles() as u32;
        rec.drawn = rendered.drawn;
        rec.image_waits = rendered.image_waits;
        let fault = opts.faults.delayed(f.0);
        let mut miss = false;
        match (opts.faults.kind, fault) {
            (FaultKind::Delay, Some(d)) => wait(&mut rec, d),
            (FaultKind::PastDeadline, Some(d)) => wait(&mut rec, until(deadline) + d),
            (FaultKind::Miss, Some(_)) => miss = true,
            (FaultKind::AtCommit, _) | (_, None) => {}
        }
        if miss || now() >= deadline {
            rec.outcome = outcome::SKIPPED_LATE;
            late += 1;
            if degraded.miss(rec.captured_at) {
                enter_degraded(pipeline, &mut summary, f);
            }
            push(&mut summary, &mut opts, rec);
            continue;
        }
        if let Some(hook) = opts.on_publish.as_mut() {
            hook(f, &rendered.layer);
        }
        let mut slot = writer.begin(run_id, f).map_err(|e| e.to_string())?;
        let grid = rendered.layer.grid();
        for row in 0..grid.rows {
            for col in 0..grid.cols {
                let Some(t) = rendered.layer.tile(col, row) else {
                    continue;
                };
                for (dst, w) in tile.as_chunks_mut::<4>().0.iter_mut().zip(t.words()) {
                    *dst = w.to_le_bytes();
                }
                debug_assert_eq!(t.words().len(), TILE_WORDS);
                slot.write_tile(grid.index(col, row) as u32, &tile)
                    .map_err(|e| e.to_string())?;
            }
        }
        if let (FaultKind::AtCommit, Some(d)) = (opts.faults.kind, fault) {
            wait(&mut rec, until(deadline) + d);
        }
        let at = slot
            .commit(pipeline.scene_revision())
            .map_err(|e| e.to_string())?;
        rec.publish_done = at.0;
        if at > deadline {
            rec.outcome = outcome::COMMITTED_LATE;
            late += 1;
            if degraded.miss(rec.captured_at) {
                enter_degraded(pipeline, &mut summary, f);
            }
        } else {
            rec.outcome = outcome::COMMITTED;
            committed += 1;
            last_committed = Some(f);
            // R2 counts misses only from the first commit on (D-068 k).
            degraded.committed();
            if rendered.full {
                summary.frames_full += 1;
                summary.last_full = Some(f);
            }
        }
        push(&mut summary, &mut opts, rec);
    }
    summary.counters = pipeline.counters();
    summary.alarms.extend(pipeline.take_alarms());
    summary.control_connects = link.as_ref().map_or(0, |l| l.connects);
    debug_assert_eq!(summary.degraded_entries, degraded.entries);
    let _ = status.beat(
        run_id,
        1,
        last_committed,
        &status_counters(&summary, committed, late),
    );
    Ok(summary)
}

fn push(summary: &mut RunSummary, opts: &mut RunOptions, rec: FrameRecord) {
    if let Some(hook) = opts.on_record.as_mut() {
        hook(&rec);
    }
    if summary.records.len() < opts.max_records {
        summary.records.push(rec);
    }
}

/// A scripted fault's wait (recorded on the frame).
fn wait(rec: &mut FrameRecord, d: Duration) {
    if !d.is_zero() {
        rec.injected_delay_ns = rec.injected_delay_ns.saturating_add(d.as_nanos() as u64);
        std::thread::sleep(d);
    }
}

/// The time left until just past `deadline` (zero once it has passed).
fn until(deadline: MonoNs) -> Duration {
    Duration::from_nanos(deadline.0.saturating_sub(now().0).saturating_add(1_000))
}

fn elapsed_ns(since: Instant) -> u64 {
    u64::try_from(since.elapsed().as_nanos())
        .unwrap_or(u64::MAX)
        .max(1)
}

/// Enters degraded after frame `f` (SPEC §5.4): graphics off from the next
/// frame on, counted and alarmed.
fn enter_degraded(pipeline: &mut Pipeline, summary: &mut RunSummary, f: FrameId) {
    pipeline.hold_off();
    summary.degraded_entries += 1;
    if summary.alarms.len() < 64 {
        summary.alarms.push(format!(
            "render degraded at frame {}: {} missed frames (late or not taken) within {} ms; graphics off for {} ms, then the normal fade-in",
            f.0,
            degraded::MISSES,
            degraded::WINDOW_NS / 1_000_000,
            degraded::HOLD_NS / 1_000_000
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn t_layer_faults_hit_about_one_percent_up_to_40_ms() {
        let f = Faults::T_LAYER;
        let d: Vec<Duration> = (0..100_000).map(|n| f.delay_for(n)).collect();
        let hit = d.iter().filter(|d| !d.is_zero()).count();
        assert!((800..=1200).contains(&hit), "{hit}");
        assert!(d.iter().all(|d| *d <= Duration::from_millis(40)));
        assert!(d.iter().any(|d| *d > Duration::from_millis(30)));
        assert_eq!(f.delay_for(12_345), f.delay_for(12_345));
        assert!((0..1000).all(|n| Faults::NONE.delay_for(n).is_zero()));
    }

    #[test]
    fn status_counters_9_and_10_carry_the_fully_shown_frames() {
        let mut s = RunSummary {
            frames_taken: 5,
            frames_degraded: 1,
            ..RunSummary::default()
        };
        let c = status_counters(&s, 3, 1);
        assert_eq!((c[0], c[1], c[2], c[8]), (5, 3, 1, 1));
        assert_eq!((c[9], c[10]), (0, 0), "none yet: 0, not frame 0");
        s.frames_full = 2;
        s.last_full = Some(FrameId(0));
        assert_eq!(status_counters(&s, 3, 1)[9..11], [2, 1]);
        s.last_full = Some(FrameId(41));
        assert_eq!(status_counters(&s, 3, 1)[10], 42);
        assert!(status_counters(&s, 3, 1)[11..].iter().all(|c| *c == 0));
    }

    #[test]
    fn v210_luma_matches_the_frame_view() {
        let (w, h) = (100u32, 3u32);
        let row = notele_matte::frame::v210_row_bytes(w);
        let mut bytes = vec![0u8; row * h as usize];
        let mut s = 7u64;
        for b in bytes.iter_mut() {
            *b = (splitmix(&mut s) & 0xff) as u8;
        }
        let view = FrameView::V210(V210Frame {
            width: w,
            height: h,
            bytes: &bytes,
        });
        let mut out = Vec::new();
        luma_into(&view, &mut out);
        assert_eq!(out.len(), (w * h) as usize);
        if let FrameView::V210(v) = view {
            for r in 0..h as usize {
                for x in 0..w as usize {
                    assert_eq!(out[r * w as usize + x], v.luma(x, r), "({x}, {r})");
                }
            }
        }
    }
}
