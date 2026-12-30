//! `bench layer` (card M4-04, docs/ACCEPTANCE.md T-LAYER): the render
//! process's layer deadlines against the real video core.
//!
//! One process runs both sides over the real shared memory (SPEC §13): the
//! video core (`notele_engine::video::VideoCore`, `RealTime`, layer source
//! `ring`) captures a looping synthetic fixed-pose clip, and the render
//! loop (`notele_render::process::run`) takes each frame from the frame
//! ring, gates and draws the graphics and publishes the layer by the SPEC
//! §5.3 deadline. Every output frame goes to a checker (behind the video
//! core's file-sink slots, never on the output thread) that decides whether
//! it is the clean input, bit for bit, or the input mixed with **its own**
//! frame's layer (`notele_engine::video::mix_reference`); anything else is
//! a bad frame. After the run each frame's verdict is joined with the video
//! core's record of what it did with the layer (`layer_result`) and with
//! the render's record (`outcome`):
//!
//! - a frame whose layer was used must be the mix of its own layer;
//! - a frame whose layer missed (late, not yet, skipped) must be clean;
//! - a layer the render published late must never show (on any frame).
//!
//! The pose is the **fixed-pose path** (`--pose fixed`, SPEC §7.6): the
//! clip's frame-0 truth camera stands for a calibrated venue shot, the
//! stillness crops are chosen on frame 0, the verifier samples every
//! calibration-verifiable line, and the floor e95 map is the stated
//! synthetic calibration claim of card M3-07 (`fixedgate::CLAIM_SIGMA_PX`)
//! propagated over the floor the camera sees. The matte is the suite's
//! **matte truth** (no hardwood keyer preset is accepted yet), and analysis
//! is **absent** (the loaded run is card M4-03's); the report says both.
//!
//! The scene: a colour area under the picture centre from the start, and at
//! frame [`IMAGE_AT`] an image-filled area whose image the loader must
//! read. `--slow-image-ms` scripts a slow load: the image graphic stays
//! undrawn until it arrives and every layer stays on time.
//! `--image-load-on-render-thread` is the negative control: the same load
//! on the render thread must make layers miss.
//!
//! The output frame's identity is a frame code in the first 32 luma
//! samples of row 0 (the sim input's convention); those pixels are marked
//! not paintable in the matte so the gate never reads them.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use notele_core::ChannelId;
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{Surface, SurfaceModel};
use notele_core::gate::GateThresholds;
use notele_core::gate::fixed::FloorE95Map;
use notele_core::geometry::{ImagePoint, ImageSize, SurfacePoint};
use notele_core::scene::{
    Anchor, AreaImage, Graphic, GraphicId, ImageId, Plane, Rgb709, SceneImage, SceneSnapshot,
    Shape, Style,
};
use notele_core::time::{FrameId, MonoNs, Stage};
use notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES;
use notele_core::video::{AudioFormat, PixelLayout, VideoFormat};
use notele_engine::video::encode::{FileSink, FrameEncoder};
use notele_engine::video::events::layer_result;
use notele_engine::video::{
    Config, CoreIo, MaskRef, Mode, RunSummary as CoreSummary, Sink, TileSet, VideoCore,
    mix_reference,
};
use notele_io::{CaptureInfo, FrameBuf, FrameBufMut, IoError, SignalStatus, VideoInput};
use notele_render::GpuContext;
use notele_render::compositor::TileLayer;
use notele_render::process::fixed::FixedShot;
use notele_render::process::images::ImageLoader;
use notele_render::process::pipeline::{MatteSource, Pipeline};
use notele_render::process::records::{
    FrameRecord, budget_us, outcome, outcomes, substages, summarize, table,
};
use notele_render::process::{Faults, RunOptions, RunSummary, run};
use notele_render::stillness::{MatteView, StillnessCheck, choose_patches};
use notele_render::testimage::TestImage;

use crate::eval::suite_job;
use crate::fixedgate::{
    CLAIM_SIGMA_PX, claim_covariance, floor_under, truth_paintable, verifier_groups,
};
use crate::matte::clip::SynthClip;
use crate::report::context::{Context, ProcessEnv};
use crate::report::{Dataset, Metric, Op};
use crate::synth::suite;

pub const USAGE: &str = "usage: notele-tools bench layer --pose fixed [--inject-delays] \
[--suite <SYN-BB dir>] [--clip <id>] [--frames <n>] [--slow-image-ms <ms>] \
[--image-load-on-render-thread] [--latency <3..5>] [--out <dir>]
  T-LAYER (docs/ACCEPTANCE.md): the render process against the real video core in RealTime
  on a looping SYN-BB-STATIC clip (fixed pose, matte truth, analysis absent).
  --suite defaults to $NOTELE_DATA/synth/SYN-BB, --clip to SYN-BB-STATIC/bb-ncaa-static-flicker-s2101,
  --frames to 1800, --slow-image-ms to 3000 (the image graphic's scripted slow load; 0 = none).
  --image-load-on-render-thread is the negative control (must fail). --out writes render.csv and core.csv.";

/// The render's and the core's checked frame code (sim convention).
const CODE_BITS: usize = 32;
const CODE_ONE: u16 = 940;
const CODE_ZERO: u16 = 64;

/// The frame (taken) at which the image graphic enters the scene.
pub const IMAGE_AT: u64 = 120;

/// Graphic sizes on the floor, metres.
const COLOUR_M: (f64, f64) = (1.8, 1.2);
const IMAGE_M: (f64, f64) = (1.2, 0.8);

/// Floor e95 map grid step, metres.
const MAP_STEP_M: f64 = 0.25;

/// The bench's shared-memory prefix and channel.
const SHM_PREFIX: &str = "ntlbench";
const CHANNEL: u16 = 7;

const _: () =
    assert!(notele_render::compositor::layer::TILE_WORDS == notele_engine::video::TILE_WORDS);

#[derive(Clone, Debug)]
struct Args {
    inject: bool,
    suite: Option<PathBuf>,
    clip: String,
    frames: u64,
    slow_image_ms: u64,
    image_on_render_thread: bool,
    latency: u32,
    out: Option<PathBuf>,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        inject: false,
        suite: None,
        clip: "SYN-BB-STATIC/bb-ncaa-static-flicker-s2101".into(),
        frames: 1800,
        slow_image_ms: 3000,
        image_on_render_thread: false,
        latency: 4,
        out: None,
    };
    let mut pose = None;
    let mut it = args.iter();
    while let Some(k) = it.next() {
        let mut v = || {
            it.next()
                .cloned()
                .ok_or(format!("{k} needs a value\n{USAGE}"))
        };
        match k.as_str() {
            "--pose" => pose = Some(v()?),
            "--inject-delays" => a.inject = true,
            "--suite" => a.suite = Some(PathBuf::from(v()?)),
            "--clip" => a.clip = v()?,
            "--frames" => a.frames = v()?.parse().map_err(|_| "--frames: not a number")?,
            "--slow-image-ms" => {
                a.slow_image_ms = v()?.parse().map_err(|_| "--slow-image-ms: not a number")?;
            }
            "--image-load-on-render-thread" => a.image_on_render_thread = true,
            "--latency" => a.latency = v()?.parse().map_err(|_| "--latency: not a number")?,
            "--out" => a.out = Some(PathBuf::from(v()?)),
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("bench layer: unknown argument {other}\n{USAGE}")),
        }
    }
    match pose.as_deref() {
        Some("fixed") => {}
        Some("predicted") => {
            return Err(
                "bench layer: --pose predicted is card M4-03's (analysis estimates); this build has the fixed-pose path only"
                    .into(),
            );
        }
        Some(p) => return Err(format!("bench layer: unknown pose {p:?}\n{USAGE}")),
        None => return Err(format!("bench layer: --pose is required\n{USAGE}")),
    }
    if !(3..=5).contains(&a.latency) {
        return Err("--latency must be 3..=5".into());
    }
    if a.frames < IMAGE_AT + 240 {
        return Err(format!("--frames must be at least {}", IMAGE_AT + 240));
    }
    Ok(a)
}

pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("layer") => layer(&args[1..]),
        Some(other) => Err(format!("bench: unknown bench '{other}'\n{USAGE}")),
        None => Err(format!("bench: name the bench\n{USAGE}")),
    }
}

// ---- the clip -----------------------------------------------------------------

/// The looping input: frame `n` is clip frame `loop_index(n)` with `n` coded
/// in row 0.
struct Clip {
    raster: ImageSize,
    /// Planar16 bytes per clip frame (code pixels zeroed).
    pictures: Vec<Vec<u8>>,
    /// Matte truth per clip frame (65535 = paintable floor).
    mattes: Vec<Arc<[u16]>>,
}

impl Clip {
    fn loop_index(&self, n: u64) -> usize {
        // Ping-pong, so the locked camera never jumps at the loop point.
        let len = self.pictures.len() as u64;
        if len < 2 {
            return 0;
        }
        let period = 2 * len - 2;
        let k = n % period;
        (if k < len { k } else { period - k }) as usize
    }
}

/// The output frame's identity in the first [`CODE_BITS`] luma samples of
/// row 0: bit 31 is always set (so black, all `CODE_ZERO`, never decodes),
/// bits 0..31 carry the frame number.
const CODE_MARK: u64 = 1 << 31;

fn write_code(y_bytes: &mut [u8], n: u64) {
    let c = (n & (CODE_MARK - 1)) | CODE_MARK;
    for x in 0..CODE_BITS {
        let v = if (c >> x) & 1 == 1 {
            CODE_ONE
        } else {
            CODE_ZERO
        };
        y_bytes[x * 2..x * 2 + 2].copy_from_slice(&v.to_le_bytes());
    }
}

fn read_code(y_bytes: &[u8]) -> Option<u64> {
    let mut n = 0u64;
    for x in 0..CODE_BITS {
        let v = u16::from_le_bytes([y_bytes[x * 2], y_bytes[x * 2 + 1]]);
        match v {
            CODE_ONE => n |= 1 << x,
            CODE_ZERO => {}
            _ => return None,
        }
    }
    (n & CODE_MARK != 0).then_some(n & (CODE_MARK - 1))
}

struct ClipInput {
    clip: Arc<Clip>,
    n: u64,
}

impl VideoInput for ClipInput {
    fn format(&self) -> VideoFormat {
        notele_io::sim::format_for(self.clip.raster)
    }

    fn audio_format(&self) -> Option<AudioFormat> {
        None
    }

    fn capture(
        &mut self,
        into: FrameBufMut<'_>,
        _timeout: Duration,
    ) -> Result<CaptureInfo, IoError> {
        let n = self.n;
        self.n += 1;
        let src = &self.clip.pictures[self.clip.loop_index(n)];
        if into.layout != PixelLayout::Planar16 || into.video.len() < src.len() {
            return Err(IoError::Device(
                "bench clip input: buffer is not the clip's Planar16 size".into(),
            ));
        }
        into.video[..src.len()].copy_from_slice(src);
        write_code(into.video, n);
        into.anc.clear();
        Ok(CaptureInfo {
            device_sequence: n,
            received_at: MonoNs(0),
            timecode: None,
            audio_samples: 0,
            signal: SignalStatus::Valid,
            source_bit_depth: 10,
        })
    }
}

// ---- the checker ---------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Verdict {
    /// Bit-exact to the input.
    Clean,
    /// The input mixed with its own frame's layer (not the clean picture).
    Mixed,
    /// Bit-exact to the input and its own layer had no active tile (clean
    /// and mixed are the same picture).
    CleanEmptyLayer,
    /// Neither.
    Bad,
}

#[derive(Default)]
struct CheckState {
    /// Committed layers not yet checked, by frame.
    layers: BTreeMap<u64, TileLayer>,
    /// Verdict per input frame, and whether its layer was known.
    verdicts: BTreeMap<u64, Verdict>,
    /// Output pictures with no readable frame code that are not black.
    uncoded: u64,
    /// Black output pictures (lead-in, or the core's black for a late or
    /// missing input), told apart from damaged ones sample by sample.
    black: u64,
    /// Pictures whose frame code had already been seen (a repeat).
    duplicate: u64,
    encoded: u64,
    /// The last layer the render published, and how many drawn layers were
    /// bit-identical to the one published before them.
    last_published: Option<TileLayer>,
    identical_adjacent: u64,
}

struct Checker {
    clip: Arc<Clip>,
    state: Arc<Mutex<CheckState>>,
}

fn tile_window(layer: &TileLayer) -> Option<(u32, u32, Vec<u32>, Vec<u32>)> {
    let grid = layer.grid();
    let mut active = Vec::new();
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            if layer.is_active(col, row) {
                active.push((col, row));
            }
        }
    }
    let ty0 = active.iter().map(|t| t.1).min()?;
    let ty1 = active.iter().map(|t| t.1).max()?;
    let tw = notele_engine::video::TILE_WORDS;
    let mut words = vec![0u32; ((ty1 - ty0 + 1) * grid.cols) as usize * tw];
    let mut mask = Vec::with_capacity(active.len());
    for (col, row) in active {
        let t = (row - ty0) * grid.cols + col;
        if let Some(tile) = layer.tile(col, row) {
            words[t as usize * tw..(t as usize + 1) * tw].copy_from_slice(tile.words());
            mask.push(t);
        }
    }
    mask.sort_unstable();
    Some((ty0, ty1, mask, words))
}

impl Checker {
    fn verdict(&self, got: &[u8], n: u64, layer: Option<&TileLayer>) -> Verdict {
        let clip = &self.clip;
        let base = &clip.pictures[clip.loop_index(n)];
        let code = 2 * CODE_BITS;
        let clean = got.len() >= base.len() && got[code..base.len()] == base[code..];
        let Some(layer) = layer else {
            return if clean { Verdict::Clean } else { Verdict::Bad };
        };
        let Some((ty0, ty1, mask, words)) = tile_window(layer) else {
            return if clean {
                Verdict::CleanEmptyLayer
            } else {
                Verdict::Bad
            };
        };
        if clean {
            // A non-empty layer that changed nothing is possible only with
            // zero alpha everywhere; the mix check decides.
        }
        let (w, h) = (clip.raster.width as usize, clip.raster.height as usize);
        let cw = w / 2;
        let th = notele_core::video::LAYER_TILE_HEIGHT_PX as usize;
        let (r0, r1) = (ty0 as usize * th, ((ty1 as usize + 1) * th).min(h));
        let u16s = |b: &[u8]| -> Vec<u16> {
            b.as_chunks::<2>()
                .0
                .iter()
                .map(|p| u16::from_le_bytes(*p))
                .collect()
        };
        let y_off = 0usize;
        let cb_off = w * h * 2;
        let cr_off = cb_off + cw * h * 2;
        let mut input = base.clone();
        write_code(&mut input, n);
        let yi = u16s(&input[y_off + r0 * w * 2..y_off + r1 * w * 2]);
        let cbi = u16s(&input[cb_off + r0 * cw * 2..cb_off + r1 * cw * 2]);
        let cri = u16s(&input[cr_off + r0 * cw * 2..cr_off + r1 * cw * 2]);
        let ts = TileSet {
            mask: MaskRef::Tiles(&mask),
            words: &words,
            tiles_x: layer.grid().cols,
            tiles_y: ty1 - ty0 + 1,
        };
        let (y, cb, cr) = mix_reference((&yi, &cbi, &cri), w as u32, (r1 - r0) as u32, &ts);
        let same = |off: usize, stride: usize, plane: &[u16]| -> bool {
            got[off + r0 * stride * 2..off + r1 * stride * 2]
                .as_chunks::<2>()
                .0
                .iter()
                .zip(plane)
                .all(|(b, v)| u16::from_le_bytes(*b) == *v)
        };
        let outside = |off: usize, stride: usize| -> bool {
            got[off + code.min(r0 * stride * 2)..off + r0 * stride * 2]
                == input[off + code.min(r0 * stride * 2)..off + r0 * stride * 2]
                && got
                    [off + r1 * stride * 2..off + if off == y_off { w * h * 2 } else { cw * h * 2 }]
                    == input[off + r1 * stride * 2
                        ..off + if off == y_off { w * h * 2 } else { cw * h * 2 }]
        };
        let mixed = same(y_off, w, &y)
            && same(cb_off, cw, &cb)
            && same(cr_off, cw, &cr)
            && outside(y_off, w)
            && outside(cb_off, cw)
            && outside(cr_off, cw);
        match (mixed, clean) {
            (true, false) => Verdict::Mixed,
            (true, true) => Verdict::CleanEmptyLayer,
            (false, true) => Verdict::Clean,
            (false, false) => Verdict::Bad,
        }
    }
}

impl FrameEncoder for Checker {
    fn encode(&mut self, frame: FrameBuf<'_>, _wait: Duration) -> Result<(), IoError> {
        let Some(n) = read_code(frame.video) else {
            let (w, h) = (
                self.clip.raster.width as usize,
                self.clip.raster.height as usize,
            );
            let black = frame.video.len() >= w * h * 4
                && frame.video[..w * h * 4]
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .enumerate()
                    .all(|(i, p)| {
                        u16::from_le_bytes(*p) == if i < w * h { CODE_ZERO } else { 512 }
                    });
            let mut s = self
                .state
                .lock()
                .map_err(|_| IoError::Device("checker lock".into()))?;
            if black {
                s.black += 1;
            } else {
                s.uncoded += 1;
            }
            s.encoded += 1;
            return Ok(());
        };
        // The render commits a frame's layer before its deadline, long
        // before the frame is presented (latency >= 3 frames), so the layer
        // of `n` is in the map by now if it was committed at all.
        let layer = {
            let mut s = self
                .state
                .lock()
                .map_err(|_| IoError::Device("checker lock".into()))?;
            let keep = s.layers.split_off(&n.saturating_sub(2));
            s.layers = keep;
            s.layers.get(&n).cloned()
        };
        let v = self.verdict(frame.video, n, layer.as_ref());
        let mut s = self
            .state
            .lock()
            .map_err(|_| IoError::Device("checker lock".into()))?;
        if s.verdicts.insert(n, v).is_some() {
            s.duplicate += 1;
        }
        s.encoded += 1;
        Ok(())
    }

    fn end(self: Box<Self>, _timeout: Duration) -> Result<Vec<String>, IoError> {
        Ok(vec![
            "bench layer checker: every output picture compared with its input and its own layer"
                .into(),
        ])
    }
}

// ---- the fixed pose ------------------------------------------------------------

struct Prepared {
    clip: Arc<Clip>,
    pose: FixedShot,
    centre: [f64; 2],
    image_centre: [f64; 2],
    e95_colour_m: f64,
    e95_image_m: f64,
    dataset: Dataset,
    patches: usize,
    verifier_samples: usize,
    wrong_limit_m: f64,
}

fn area(c: [f64; 2], size: (f64, f64)) -> Vec<SurfacePoint> {
    let (hx, hy) = (size.0 / 2.0, size.1 / 2.0);
    vec![
        SurfacePoint::new(c[0] - hx, c[1] - hy),
        SurfacePoint::new(c[0] + hx, c[1] - hy),
        SurfacePoint::new(c[0] + hx, c[1] + hy),
        SurfacePoint::new(c[0] - hx, c[1] + hy),
    ]
}

fn floor_map(
    cam: &CameraModel,
    surface: &SurfaceModel,
    ext: &notele_core::field::FieldExtent,
) -> FloorE95Map {
    let cov = claim_covariance(cam, CLAIM_SIGMA_PX);
    let (x0, y0) = (ext.x_min_m, ext.y_min_m);
    let nx = ((ext.x_max_m - x0) / MAP_STEP_M).ceil() as u32 + 1;
    let ny = ((ext.y_max_m - y0) / MAP_STEP_M).ceil() as u32 + 1;
    let (w, h) = (f64::from(cam.raster.width), f64::from(cam.raster.height));
    let mut e95 = Vec::with_capacity((nx * ny) as usize);
    for j in 0..ny {
        for i in 0..nx {
            let p = [
                x0 + f64::from(i) * MAP_STEP_M,
                y0 + f64::from(j) * MAP_STEP_M,
            ];
            let seen = cam
                .project(surface.point(SurfacePoint::new(p[0], p[1])))
                .is_some_and(|q: ImagePoint| q.u >= 0.0 && q.v >= 0.0 && q.u < w && q.v < h);
            let v = if seen {
                crate::calibrate::acc::propagated_e95_m(cam, surface, &cov, p)
                    .unwrap_or(f64::INFINITY)
            } else {
                f64::INFINITY
            };
            e95.push(v);
        }
    }
    FloorE95Map {
        x0_m: x0,
        y0_m: y0,
        step_m: MAP_STEP_M,
        nx,
        ny,
        e95_m: e95,
    }
}

fn prepare(a: &Args) -> Result<Prepared, String> {
    let suite_dir = match &a.suite {
        Some(s) => s.clone(),
        None => PathBuf::from(
            std::env::var("NOTELE_DATA")
                .map_err(|_| "bench layer: set NOTELE_DATA or pass --suite")?,
        )
        .join("synth/SYN-BB"),
    };
    let m = suite::load_manifest(&suite_dir)?;
    let entry = m
        .clips()
        .iter()
        .find(|c| c["id"].as_str() == Some(a.clip.as_str()))
        .cloned()
        .ok_or_else(|| format!("{}: no clip {}", suite_dir.display(), a.clip))?;
    if entry["sub_suite"].as_str() != Some("SYN-BB-STATIC") {
        return Err(format!(
            "bench layer: {} is not a SYN-BB-STATIC clip (a fixed pose needs a locked camera)",
            a.clip
        ));
    }
    let mut sports = BTreeMap::new();
    let job = suite_job(&m, &entry, &mut sports, None)?;
    if !job.problems.is_empty() {
        return Err(format!("{}: {}", job.id, job.problems.join("; ")));
    }
    let mut clip = SynthClip::open(&job.dir)?;
    let (w, h) = (clip.width(), clip.height());
    let cam0 = job
        .spec
        .camera_at(crate::synth::shot::frame_time_s(0))
        .ok_or("frame 0 camera unavailable")?;
    let mut pictures = Vec::with_capacity(clip.frames as usize);
    let mut mattes: Vec<Arc<[u16]>> = Vec::with_capacity(clip.frames as usize);
    for n in 0..clip.frames {
        let line = clip.truth(n)?;
        let (pic, ok) = clip.read_frame(n, &line)?;
        if !ok {
            return Err(format!(
                "{}: frame {n}: hash differs from truth.jsonl",
                job.id
            ));
        }
        let mut bytes = pic.to_bytes();
        write_code(&mut bytes, 0);
        for b in &mut bytes[..2 * CODE_BITS] {
            *b = 0;
        }
        pictures.push(bytes);
        let mut mt = truth_paintable(&clip.matte(n)?, &cam0, &clip.surface, &clip.extent);
        for v in &mut mt[..CODE_BITS] {
            *v = 0;
        }
        mattes.push(Arc::from(mt));
    }
    // Calibration's choices on frame 0, through the true calibrated view.
    let line0 = clip.truth(0)?;
    let (pic0, _) = clip.read_frame(0, &line0)?;
    let mv0 = MatteView {
        data: &mattes[0],
        width: w,
        height: h,
    };
    let picks = choose_patches(&pic0.y, w, h, &|u, v| mv0.paintable(u, v), 64, 32);
    let patches = picks.len();
    let groups = verifier_groups(&job.field, &cam0, &cam0, &pic0.y, w, h, &mv0);
    let verifier_samples = groups.iter().map(|(_, s)| s.len()).sum();
    let surface = job.spec.surface.clone();
    let centre = floor_under(&cam0, &surface, f64::from(w) / 2.0, f64::from(h) / 2.0)
        .ok_or("no floor under the picture centre")?;
    let pose = FixedShot {
        shot: job.id.clone(),
        camera: cam0.clone(),
        surface: surface.clone(),
        stillness: StillnessCheck::new(picks),
        verifier_groups: groups,
        contrast_codes: DEFAULT_VERIFY_CONTRAST_CODES,
        floor_e95: Some(floor_map(&cam0, &surface, &clip.extent)),
        revision: 0x4d34_3034,
        limit: GateThresholds::for_limit(job.wrong_limit_m),
    };
    let (colour, _) = scene_graphics(centre, centre);
    let e95_colour_m = notele_render::process::fixed::graphic_e95(pose.floor_e95.as_ref(), &colour);
    // The image area beside the colour area, on whichever side calibration
    // claims best: a positive control only means something where the gate
    // can establish confidence (D-054), so the side is chosen, never the
    // threshold changed. Prep fails if no side clears the show threshold.
    let show_m = GateThresholds::for_limit(job.wrong_limit_m).show_e95_m;
    let (dx, dy) = (
        COLOUR_M.0 / 2.0 + 0.3 + IMAGE_M.0 / 2.0,
        COLOUR_M.1 / 2.0 + 0.3 + IMAGE_M.1 / 2.0,
    );
    let (image_centre, e95_image_m) = [
        [centre[0] + dx, centre[1]],
        [centre[0] - dx, centre[1]],
        [centre[0], centre[1] + dy],
        [centre[0], centre[1] - dy],
    ]
    .into_iter()
    .map(|ic| {
        let (_, image) = scene_graphics(centre, ic);
        (
            ic,
            notele_render::process::fixed::graphic_e95(pose.floor_e95.as_ref(), &image),
        )
    })
    .min_by(|a, b| a.1.total_cmp(&b.1))
    .ok_or("no image area candidate")?;
    if e95_colour_m >= show_m || e95_image_m >= show_m {
        return Err(format!(
            "{}: not an eligible positive control: graphic e95 {:.2} in (colour) / {:.2} in (image) \
             against the show threshold {:.2} in",
            job.id,
            e95_colour_m / 0.0254,
            e95_image_m / 0.0254,
            show_m / 0.0254
        ));
    }
    let checksum = format!(
        "fnv1a64:{:016x}",
        pictures.iter().fold(0xcbf2_9ce4_8422_2325u64, |hsh, p| {
            notele_engine::video::sink::fnv1a(hsh, p)
        })
    );
    Ok(Prepared {
        clip: Arc::new(Clip {
            raster: ImageSize {
                width: w,
                height: h,
            },
            pictures,
            mattes,
        }),
        pose,
        centre,
        image_centre,
        e95_colour_m,
        e95_image_m,
        dataset: Dataset {
            id: format!("SYN-BB/{}", job.id),
            checksum,
        },
        patches,
        verifier_samples,
        wrong_limit_m: job.wrong_limit_m,
    })
}

// ---- the scene -----------------------------------------------------------------

const IMAGE_ID: ImageId = ImageId(1);

fn graphic(id: u32, shape: Shape, colour: Rgb709) -> Graphic {
    Graphic {
        wrong_limit_m: None,
        id: GraphicId(id),
        anchor: Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(0.0, 0.0),
            heading_rad: 0.0,
        },
        plane: Plane::UnderForeground,
        shape,
        style: Style {
            colour,
            opacity: 1.0,
            texture_through: 0.0,
            edge_px: 1.0,
        },
        taken: true,
        take_fade_frames: 6,
    }
}

/// The colour area centred at `c` and the image area centred at `ic`.
fn scene_graphics(c: [f64; 2], ic: [f64; 2]) -> (Graphic, Graphic) {
    let colour = graphic(
        1,
        Shape::Area {
            vertices: area(c, COLOUR_M),
            image: None,
        },
        Rgb709 {
            r: 0.9,
            g: 0.2,
            b: 0.1,
        },
    );
    let image = graphic(
        2,
        Shape::Area {
            vertices: area(ic, IMAGE_M),
            image: Some(AreaImage {
                image: IMAGE_ID,
                x_min_m: ic[0] - IMAGE_M.0 / 2.0,
                x_max_m: ic[0] + IMAGE_M.0 / 2.0,
                y_min_m: ic[1] - IMAGE_M.1 / 2.0,
                y_max_m: ic[1] + IMAGE_M.1 / 2.0,
            }),
        },
        Rgb709 {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        },
    );
    (colour, image)
}

fn scenes(
    centre: [f64; 2],
    image_centre: [f64; 2],
    image: &SceneImage,
) -> (SceneSnapshot, SceneSnapshot) {
    let (colour, img) = scene_graphics(centre, image_centre);
    (
        SceneSnapshot {
            revision: 1,
            graphics: vec![colour.clone()],
            images: Vec::new(),
        },
        SceneSnapshot {
            revision: 2,
            graphics: vec![colour, img],
            images: vec![image.clone()],
        },
    )
}

fn write_test_image(dir: &Path) -> Result<SceneImage, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let img = TestImage::generate(0x4d34_0004, 256, 128);
    let png = img.png();
    let path = dir.join("bench-layer.png");
    std::fs::write(&path, &png).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(SceneImage {
        id: IMAGE_ID,
        path,
        sha256: notele_core::hash::sha256(&png),
        width: 256,
        height: 128,
    })
}

// ---- the run -------------------------------------------------------------------

fn core_config(a: &Args, raster: ImageSize) -> Result<Config, String> {
    let text = format!(
        "channel = {CHANNEL}\nmode = \"realtime\"\nlatency_frames = {}\nframes = {}\nshm_prefix = \"{SHM_PREFIX}\"\n\
         [input]\nkind = \"sim\"\nlayout = \"planar16\"\nwidth = {}\nheight = {}\naudio_channels = 0\nanc = false\n\
         [output]\nkind = \"null\"\nlead_frames = 1\n[layers]\nsource = \"ring\"\n",
        a.latency, a.frames, raster.width, raster.height
    );
    Config::from_toml_str(&text, "bench layer").map_err(|e| e.to_string())
}

struct Outcome {
    core: CoreSummary,
    render: RunSummary,
    state: CheckState,
    sink_notes: Vec<String>,
}

fn run_once(a: &Args, p: &Prepared, image: &SceneImage) -> Result<Outcome, String> {
    let raster = p.clip.raster;
    let cfg = core_config(a, raster)?;
    let state = Arc::new(Mutex::new(CheckState::default()));
    let picture_bytes = notele_ipc::frame_ring::picture_bytes(PixelLayout::Planar16, raster)
        .ok_or("picture size")?;
    let sink = FileSink::with_encoder(
        Box::new(Checker {
            clip: Arc::clone(&p.clip),
            state: Arc::clone(&state),
        }),
        picture_bytes,
        1,
        Mode::RealTime,
    )
    .map_err(|e| e.to_string())?;
    let io = CoreIo {
        input: Box::new(ClipInput {
            clip: Arc::clone(&p.clip),
            n: 0,
        }),
        sink: Sink::File(sink),
        source: None,
        trace: None,
    };
    let core = VideoCore::start(&cfg, io).map_err(|e| e.to_string())?;

    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let delay = Duration::from_millis(a.slow_image_ms);
    let loader = ImageLoader::with_delay(None, delay)?;
    let mut pipeline = Pipeline::new(gpu, p.pose.clone(), MatteSource::Supplied, loader)?;
    pipeline.set_block_on_image_load(a.image_on_render_thread);
    // Each frame's layer differs from its neighbours' (the camera is
    // locked, so the graphics would otherwise be bit-identical frame to
    // frame and a stale layer could pass as the right one, review r1 F5).
    pipeline.set_frame_marking(true);
    let (s1, s2) = scenes(p.centre, p.image_centre, image);
    let mut opts = RunOptions::new(SHM_PREFIX, ChannelId(CHANNEL));
    opts.scene = Some(s1);
    opts.scenes = vec![(IMAGE_AT, s2)];
    opts.faults = if a.inject {
        Faults::T_LAYER
    } else {
        Faults::NONE
    };
    opts.attach_timeout = Duration::from_secs(10);
    opts.stale_after = Duration::from_millis(500);
    let st = Arc::clone(&state);
    opts.on_publish = Some(Box::new(move |f: FrameId, layer: &TileLayer| {
        if let Ok(mut s) = st.lock() {
            // F5: a drawn layer bit-identical to the previous frame's would
            // let a stale layer pass the checker; frame marking prevents it
            // and this counts any that slip through.
            if layer.active_tiles() > 0 && s.last_published.as_ref() == Some(layer) {
                s.identical_adjacent += 1;
            }
            s.last_published = Some(layer.clone());
            s.layers.insert(f.0, layer.clone());
        }
    }));
    let clip = Arc::clone(&p.clip);
    opts.matte_for = Some(Box::new(move |f: FrameId| {
        Some(Arc::clone(&clip.mattes[clip.loop_index(f.0)]))
    }));
    let stop = AtomicBool::new(false);
    let render = run(&mut pipeline, opts, &stop);
    let core_summary = core.wait().map_err(|e| e.to_string())?;
    let render = render?;
    let sink_notes = core_summary.notes.clone();
    let state = Arc::try_unwrap(state)
        .map_err(|_| "checker still running".to_owned())?
        .into_inner()
        .map_err(|_| "checker lock poisoned".to_owned())?;
    Ok(Outcome {
        core: core_summary,
        render,
        state,
        sink_notes,
    })
}

fn pct(v: &mut [f64], q: f64) -> f64 {
    if v.is_empty() {
        return f64::NAN;
    }
    v.sort_by(f64::total_cmp);
    let k = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len()) - 1;
    v[k]
}

#[allow(clippy::too_many_lines)]
fn layer(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let ctx = Context::from_env(&ProcessEnv)?;
    let t0 = Instant::now();
    let p = prepare(&a)?;
    let scratch = std::env::temp_dir().join(format!("notele-bench-layer-{}", std::process::id()));
    let image = write_test_image(&scratch)?;
    println!(
        "bench layer: {} {}x{} ({} clip frames, ping-pong), fixed pose: {} stillness patches, {} verifier samples, \
         colour area e95 {:.2} in, image area e95 {:.2} in (limit {:.2} in); prepared in {:.1} s",
        p.dataset.id,
        p.clip.raster.width,
        p.clip.raster.height,
        p.clip.pictures.len(),
        p.patches,
        p.verifier_samples,
        p.e95_colour_m / 0.0254,
        p.e95_image_m / 0.0254,
        p.wrong_limit_m / 0.0254,
        t0.elapsed().as_secs_f64()
    );
    let o = run_once(&a, &p, &image)?;
    let _ = std::fs::remove_dir_all(&scratch);

    let d = u64::from(a.latency) - 1; // lead 1
    let core = &o.core;
    let used_by_frame: BTreeMap<u64, u64> = core
        .records
        .iter()
        .filter(|r| r.tick >= d)
        .map(|r| (r.frame, r.layer_result))
        .collect();
    let render_by_frame: BTreeMap<u64, &FrameRecord> =
        o.render.records.iter().map(|r| (r.frame, r)).collect();

    let (mut bad, mut used_not_mixed, mut missed_not_clean, mut late_shown) =
        (0u64, 0u64, 0u64, 0u64);
    let (mut mixed, mut clean, mut empty, mut misses, mut checked) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut first_bad = Vec::new();
    let mut unrecorded = 0u64;
    for (&n, &v) in &o.state.verdicts {
        checked += 1;
        match v {
            Verdict::Mixed => mixed += 1,
            Verdict::Clean => clean += 1,
            Verdict::CleanEmptyLayer => empty += 1,
            Verdict::Bad => {}
        }
        let Some(&lr) = used_by_frame.get(&n) else {
            unrecorded += 1;
            continue;
        };
        let used = lr == layer_result::USED;
        if layer_result::is_miss(lr) {
            misses += 1;
        }
        let rec = render_by_frame.get(&n);
        let late = rec.is_some_and(|r| {
            r.outcome == outcome::SKIPPED_LATE || r.outcome == outcome::COMMITTED_LATE
        });
        let ok = match v {
            Verdict::Bad => false,
            Verdict::Mixed => used && !late,
            Verdict::CleanEmptyLayer => true,
            Verdict::Clean => !used || rec.is_some_and(|r| r.tiles == 0),
        };
        if v == Verdict::Mixed && late {
            late_shown += 1;
        }
        if used && v == Verdict::Clean && !rec.is_some_and(|r| r.tiles == 0) {
            used_not_mixed += 1;
        }
        if !used && v != Verdict::Clean && v != Verdict::CleanEmptyLayer {
            missed_not_clean += 1;
        }
        if !ok {
            bad += 1;
            if first_bad.len() < 5 {
                first_bad.push(format!(
                    "frame {n}: verdict {v:?}, core {}, render {}",
                    layer_result::name(lr),
                    rec.map_or("not taken", |r| outcome::name(r.outcome))
                ));
            }
        }
    }
    // Every picture the checker saw is checked, black, or counted damaged;
    // and the checker saw every picture the core presented.
    let st = &o.state;
    let unchecked = st.encoded.saturating_sub(checked + st.black + st.uncoded)
        + core.frames_out.saturating_sub(st.encoded);
    let outc = outcomes(&o.render.records);
    let injected = o
        .render
        .records
        .iter()
        .filter(|r| r.injected_delay_ns > 0)
        .count();
    // Render stage after capture, frames without an injected delay.
    let mut layer_us: Vec<f64> = o
        .render
        .records
        .iter()
        .filter(|r| r.injected_delay_ns == 0)
        .filter_map(|r| r.after_capture_us(Stage::RenderLayer))
        .collect();
    let layer_p99 = pct(&mut layer_us, 0.99);
    let layer_max = layer_us.last().copied().unwrap_or(f64::NAN);
    let image_waits = o
        .render
        .records
        .iter()
        .filter(|r| r.image_waits > 0)
        .count();
    let first_image_frame = o
        .render
        .records
        .get(IMAGE_AT as usize)
        .map_or(u64::MAX, |r| r.frame);
    let image_drawn = o
        .render
        .records
        .iter()
        .filter(|r| r.frame >= first_image_frame && r.drawn >= 2)
        .count();
    let stall_ms = render_stall_ms(&o.render.records);
    let used = core.layer_results[layer_result::USED as usize];
    let latency_ok = core.latency_min == Some(d) && core.latency_max == Some(d);
    let deadline_ms = f64::from(budget_us(Stage::LayerDeadline).unwrap_or(0)) / 1e3;

    // Judged: the ACCEPTANCE thresholds (missed layers go out clean, no
    // late layer ever shows, frame count and latency unchanged), every
    // output picture accounted for, and the positive controls present (a
    // run with no layer used proves nothing about applying one).
    let mut metrics = vec![
        Metric::judged("frames_bad", bad as f64, "frames", Op::Eq, 0.0),
        Metric::judged(
            "missed_layer_not_clean",
            missed_not_clean as f64,
            "frames",
            Op::Eq,
            0.0,
        ),
        Metric::judged("late_layer_shown", late_shown as f64, "frames", Op::Eq, 0.0),
        Metric::judged(
            "used_layer_not_mixed",
            used_not_mixed as f64,
            "frames",
            Op::Eq,
            0.0,
        ),
        Metric::judged(
            "frames_out_short",
            (a.frames.saturating_sub(core.frames_out)) as f64,
            "frames",
            Op::Eq,
            0.0,
        ),
        Metric::judged("dropped", core.dropped as f64, "frames", Op::Eq, 0.0),
        Metric::judged("repeated", core.repeated as f64, "frames", Op::Eq, 0.0),
        Metric::judged(
            "latency_constant",
            if latency_ok { 1.0 } else { 0.0 },
            "bool",
            Op::Eq,
            1.0,
        ),
        Metric::judged("unchecked", unchecked as f64, "frames", Op::Eq, 0.0),
        Metric::judged(
            "pictures_damaged_uncoded",
            st.uncoded as f64,
            "frames",
            Op::Eq,
            0.0,
        ),
        Metric::judged(
            "pictures_presented_twice",
            st.duplicate as f64,
            "frames",
            Op::Eq,
            0.0,
        ),
        Metric::judged("unrecorded", unrecorded as f64, "frames", Op::Eq, 0.0),
        Metric::judged("layers_used", used as f64, "frames", Op::Gt, 0.0),
        Metric::judged(
            "image_graphic_drawn_frames",
            image_drawn as f64,
            "frames",
            Op::Gt,
            0.0,
        ),
        Metric::info("checked", checked as f64, "frames"),
        Metric::info("mixed", mixed as f64, "frames"),
        Metric::info("clean", clean as f64, "frames"),
        Metric::info("clean_empty_layer", empty as f64, "frames"),
        Metric::info("core_layer_misses", misses as f64, "frames"),
        Metric::info("render_injected_delays", injected as f64, "frames"),
        Metric::info(
            "render_committed",
            outc[outcome::COMMITTED as usize] as f64,
            "frames",
        ),
        Metric::info(
            "render_committed_late",
            outc[outcome::COMMITTED_LATE as usize] as f64,
            "frames",
        ),
        Metric::info(
            "render_skipped_late",
            outc[outcome::SKIPPED_LATE as usize] as f64,
            "frames",
        ),
        Metric::info(
            "render_read_miss",
            outc[outcome::READ_MISS as usize] as f64,
            "frames",
        ),
        Metric::info(
            "render_failed",
            outc[outcome::FAILED as usize] as f64,
            "frames",
        ),
        Metric::info(
            "render_frames_not_taken",
            o.render.frames_not_taken as f64,
            "frames",
        ),
        Metric::info("render_layer_p99_no_injection", layer_p99, "us"),
        Metric::info("render_layer_max_no_injection", layer_max, "us"),
        Metric::info("image_waits", image_waits as f64, "frames"),
        Metric::info("frames_out", core.frames_out as f64, "frames"),
        Metric::info("black_ticks", core.black_ticks as f64, "frames"),
        Metric::info("tick_jitter_p99", core.tick_jitter.p99 as f64, "us"),
        Metric::info(
            "mixed_fraction",
            mixed as f64 / checked.max(1) as f64,
            "ratio",
        ),
        Metric::info("render_stall_max", stall_ms, "ms"),
        // F5: a stale layer must not be able to pass as the right one.
        Metric::judged(
            "identical_adjacent_layers",
            o.state.identical_adjacent as f64,
            "frames",
            Op::Eq,
            0.0,
        ),
        Metric::info(
            "degraded_entries",
            o.render.degraded_entries as f64,
            "count",
        ),
        Metric::info(
            "degraded_frames",
            outc[outcome::DEGRADED as usize] as f64,
            "frames",
        ),
        // F6 (SPEC §5.4): a render stall is misses too, so the graphic never
        // comes straight back at full after one.
        Metric::judged(
            "stall_back_at_once",
            stalls_back_at_once(&o.render.records) as f64,
            "stalls",
            Op::Eq,
            0.0,
        ),
    ];
    // Per-substage split of the render's work (where a deadline miss goes).
    for st in substages(&o.render.records) {
        metrics.push(Metric::info(
            &format!("render_{}_p50", st.name),
            st.p50_us,
            "us",
        ));
        metrics.push(Metric::info(
            &format!("render_{}_p99", st.name),
            st.p99_us,
            "us",
        ));
    }
    if a.inject {
        metrics.push(Metric::judged(
            "render_injected_delays_present",
            injected as f64,
            "frames",
            Op::Gt,
            0.0,
        ));
    }
    if a.slow_image_ms > 0 {
        // SPEC §9.4: a slow image load never holds up a frame. The render
        // never stalls for as much as half the scripted load.
        metrics.push(Metric::judged(
            "image_waits_present",
            image_waits as f64,
            "frames",
            Op::Gt,
            0.0,
        ));
        metrics.push(Metric::judged(
            "render_stall_max_vs_half_load",
            stall_ms,
            "ms",
            Op::Lt,
            a.slow_image_ms as f64 / 2.0,
        ));
    }
    let notes = vec![
        "analysis: absent (no analysis process; the loaded run is card M4-03's)".to_owned(),
        "pose: fixed (SPEC §7.6): SYN-BB-STATIC frame-0 truth camera as the calibrated shot; floor e95 map from the stated synthetic claim (CLAIM_SIGMA_PX 0.2 px, card M3-07)".to_owned(),
        "matte: the suite's matte truth (no hardwood keyer preset accepted yet; keyer acceptance is separate)".to_owned(),
        format!(
            "faults: {}; image at frame {IMAGE_AT}, scripted load delay {} ms, load {}",
            if a.inject { "render delays 0..40 ms on 1 % of frames (seeded)" } else { "none" },
            a.slow_image_ms,
            if a.image_on_render_thread {
                "ON THE RENDER THREAD (negative control: must fail)"
            } else {
                "on the loader thread"
            }
        ),
        format!("layer deadline {deadline_ms} ms after capture; latency {} frames, lead 1", a.latency),
        format!("render stopped: {}", o.render.why_stopped),
    ];
    let mut notes = notes;
    notes.extend(first_bad.iter().map(|b| format!("bad: {b}")));
    notes.extend(o.sink_notes.iter().cloned());
    notes.extend(
        o.render
            .alarms
            .iter()
            .take(10)
            .map(|al| format!("render alarm: {al}")),
    );
    println!(
        "core: frames in {} out {} (black {}), dropped {} repeated {}, latency {:?}..{:?}, layer results: {}",
        core.frames_in,
        core.frames_out,
        core.black_ticks,
        core.dropped,
        core.repeated,
        core.latency_min,
        core.latency_max,
        core.layer_results
            .iter()
            .enumerate()
            .filter(|(_, c)| **c > 0)
            .map(|(k, c)| format!("{} {c}", layer_result::name(k as u64)))
            .collect::<Vec<_>>()
            .join(", ")
    );
    println!(
        "render: taken {} not taken {}; {}; image waits {} frames",
        o.render.frames_taken,
        o.render.frames_not_taken,
        (0..outcome::COUNT)
            .map(|k| format!("{} {}", outcome::name(k as u8), outc[k]))
            .collect::<Vec<_>>()
            .join(", "),
        image_waits
    );
    print!("{}", table(&summarize(&o.render.records)));
    println!(
        "checker: checked {checked} (unchecked {unchecked}, black {}, damaged {}, twice {}), mixed {mixed}, clean {clean}, clean+empty {empty}, bad {bad}",
        o.state.black, o.state.uncoded, o.state.duplicate
    );
    for b in &first_bad {
        println!("BAD {b}");
    }
    if let Some(dir) = &a.out {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let mut s = String::from(FrameRecord::CSV_HEADER);
        s.push('\n');
        for r in &o.render.records {
            s.push_str(&r.csv());
            s.push('\n');
        }
        std::fs::write(dir.join("render.csv"), s).map_err(|e| e.to_string())?;
        let mut c = String::from(notele_engine::video::FrameRecord::CSV_HEADER);
        c.push('\n');
        for r in &core.records {
            c.push_str(&r.csv_line());
            c.push('\n');
        }
        std::fs::write(dir.join("core.csv"), c).map_err(|e| e.to_string())?;
        println!("records: {}", dir.display());
    }
    let report = ctx.report("T-LAYER", Some(p.dataset.clone()), metrics, notes)?;
    ctx.finish(&report)
}

/// The longest the render went without taking a frame (ms), from the end
/// of one frame's work (publish, or the layer if not published, plus any
/// injected delay; a frame with no work - degraded, read miss - ends when it
/// was taken) to the next frame being taken: a load on the render thread
/// shows here as a stall of the load's length, whatever the next frame's
/// outcome (review r2 F6: a stall now ends in a degraded frame, which has no
/// upload stamp).
fn render_stall_ms(records: &[FrameRecord]) -> f64 {
    records
        .windows(2)
        .filter(|w| w[0].taken_at > 0 && w[1].taken_at > 0)
        .map(|w| {
            let end = w[0]
                .publish_done
                .max(w[0].layer_done + w[0].injected_delay_ns)
                .max(w[0].taken_at);
            w[1].taken_at.saturating_sub(end) as f64 / 1e6
        })
        .fold(0.0f64, f64::max)
}

/// Render stalls (at least `degraded::MISSES` frames never taken, with a
/// graphic drawn just before) after which the next frame the render took
/// carried a graphic again at once: neither held degraded nor back in the
/// gate's pre-roll (nothing drawn). SPEC §5.4 counts each frame not taken
/// as a miss, so such a stall degrades the render and the graphic returns
/// only through the pre-roll and fade-in (review r2 F6).
fn stalls_back_at_once(records: &[FrameRecord]) -> usize {
    let stall = notele_render::process::degraded::MISSES as u64;
    records
        .iter()
        .enumerate()
        .filter(|(i, r)| {
            let Some(next) = records.get(i + 1) else {
                return false;
            };
            r.outcome != outcome::DEGRADED
                && r.drawn > 0
                && next.frame.saturating_sub(r.frame + 1) >= stall
        })
        .filter(|(i, _)| {
            records[i + 1..]
                .iter()
                .find(|r| r.outcome != outcome::READ_MISS)
                .is_some_and(|r| r.outcome != outcome::DEGRADED && r.drawn > 0)
        })
        .count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stall_ending_in_a_degraded_frame_is_measured() {
        const MS: u64 = 1_000_000;
        let worked = FrameRecord {
            frame: 124,
            taken_at: 1_000 * MS,
            layer_done: 1_012 * MS,
            publish_done: 1_013 * MS,
            outcome: outcome::COMMITTED,
            ..FrameRecord::default()
        };
        let held = FrameRecord {
            frame: 304,
            taken_at: 4_016 * MS,
            outcome: outcome::DEGRADED,
            ..FrameRecord::default()
        };
        let next = FrameRecord {
            frame: 305,
            taken_at: 4_030 * MS,
            outcome: outcome::DEGRADED,
            ..FrameRecord::default()
        };
        let ms = render_stall_ms(&[worked, held, next]);
        assert!((ms - 3_003.0).abs() < 1e-6, "{ms}");
        // A late frame's injected delay is work, not a stall.
        let late = FrameRecord {
            injected_delay_ns: 30 * MS,
            publish_done: 0,
            ..worked
        };
        let after = FrameRecord {
            frame: 126,
            taken_at: 1_045 * MS,
            ..worked
        };
        assert!((render_stall_ms(&[late, after]) - 3.0).abs() < 1e-6);
    }

    #[test]
    fn a_stall_that_brings_the_graphic_straight_back_is_counted() {
        let rec = |frame: u64, outcome: u8, drawn: u32| FrameRecord {
            frame,
            outcome,
            drawn,
            ..FrameRecord::default()
        };
        let c = outcome::COMMITTED;
        // Healthy, then a three-frame stall held degraded: fine.
        let held = [
            rec(10, c, 1),
            rec(14, outcome::DEGRADED, 0),
            rec(15, outcome::DEGRADED, 0),
        ];
        assert_eq!(stalls_back_at_once(&held), 0);
        // Back in the pre-roll after a long stall: fine.
        assert_eq!(stalls_back_at_once(&[rec(10, c, 1), rec(400, c, 0)]), 0);
        // Two frames not taken: not a stall.
        assert_eq!(stalls_back_at_once(&[rec(10, c, 1), rec(13, c, 1)]), 0);
        // Nothing drawn before the stall: nothing to come back.
        assert_eq!(stalls_back_at_once(&[rec(10, c, 0), rec(14, c, 1)]), 0);
        // The r2 negative-control shape: drawn at once after the stall.
        assert_eq!(stalls_back_at_once(&[rec(124, c, 1), rec(304, c, 1)]), 1);
        // A read miss after the stall is skipped over.
        let rm = [rec(10, c, 1), rec(14, outcome::READ_MISS, 0), rec(15, c, 1)];
        assert_eq!(stalls_back_at_once(&rm), 1);
    }

    #[test]
    fn frame_codes_round_trip() {
        let mut y = vec![0u8; 2 * CODE_BITS + 8];
        for n in [0u64, 1, 5, 0x1234_5678, CODE_MARK - 1] {
            write_code(&mut y, n);
            assert_eq!(read_code(&y), Some(n));
        }
        y[3] ^= 1;
        assert_eq!(read_code(&y), None);
        // Black (every sample at code zero) is not a frame.
        let black: Vec<u8> = (0..CODE_BITS)
            .flat_map(|_| CODE_ZERO.to_le_bytes())
            .collect();
        assert_eq!(read_code(&black), None);
    }

    #[test]
    fn ping_pong_never_jumps() {
        let clip = Clip {
            raster: ImageSize {
                width: 16,
                height: 2,
            },
            pictures: vec![Vec::new(); 5],
            mattes: Vec::new(),
        };
        let idx: Vec<usize> = (0..12).map(|n| clip.loop_index(n)).collect();
        assert_eq!(idx, vec![0, 1, 2, 3, 4, 3, 2, 1, 0, 1, 2, 3]);
    }

    #[test]
    fn predicted_pose_is_refused_and_pose_is_required() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert!(
            parse(&s(&["--pose", "predicted"]))
                .unwrap_err()
                .contains("M4-03")
        );
        assert!(
            parse(&s(&["--inject-delays"]))
                .unwrap_err()
                .contains("--pose is required")
        );
        let a = parse(&s(&["--pose", "fixed", "--inject-delays"])).unwrap();
        assert!(a.inject);
        assert_eq!(a.frames, 1800);
    }
}
