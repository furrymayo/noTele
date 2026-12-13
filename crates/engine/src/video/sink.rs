//! Output sinks (SPEC §5.1, §12.1): where the output thread hands every
//! tick's frame. All of them are host-clock outputs: the engine's
//! [`super::clock::HostClock`] gives the tick and `PresentReport.tick` is
//! that tick.
//!
//! - [`NullSink`] checks sizes and discards.
//! - [`CheckSink`] (tests and the Prove run) copies each frame into one of
//!   `Q` preallocated slots (`CheckSpec::copies`, 8 by default) and hands it
//!   through atomics to a non-RT checker thread; `present` never waits and
//!   never allocates. If no slot is free the frame is counted as unchecked;
//!   a test that must check every frame sizes `Q` to the run. The checker
//!   knows the tick
//!   and computes what the frame must contain (T-PASS, T-AV, frame
//!   identity), see [`FrameChecker`].
//! - [`FileSink`] (feature `file`) wraps `notele_io::file::FileOutput`,
//!   video only: audio and ancillary data are not carried by file output
//!   (SPEC §6.4) and the summary says so.
//! - [`NdiSink`] (feature `ndi`) wraps `notele_io::ndi::output::NdiOutput`:
//!   an NDI sender taking video and audio, 8-bit on the wire (D-017), no
//!   ancillary data (SPEC §6.4), and the summary says both.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use notele_core::geometry::ImageSize;
use notele_core::video::{AncPacket, MAX_LEGAL_CODE_10, MIN_LEGAL_CODE_10, PixelLayout};
use notele_io::sim::{
    self, ANC_ATC_DID, CLICK, FaultScript, SimSpec, audio_samples_in_frame, click_index,
    expected_anc, expected_audio_sample, expected_picture, frame_code,
};
use notele_io::v210;
use notele_io::{DeviceTiming, FrameBuf, IoError, PresentReport, Tick};
use notele_ipc::frame_ring::HOUSE_ANC_CAPACITY;

use super::avcodec::{self, ANC_POOL_PACKETS};
use super::config::Mode;
use super::events::WordBuf;
use super::layer::{MaskRef, TileSet};
use super::layer::{TILE_H, TILE_W, TILE_WORDS, TileRef, tile_index, tiles_for};
use super::mix::{bytes_to_planar, mix_reference, v210_to_planar};
use super::testrender::layer_for;

/// Preallocated frame copies in a [`CheckSink`].
pub const CHECK_COPIES: usize = 8;
/// Most interleaved audio samples per frame a sink copies (801 x 16).
pub const AUDIO_CAPACITY_SAMPLES: usize = 801 * 16;

const FREE: u8 = 0;
const FILLED: u8 = 1;
const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

/// FNV-1a 64 over `bytes`, continuing from `hash`.
pub fn fnv1a(mut hash: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash
}

/// The initial FNV-1a 64 value.
pub const FNV_INIT: u64 = FNV_OFFSET;

/// What a sink reports when the run ends.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SinkReport {
    /// The checker's results when a [`CheckSink`] ran.
    pub check: Option<CheckResults>,
    /// Human-readable notes (file output boundaries, carriage limits).
    pub notes: Vec<String>,
}

/// One output of the video core.
pub enum Sink {
    Null(NullSink),
    Check(CheckSink),
    #[cfg(feature = "file")]
    File(FileSink),
    #[cfg(feature = "ndi")]
    Ndi(NdiSink),
}

impl Sink {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Sink::Null(_) => "null",
            Sink::Check(_) => "check",
            #[cfg(feature = "file")]
            Sink::File(_) => "file",
            #[cfg(feature = "ndi")]
            Sink::Ndi(_) => "ndi",
        }
    }

    pub fn timing(&self) -> DeviceTiming {
        match self {
            Sink::Null(s) => host_timing(s.lead_frames),
            Sink::Check(s) => host_timing(s.lead_frames),
            #[cfg(feature = "file")]
            Sink::File(s) => host_timing(s.lead_frames),
            #[cfg(feature = "ndi")]
            Sink::Ndi(s) => host_timing(s.lead_frames),
        }
    }

    /// Hands the frame of `tick` over. Never waits longer than `timeout`.
    /// The null and check sinks allocate nothing except on an error path.
    pub fn present(
        &mut self,
        tick: Tick,
        frame: FrameBuf<'_>,
        timeout: Duration,
    ) -> Result<PresentReport, IoError> {
        // The null and check sinks never wait, so the timeout is for the
        // file output only.
        #[cfg(not(feature = "file"))]
        let _ = timeout;
        match self {
            Sink::Null(s) => s.present(tick, frame),
            Sink::Check(s) => s.present(tick, frame),
            #[cfg(feature = "file")]
            Sink::File(s) => s.present(tick, frame, timeout),
            #[cfg(feature = "ndi")]
            Sink::Ndi(s) => s.present(tick, frame, timeout),
        }
    }

    /// Ends the output: joins the checker, finishes the file (within
    /// `timeout`).
    pub fn finish(self, timeout: Duration) -> Result<SinkReport, IoError> {
        #[cfg(not(feature = "file"))]
        let _ = timeout;
        match self {
            Sink::Null(_) => Ok(SinkReport::default()),
            Sink::Check(s) => Ok(SinkReport {
                check: Some(s.finish()),
                notes: Vec::new(),
            }),
            #[cfg(feature = "file")]
            Sink::File(s) => s.finish(timeout),
            #[cfg(feature = "ndi")]
            Sink::Ndi(s) => s.finish(timeout),
        }
    }
}

fn host_timing(lead_frames: u32) -> DeviceTiming {
    DeviceTiming {
        lead_frames,
        reference_locked: None,
        real_time: true,
    }
}

fn report(tick: Tick, queued: u32) -> PresentReport {
    PresentReport {
        tick,
        device_queued: queued,
        device_slipped: false,
    }
}

fn check_frame(
    frame: &FrameBuf<'_>,
    layout: PixelLayout,
    picture_bytes: usize,
) -> Result<(), IoError> {
    if frame.layout != layout {
        return Err(IoError::Device(format!(
            "sink takes {layout:?} frames, got {:?}",
            frame.layout
        )));
    }
    if frame.video.len() != picture_bytes {
        return Err(IoError::Device(format!(
            "frame holds {} bytes, a picture is {picture_bytes}",
            frame.video.len()
        )));
    }
    Ok(())
}

/// Checks sizes and discards.
pub struct NullSink {
    layout: PixelLayout,
    picture_bytes: usize,
    lead_frames: u32,
    presented: u64,
}

impl NullSink {
    pub fn new(layout: PixelLayout, raster: ImageSize, lead_frames: u32) -> NullSink {
        NullSink {
            layout,
            picture_bytes: sim::picture_bytes(layout, raster),
            lead_frames,
            presented: 0,
        }
    }

    pub fn presented(&self) -> u64 {
        self.presented
    }

    fn present(&mut self, tick: Tick, frame: FrameBuf<'_>) -> Result<PresentReport, IoError> {
        check_frame(&frame, self.layout, self.picture_bytes)?;
        self.presented += 1;
        Ok(report(tick, 0))
    }
}

/// What the checker needs to know to compute every frame's expected
/// content.
#[derive(Clone, Debug)]
pub struct CheckSpec {
    /// The test signal the run captures.
    pub sim: SimSpec,
    /// `D = L - lead`: tick `k` presents input frame `k - D` (RealTime).
    pub handoff_ticks: u64,
    pub mode: Mode,
    /// Frames whose input is not valid: only black is right for them.
    pub faults: Option<FaultScript>,
    /// The built-in test render is drawing: mixed frames are expected.
    pub test_render: bool,
    pub lead_frames: u32,
    /// Fold every presented picture into `picture_hash` (FNV-1a 64). Costs
    /// about a frame period at 1080p, so RealTime runs leave it off.
    pub hash_pictures: bool,
    /// Preallocated frame copies between `present` and the checker thread
    /// (RealTime only; Offline checks inline). `0` means [`CHECK_COPIES`]
    /// (8), which the binary and `io_from_config` use. A test that must
    /// never see an unchecked frame on a slow host sizes this to hold every
    /// tick of the run (`frames + handoff_ticks + 1`); at 384 x 288 one copy
    /// is about 0.5 MB (picture, audio words and ancillary bytes).
    pub copies: usize,
}

impl CheckSpec {
    /// The copy slots this spec asks for (`copies`, or [`CHECK_COPIES`]).
    pub fn copies(&self) -> usize {
        if self.copies == 0 {
            CHECK_COPIES
        } else {
            self.copies
        }
    }
}

/// One frame the checker could not accept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BadFrame {
    pub tick: u64,
    /// The input frame the tick presented (`None` in the black lead-in).
    pub frame: Option<u64>,
    pub reason: String,
}

/// What the checker found (SPEC §15, T-PASS, T-AV).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CheckResults {
    pub frames_checked: u64,
    /// Frames presented while no copy slot was free (the checker was slow).
    pub frames_unchecked: u64,
    pub frames_black: u64,
    /// Black frames at a tick whose input was valid.
    pub frames_black_unexpected: u64,
    pub frames_clean: u64,
    pub frames_mixed: u64,
    pub frames_bad: u64,
    /// The first three bad frames.
    pub first_bad: Vec<BadFrame>,
    /// Samples with zero alpha (and v210 groups with no mixed sample) that
    /// differ from the input. Must be 0 (T-PASS).
    pub changed_outside: u64,
    /// Written samples outside 4..=1019. Must be 0.
    pub written_illegal: u64,
    pub audio_mismatch_frames: u64,
    /// 0 when the click sits where frame N's click must be; else the last
    /// measured offset in samples.
    pub audio_offset_samples: i64,
    pub anc_mismatch_frames: u64,
    /// ATC payload not `previous + 1` on consecutive ticks.
    pub timecode_breaks: u64,
    /// FNV-1a 64 over every presented picture in tick order (when hashing
    /// is on).
    pub picture_hash: u64,
}

impl CheckResults {
    /// The exit-0 criterion of `notele-video` (DESIGN §11).
    pub fn passed(&self) -> bool {
        self.frames_bad == 0
            && self.changed_outside == 0
            && self.written_illegal == 0
            && self.audio_mismatch_frames == 0
            && self.anc_mismatch_frames == 0
    }
}

impl fmt::Display for CheckResults {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "checked {} (unchecked {}): black {} (unexpected {}), clean {}, mixed {}, bad {}; changed_outside {}, written_illegal {}, audio_mismatch {}, audio_offset {}, anc_mismatch {}, timecode_breaks {}",
            self.frames_checked,
            self.frames_unchecked,
            self.frames_black,
            self.frames_black_unexpected,
            self.frames_clean,
            self.frames_mixed,
            self.frames_bad,
            self.changed_outside,
            self.written_illegal,
            self.audio_mismatch_frames,
            self.audio_offset_samples,
            self.anc_mismatch_frames,
            self.timecode_breaks
        )
    }
}

type Planes = (Vec<u16>, Vec<u16>, Vec<u16>);

fn to_planar(bytes: &[u8], layout: PixelLayout, w: u32, h: u32) -> Planes {
    match layout {
        PixelLayout::Planar16 => bytes_to_planar(bytes, w, h),
        PixelLayout::V210 => v210_to_planar(bytes, w, h),
    }
}

/// The synchronous checker: feed it every presented frame with its tick and
/// read [`FrameChecker::results`]. Allocates freely (it never runs on an RT
/// thread). [`CheckSink`] runs one on its checker thread.
pub struct FrameChecker {
    spec: CheckSpec,
    w: u32,
    h: u32,
    picture_bytes: usize,
    /// The four base pictures as bytes (frame `b` of the stream).
    base_bytes: Vec<Vec<u8>>,
    /// The same as planar samples.
    base_planar: Vec<Planes>,
    /// Row 0 of each base as planar samples (v210 re-packing).
    base_row0: Vec<Planes>,
    black: Vec<u8>,
    tiles_x: u32,
    layer_words: Vec<u32>,
    layer_mask: Vec<u32>,
    layer_frame: Option<u64>,
    expected: Vec<u8>,
    anc_expect: Vec<AncPacket>,
    last_atc: Option<(u64, u64)>,
    /// The frame being checked has already been counted bad.
    frame_flagged: bool,
    results: CheckResults,
}

impl FrameChecker {
    pub fn new(spec: CheckSpec) -> Result<FrameChecker, IoError> {
        let raster = spec.sim.raster;
        let layout = spec.sim.layout;
        let (w, h) = (raster.width, raster.height);
        if !w.is_multiple_of(6) || w < 64 || h == 0 {
            return Err(IoError::UnsupportedFormat(sim::format_for(raster)));
        }
        let (tiles_x, tiles_y) = if spec.test_render {
            tiles_for(raster).ok_or_else(|| {
                IoError::Device(format!(
                    "checker: {w}x{h} is not whole layer tiles; the test render needs it"
                ))
            })?
        } else {
            (0, 0)
        };
        let picture_bytes = sim::picture_bytes(layout, raster);
        let mut base_bytes = Vec::with_capacity(4);
        let mut base_planar = Vec::with_capacity(4);
        let mut base_row0 = Vec::with_capacity(4);
        for b in 0..4u64 {
            let mut pic = vec![0u8; picture_bytes];
            expected_picture(&spec.sim, b, &mut pic);
            let planes = to_planar(&pic, layout, w, h);
            let cw = (w / 2) as usize;
            base_row0.push((
                planes.0[..w as usize].to_vec(),
                planes.1[..cw].to_vec(),
                planes.2[..cw].to_vec(),
            ));
            base_bytes.push(pic);
            base_planar.push(planes);
        }
        let mut black = vec![0u8; picture_bytes];
        match layout {
            PixelLayout::Planar16 => v210::fill_black_planar16(&mut black, w, h),
            PixelLayout::V210 => v210::fill_black_v210(&mut black, w, h),
        }
        let layer_words = if spec.test_render {
            vec![0u32; (tiles_x * tiles_y) as usize * TILE_WORDS]
        } else {
            Vec::new()
        };
        Ok(FrameChecker {
            spec,
            w,
            h,
            picture_bytes,
            base_bytes,
            base_planar,
            base_row0,
            black,
            tiles_x,
            layer_words,
            layer_mask: Vec::new(),
            layer_frame: None,
            expected: vec![0u8; picture_bytes],
            anc_expect: Vec::new(),
            last_atc: None,
            frame_flagged: false,
            results: CheckResults {
                picture_hash: FNV_INIT,
                ..CheckResults::default()
            },
        })
    }

    pub fn results(&self) -> &CheckResults {
        &self.results
    }

    pub fn into_results(self) -> CheckResults {
        self.results
    }

    pub fn picture_bytes(&self) -> usize {
        self.picture_bytes
    }

    /// The input frame tick `k` presents, `None` in the RealTime lead-in.
    pub fn frame_of_tick(&self, tick: u64) -> Option<u64> {
        match self.spec.mode {
            Mode::RealTime => tick.checked_sub(self.spec.handoff_ticks),
            Mode::Offline => Some(tick),
        }
    }

    fn is_faulted(&self, n: u64) -> bool {
        self.spec.faults.as_ref().is_some_and(|f| f.is_faulted(n))
    }

    /// Marks the frame being checked bad; a frame counts once however many
    /// checks it fails, and the first reason is the one kept.
    fn bad(&mut self, tick: u64, frame: Option<u64>, reason: impl Into<String>) {
        if self.frame_flagged {
            return;
        }
        self.frame_flagged = true;
        self.results.frames_bad += 1;
        if self.results.first_bad.len() < 3 {
            self.results.first_bad.push(BadFrame {
                tick,
                frame,
                reason: reason.into(),
            });
        }
    }

    /// Writes frame `n`'s expected input picture into `self.expected`.
    fn build_expected(&mut self, n: u64) {
        let b = (n % 4) as usize;
        self.expected.copy_from_slice(&self.base_bytes[b]);
        match self.spec.sim.layout {
            PixelLayout::Planar16 => {
                for x in 0..sim::CODE_BITS {
                    let v = if (n >> x) & 1 == 1 {
                        sim::CODE_ONE
                    } else {
                        sim::CODE_ZERO
                    };
                    self.expected[x * 2..x * 2 + 2].copy_from_slice(&v.to_le_bytes());
                }
            }
            PixelLayout::V210 => {
                let (y, cb, cr) = &self.base_row0[b];
                let mut y = y.clone();
                for (x, s) in y.iter_mut().take(sim::CODE_BITS).enumerate() {
                    *s = if (n >> x) & 1 == 1 {
                        sim::CODE_ONE
                    } else {
                        sim::CODE_ZERO
                    };
                }
                let rb = v210::row_bytes(self.w);
                v210::pack_row(&y, cb, cr, &mut self.expected[..rb]);
            }
        }
    }

    /// Frame `n`'s expected input as planar samples.
    fn expected_planar(&self, n: u64) -> Planes {
        let mut p = self.base_planar[(n % 4) as usize].clone();
        for (x, s) in p.0.iter_mut().take(sim::CODE_BITS).enumerate() {
            *s = if (n >> x) & 1 == 1 {
                sim::CODE_ONE
            } else {
                sim::CODE_ZERO
            };
        }
        p
    }

    fn load_layer(&mut self, n: u64) {
        if self.layer_frame != Some(n) {
            layer_for(
                n,
                self.spec.sim.raster,
                &mut self.layer_words,
                &mut self.layer_mask,
            );
            self.layer_frame = Some(n);
        }
    }

    /// Tile `t` of the loaded layer, if it is in the mask.
    fn tile(&self, t: u32) -> Option<TileRef<'_>> {
        if !self.spec.test_render || self.layer_mask.binary_search(&t).is_err() {
            return None;
        }
        self.layer_words
            .get(t as usize * TILE_WORDS..)
            .and_then(TileRef::new)
    }

    /// Luma alpha of pixel `(x, y)` in the loaded layer (0 without one).
    fn alpha_luma(&self, x: u32, y: u32) -> u32 {
        match self.tile(tile_index(x, y, self.tiles_x)) {
            Some(tile) => tile.alpha(x % TILE_W, y % TILE_H),
            None => 0,
        }
    }

    /// Chroma alpha of chroma site `cx` in row `y`.
    fn alpha_chroma(&self, cx: u32, y: u32) -> u32 {
        match self.tile(tile_index(cx * 2, y, self.tiles_x)) {
            Some(tile) => tile.ac(cx % (TILE_W / 2), y % TILE_H),
            None => 0,
        }
    }

    /// The expected mixed picture: the input (sim frame `sn`) with the
    /// loaded layer applied by `mix_reference` over the tile rows the layer
    /// touches.
    fn expected_mixed(&self, sn: u64) -> Planes {
        let mut p = self.expected_planar(sn);
        let Some((&t0, &t1)) = self.layer_mask.first().zip(self.layer_mask.last()) else {
            return p;
        };
        let ty0 = t0 / self.tiles_x;
        let ty1 = t1 / self.tiles_x;
        let w = self.w as usize;
        let cw = w / 2;
        let r0 = (ty0 * TILE_H) as usize;
        let r1 = ((ty1 + 1) * TILE_H) as usize;
        let shift = ty0 * self.tiles_x;
        let mask: Vec<u32> = self.layer_mask.iter().map(|&t| t - shift).collect();
        let words = &self.layer_words
            [shift as usize * TILE_WORDS..((ty1 + 1) * self.tiles_x) as usize * TILE_WORDS];
        let ts = TileSet {
            mask: MaskRef::Tiles(&mask),
            words,
            tiles_x: self.tiles_x,
            tiles_y: ty1 - ty0 + 1,
        };
        let (y, cb, cr) = mix_reference(
            (
                &p.0[r0 * w..r1 * w],
                &p.1[r0 * cw..r1 * cw],
                &p.2[r0 * cw..r1 * cw],
            ),
            self.w,
            (ty1 - ty0 + 1) * TILE_H,
            &ts,
        );
        p.0[r0 * w..r1 * w].copy_from_slice(&y);
        p.1[r0 * cw..r1 * cw].copy_from_slice(&cb);
        p.2[r0 * cw..r1 * cw].copy_from_slice(&cr);
        p
    }

    /// T-PASS over a picture that differs from the input: counts changed
    /// samples with zero alpha and written samples outside 4..=1019.
    fn pass_through_check(&mut self, picture: &[u8], got: &Planes, input: &Planes) {
        let w = self.w as usize;
        let cw = w / 2;
        let legal = |v: u16| (MIN_LEGAL_CODE_10..=MAX_LEGAL_CODE_10).contains(&v);
        let mut changed_outside = 0u64;
        let mut written_illegal = 0u64;
        for (i, (&g, &e)) in got.0.iter().zip(&input.0).enumerate() {
            if g == e {
                continue;
            }
            let (x, y) = ((i % w) as u32, (i / w) as u32);
            if self.alpha_luma(x, y) == 0 {
                changed_outside += 1;
            }
            if !legal(g) {
                written_illegal += 1;
            }
        }
        for (plane, exp) in [(&got.1, &input.1), (&got.2, &input.2)] {
            for (i, (&g, &e)) in plane.iter().zip(exp.iter()).enumerate() {
                if g == e {
                    continue;
                }
                let (cx, y) = ((i % cw) as u32, (i / cw) as u32);
                if self.alpha_chroma(cx, y) == 0 {
                    changed_outside += 1;
                }
                if !legal(g) {
                    written_illegal += 1;
                }
            }
        }
        if self.spec.sim.layout == PixelLayout::V210 {
            // Raw groups: a 16-byte group with no mixed sample is
            // byte-identical, and so are the padding bytes of every row.
            let rb = v210::row_bytes(self.w);
            let groups = w / 6;
            for y in 0..self.h as usize {
                let row = &picture[y * rb..(y + 1) * rb];
                let exp = &self.expected[y * rb..(y + 1) * rb];
                for g in 0..groups {
                    let b0 = g * v210::GROUP_BYTES;
                    let b1 = b0 + v210::GROUP_BYTES;
                    if row[b0..b1] == exp[b0..b1] {
                        continue;
                    }
                    let x0 = (g * 6) as u32;
                    let mixed = (0..6).any(|k| self.alpha_luma(x0 + k, y as u32) != 0)
                        || (0..3).any(|k| self.alpha_chroma(x0 / 2 + k, y as u32) != 0);
                    if !mixed {
                        changed_outside += 1;
                    }
                }
                let tail = groups * v210::GROUP_BYTES;
                if row[tail..] != exp[tail..] {
                    changed_outside += 1;
                }
            }
        }
        self.results.changed_outside += changed_outside;
        self.results.written_illegal += written_illegal;
    }

    fn check_audio(&mut self, n: u64, audio: &[i32]) {
        let ch = usize::from(self.spec.sim.audio_channels);
        if ch == 0 {
            if !audio.is_empty() {
                self.results.audio_mismatch_frames += 1;
            }
            return;
        }
        let samples = audio_samples_in_frame(n) as usize;
        let ok = audio.len() == samples * ch
            && (0..samples).all(|i| {
                (0..ch).all(|c| audio[i * ch + c] == expected_audio_sample(n, c as u16, i as u32))
            });
        if ok {
            // The click is where frame `n`'s click must be: the offset stays
            // at 0 unless an earlier frame measured one (sticky, so a report
            // never hides a shift that was seen).
            return;
        }
        self.results.audio_mismatch_frames += 1;
        let expected = i64::from(click_index(n, 0));
        let found = (0..audio.len() / ch.max(1)).find(|&i| audio[i * ch] == CLICK);
        if let Some(p) = found {
            self.results.audio_offset_samples = p as i64 - expected;
        }
    }

    fn check_anc(&mut self, tick: u64, n: u64, anc: &[AncPacket]) {
        if !self.spec.sim.anc {
            if !anc.is_empty() {
                self.results.anc_mismatch_frames += 1;
            }
            return;
        }
        expected_anc(n, &mut self.anc_expect);
        if anc != &self.anc_expect[..] {
            self.results.anc_mismatch_frames += 1;
        }
        let atc = anc
            .iter()
            .find(|p| (p.did, p.sdid) == ANC_ATC_DID && p.user_data.len() == 8)
            .map(|p| {
                let mut b = [0u8; 8];
                b.copy_from_slice(&p.user_data);
                u64::from_le_bytes(b)
            });
        if let Some(code) = atc {
            if let Some((last_tick, last_code)) = self.last_atc
                && tick == last_tick + 1
                && code != last_code + 1
            {
                self.results.timecode_breaks += 1;
            }
            self.last_atc = Some((tick, code));
        }
    }

    /// Checks the frame presented at `tick`.
    pub fn check(&mut self, tick: u64, picture: &[u8], audio: &[i32], anc: &[AncPacket]) {
        self.results.frames_checked += 1;
        self.frame_flagged = false;
        if self.spec.hash_pictures {
            self.results.picture_hash = fnv1a(self.results.picture_hash, picture);
        }
        if picture.len() != self.picture_bytes {
            self.bad(
                tick,
                self.frame_of_tick(tick),
                format!(
                    "picture of {} bytes, expected {}",
                    picture.len(),
                    self.picture_bytes
                ),
            );
            return;
        }
        let is_black = picture == &self.black[..];
        let Some(n) = self.frame_of_tick(tick) else {
            // RealTime lead-in: black with nothing attached.
            if is_black && audio.is_empty() && anc.is_empty() {
                self.results.frames_black += 1;
            } else {
                self.bad(tick, None, "lead-in tick is not black and empty");
            }
            return;
        };
        let faulted = self.is_faulted(n);
        if is_black {
            self.results.frames_black += 1;
            if !faulted {
                self.results.frames_black_unexpected += 1;
            }
            if !audio.is_empty() {
                self.results.audio_mismatch_frames += 1;
            }
            if !anc.is_empty() {
                self.results.anc_mismatch_frames += 1;
            }
            return;
        }
        if faulted {
            self.bad(tick, Some(n), "input not valid but the frame is not black");
            return;
        }
        // The picture, audio and ancillary data are the sim's frame `sn`:
        // a `Scripted` fault does not advance the wrapped input (its
        // documented behaviour), so after a fault range the content lags by
        // the faulted frames. The layer is the render's, keyed by `n`.
        let sn = self.sim_frame(n);
        self.build_expected(sn);
        let clean = picture == &self.expected[..];
        if clean {
            self.results.frames_clean += 1;
        } else {
            let got = to_planar(picture, self.spec.sim.layout, self.w, self.h);
            let input = self.expected_planar(sn);
            let mixed = if self.spec.test_render {
                self.load_layer(n);
                self.expected_mixed(sn) == got
            } else {
                false
            };
            if mixed {
                self.results.frames_mixed += 1;
            } else {
                self.bad(
                    tick,
                    Some(n),
                    if self.spec.test_render {
                        "neither the input, the expected mix nor black"
                    } else {
                        "differs from the input (no layer configured)"
                    },
                );
            }
            self.pass_through_check(picture, &got, &input);
        }
        match frame_code(picture, self.spec.sim.layout, self.spec.sim.raster) {
            Some(code) if code == sn => {}
            other => self.bad(
                tick,
                Some(n),
                format!("frame code {other:?}, expected {sn}"),
            ),
        }
        self.check_audio(sn, audio);
        self.check_anc(tick, sn, anc);
    }

    /// The wrapped sim's frame number behind ring frame `n`.
    fn sim_frame(&self, n: u64) -> u64 {
        n - self.spec.faults.as_ref().map_or(0, |f| f.faulted_before(n))
    }
}

struct CopySlot {
    state: AtomicU8,
    tick: AtomicU64,
    tick_at: AtomicU64,
    audio_len: AtomicU64,
    anc_bytes: AtomicU64,
    picture: WordBuf,
    audio: WordBuf,
    anc: WordBuf,
}

/// The checking output (module docs). `present` copies into a free slot
/// through atomics and never waits; a checker thread does the work.
pub struct CheckSink {
    slots: Arc<[CopySlot]>,
    write_seq: u64,
    layout: PixelLayout,
    picture_bytes: usize,
    anc_scratch: Vec<u8>,
    unchecked: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    checker: Option<JoinHandle<CheckResults>>,
    /// Offline mode: the output loop is not real-time, so every frame is
    /// checked on the calling thread and none is ever unchecked.
    inline: Option<Box<FrameChecker>>,
    lead_frames: u32,
    presented: u64,
}

impl CheckSink {
    /// Preallocates the copies and starts the checker thread (RealTime), or
    /// keeps the checker inline (Offline).
    pub fn new(spec: CheckSpec) -> Result<CheckSink, IoError> {
        let layout = spec.sim.layout;
        let lead_frames = spec.lead_frames;
        let inline_mode = spec.mode == Mode::Offline;
        let copies = spec.copies();
        let checker = FrameChecker::new(spec)?;
        let picture_bytes = checker.picture_bytes();
        if inline_mode {
            return Ok(CheckSink {
                slots: Arc::from(Vec::new()),
                write_seq: 0,
                layout,
                picture_bytes,
                anc_scratch: Vec::new(),
                unchecked: Arc::new(AtomicU64::new(0)),
                stop: Arc::new(AtomicBool::new(false)),
                checker: None,
                inline: Some(Box::new(checker)),
                lead_frames,
                presented: 0,
            });
        }
        let slots: Vec<CopySlot> = (0..copies)
            .map(|_| CopySlot {
                state: AtomicU8::new(FREE),
                tick: AtomicU64::new(0),
                tick_at: AtomicU64::new(0),
                audio_len: AtomicU64::new(0),
                anc_bytes: AtomicU64::new(0),
                picture: WordBuf::with_bytes(picture_bytes),
                audio: WordBuf::with_samples(AUDIO_CAPACITY_SAMPLES),
                anc: WordBuf::with_bytes(HOUSE_ANC_CAPACITY as usize),
            })
            .collect();
        let slots: Arc<[CopySlot]> = Arc::from(slots);
        let stop = Arc::new(AtomicBool::new(false));
        let thread_slots = Arc::clone(&slots);
        let thread_stop = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("notele-check".into())
            .spawn(move || checker_loop(checker, &thread_slots, &thread_stop))
            .map_err(|e| IoError::Device(format!("spawning the checker thread: {e}")))?;
        Ok(CheckSink {
            slots,
            write_seq: 0,
            layout,
            picture_bytes,
            anc_scratch: vec![0u8; HOUSE_ANC_CAPACITY as usize],
            unchecked: Arc::new(AtomicU64::new(0)),
            stop,
            checker: Some(handle),
            inline: None,
            lead_frames,
            presented: 0,
        })
    }

    pub fn presented(&self) -> u64 {
        self.presented
    }

    /// Frames presented while no copy slot was free, so far.
    pub fn unchecked(&self) -> u64 {
        self.unchecked.load(Ordering::Relaxed)
    }

    fn present(&mut self, tick: Tick, frame: FrameBuf<'_>) -> Result<PresentReport, IoError> {
        check_frame(&frame, self.layout, self.picture_bytes)?;
        self.presented += 1;
        if let Some(c) = self.inline.as_mut() {
            c.check(tick.index, frame.video, frame.audio, frame.anc);
            return Ok(report(tick, 0));
        }
        let copies = self.slots.len().max(1);
        let slot = &self.slots[(self.write_seq % copies as u64) as usize];
        if slot.state.load(Ordering::Acquire) != FREE {
            self.unchecked.fetch_add(1, Ordering::Relaxed);
            return Ok(report(tick, copies as u32));
        }
        if frame.audio.len() > slot.audio.words() {
            return Err(IoError::Device(format!(
                "{} audio samples, the sink copies at most {}",
                frame.audio.len(),
                slot.audio.words()
            )));
        }
        slot.picture.store_bytes(frame.video);
        slot.audio.store_samples(frame.audio);
        let enc = avcodec::encode_anc(frame.anc, &mut self.anc_scratch);
        slot.anc.store_bytes(&self.anc_scratch[..enc.bytes]);
        slot.audio_len
            .store(frame.audio.len() as u64, Ordering::Relaxed);
        slot.anc_bytes.store(enc.bytes as u64, Ordering::Relaxed);
        slot.tick.store(tick.index, Ordering::Relaxed);
        slot.tick_at.store(tick.at.0, Ordering::Relaxed);
        slot.state.store(FILLED, Ordering::Release);
        self.write_seq += 1;
        Ok(report(tick, 0))
    }

    /// Stops the checker after it drained every copy and returns its
    /// results.
    pub fn finish(mut self) -> CheckResults {
        if let Some(c) = self.inline.take() {
            return c.into_results();
        }
        self.stop.store(true, Ordering::Release);
        let mut results = match self.checker.take().map(JoinHandle::join) {
            Some(Ok(r)) => r,
            _ => CheckResults::default(),
        };
        results.frames_unchecked = self.unchecked.load(Ordering::Relaxed);
        results
    }
}

fn checker_loop(mut checker: FrameChecker, slots: &[CopySlot], stop: &AtomicBool) -> CheckResults {
    let mut read = 0u64;
    let mut picture = vec![0u8; checker.picture_bytes()];
    let mut audio = vec![0i32; AUDIO_CAPACITY_SAMPLES];
    let mut anc_bytes = vec![0u8; HOUSE_ANC_CAPACITY as usize];
    let mut anc = avcodec::anc_pool(ANC_POOL_PACKETS);
    let copies = slots.len().max(1);
    loop {
        let slot = &slots[(read % copies as u64) as usize];
        if slot.state.load(Ordering::Acquire) == FILLED {
            slot.picture.load_bytes(&mut picture);
            let alen = (slot.audio_len.load(Ordering::Relaxed) as usize).min(audio.len());
            slot.audio.load_samples(&mut audio[..alen]);
            let nbytes = (slot.anc_bytes.load(Ordering::Relaxed) as usize).min(anc_bytes.len());
            slot.anc.load_bytes(&mut anc_bytes[..nbytes]);
            let tick = slot.tick.load(Ordering::Relaxed);
            slot.state.store(FREE, Ordering::Release);
            read += 1;
            let count = avcodec::decode_anc(&anc_bytes[..nbytes], &mut anc).unwrap_or(0) as usize;
            checker.check(tick, &picture, &audio[..alen], &anc[..count]);
        } else if stop.load(Ordering::Acquire) {
            // A slot filled before `stop` was set is visible now.
            if slot.state.load(Ordering::Acquire) == FILLED {
                continue;
            }
            break;
        } else {
            std::thread::sleep(Duration::from_micros(200));
        }
    }
    checker.into_results()
}

/// Video-only file output (feature `file`).
#[cfg(feature = "file")]
pub struct FileSink {
    out: notele_io::file::FileOutput,
    lead_frames: u32,
    presented: u64,
}

#[cfg(feature = "file")]
impl FileSink {
    pub fn create(
        path: &std::path::Path,
        codec: notele_io::file::FileCodec,
        lead_frames: u32,
    ) -> Result<FileSink, IoError> {
        Ok(FileSink {
            out: notele_io::file::FileOutput::create(path, codec)?,
            lead_frames,
            presented: 0,
        })
    }

    fn present(
        &mut self,
        tick: Tick,
        frame: FrameBuf<'_>,
        timeout: Duration,
    ) -> Result<PresentReport, IoError> {
        use notele_io::VideoOutput;
        // Video only (SPEC §6.4): the summary says so; nothing is faked.
        let video_only = FrameBuf {
            layout: frame.layout,
            video: frame.video,
            audio: &[],
            anc: &[],
        };
        let r = self.out.present(video_only, timeout)?;
        self.presented += 1;
        Ok(PresentReport { tick, ..r })
    }

    fn finish(self, timeout: Duration) -> Result<SinkReport, IoError> {
        let s = self.out.finish(timeout)?;
        Ok(SinkReport {
            check: None,
            notes: vec![
                "audio and ancillary data not carried by file output (SPEC §6.4)".to_owned(),
                format!(
                    "file {}: {} frames presented, {} muxed, {} in the file ({}), re-opened with {}",
                    s.path.display(),
                    s.frames_presented,
                    s.frames_muxed,
                    s.frames_in_file,
                    s.codec.as_str(),
                    s.reopened_with
                ),
            ],
        })
    }
}

/// An NDI sender (feature `ndi`, card M4-07): video and audio, 8-bit on the
/// wire (`c8 = c10 >> 2`, D-017), no ancillary data (SPEC §6.4).
#[cfg(feature = "ndi")]
pub struct NdiSink {
    out: notele_io::ndi::output::NdiOutput,
    lead_frames: u32,
}

#[cfg(feature = "ndi")]
impl NdiSink {
    pub fn create(
        opts: notele_io::ndi::output::OutputOptions,
        lead_frames: u32,
    ) -> Result<NdiSink, IoError> {
        Ok(NdiSink {
            out: notele_io::ndi::output::NdiOutput::create(opts)?,
            lead_frames,
        })
    }

    /// The NDI output's whole path into `fakesink`s, **not NDI**
    /// (`NdiOutput::create_test`): for tests on a host without the runtime.
    pub fn create_test(
        opts: notele_io::ndi::output::OutputOptions,
        lead_frames: u32,
    ) -> Result<NdiSink, IoError> {
        Ok(NdiSink {
            out: notele_io::ndi::output::NdiOutput::create_test(opts)?,
            lead_frames,
        })
    }

    fn present(
        &mut self,
        tick: Tick,
        frame: FrameBuf<'_>,
        timeout: Duration,
    ) -> Result<PresentReport, IoError> {
        use notele_io::VideoOutput;
        let r = self.out.present(frame, timeout)?;
        Ok(PresentReport { tick, ..r })
    }

    fn finish(self, timeout: Duration) -> Result<SinkReport, IoError> {
        let s = self.out.finish(timeout)?;
        Ok(SinkReport {
            check: None,
            notes: vec![
                "output: NDI, 8-bit on the wire (Planar16 narrowed c8 = c10 >> 2, D-017); no ancillary data over NDI (SPEC §6.4)".to_owned(),
                format!(
                    "ndi sender \"{}\": {} frames presented, {} taken by the sender, {} dropped (sender behind), {} with silence for missing audio, {} with short audio padded with silence, {} with audio dropped (sender behind), {} with ancillary packets dropped, {} audio channels",
                    s.ndi_name,
                    s.frames_presented,
                    s.frames_sent,
                    s.frames_dropped,
                    s.silence_frames,
                    s.audio_padded_frames,
                    s.audio_dropped_frames,
                    s.anc_dropped_frames,
                    s.audio_channels
                ),
            ],
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::mix::planar_to_bytes;
    use notele_core::time::MonoNs;

    const RASTER: ImageSize = ImageSize {
        width: 384,
        height: 288,
    };
    const D: u64 = 3;

    fn spec(layout: PixelLayout, test_render: bool) -> CheckSpec {
        CheckSpec {
            sim: SimSpec {
                raster: RASTER,
                layout,
                audio_channels: 4,
                anc: true,
                clock: notele_ipc::now,
            },
            handoff_ticks: D,
            mode: Mode::RealTime,
            faults: Some(FaultScript {
                no_signal: vec![(5, 6)],
                ..FaultScript::default()
            }),
            test_render,
            lead_frames: 1,
            hash_pictures: true,
            copies: 0,
        }
    }

    struct Made {
        picture: Vec<u8>,
        audio: Vec<i32>,
        anc: Vec<AncPacket>,
    }

    fn clean_frame(s: &SimSpec, n: u64) -> Made {
        let mut picture = vec![0u8; sim::picture_bytes(s.layout, s.raster)];
        expected_picture(s, n, &mut picture);
        let ch = s.audio_channels;
        let samples = audio_samples_in_frame(n);
        let mut audio = Vec::new();
        for i in 0..samples {
            for c in 0..ch {
                audio.push(expected_audio_sample(n, c, i));
            }
        }
        let mut anc = Vec::new();
        expected_anc(n, &mut anc);
        Made {
            picture,
            audio,
            anc,
        }
    }

    fn mixed_frame(s: &SimSpec, n: u64) -> Made {
        let mut m = clean_frame(s, n);
        let (tx, ty) = tiles_for(s.raster).unwrap();
        let mut words = vec![0u32; (tx * ty) as usize * TILE_WORDS];
        let mut mask = Vec::new();
        layer_for(n, s.raster, &mut words, &mut mask);
        let ts = TileSet {
            mask: MaskRef::Tiles(&mask),
            words: &words,
            tiles_x: tx,
            tiles_y: ty,
        };
        let planes = to_planar(&m.picture, s.layout, s.raster.width, s.raster.height);
        let (y, cb, cr) = mix_reference(
            (&planes.0, &planes.1, &planes.2),
            s.raster.width,
            s.raster.height,
            &ts,
        );
        match s.layout {
            PixelLayout::Planar16 => planar_to_bytes((&y, &cb, &cr), &mut m.picture),
            PixelLayout::V210 => crate::video::mix::planar_to_v210(
                (&y, &cb, &cr),
                s.raster.width,
                s.raster.height,
                &mut m.picture,
            ),
        }
        m
    }

    fn black_frame(s: &SimSpec) -> Vec<u8> {
        let mut b = vec![0u8; sim::picture_bytes(s.layout, s.raster)];
        match s.layout {
            PixelLayout::Planar16 => {
                v210::fill_black_planar16(&mut b, s.raster.width, s.raster.height)
            }
            PixelLayout::V210 => v210::fill_black_v210(&mut b, s.raster.width, s.raster.height),
        }
        b
    }

    fn run_hand_made(layout: PixelLayout) -> CheckResults {
        let sp = spec(layout, true);
        let s = sp.sim;
        let mut c = FrameChecker::new(sp).unwrap();
        // Lead-in: ticks 0..D are black and empty.
        let black = black_frame(&s);
        for k in 0..D {
            c.check(k, &black, &[], &[]);
        }
        // tick D presents frame 0: clean.
        let f0 = clean_frame(&s, 0);
        c.check(D, &f0.picture, &f0.audio, &f0.anc);
        // frame 1: mixed.
        let f1 = mixed_frame(&s, 1);
        c.check(D + 1, &f1.picture, &f1.audio, &f1.anc);
        // frame 2: one luma sample changed outside the layer (row 10,
        // x = 100: the box starts at y >= 72).
        let mut f2 = clean_frame(&s, 2);
        match layout {
            PixelLayout::Planar16 => {
                let i = (10 * s.raster.width as usize + 100) * 2;
                f2.picture[i..i + 2].copy_from_slice(&900u16.to_le_bytes());
            }
            PixelLayout::V210 => {
                let rb = v210::row_bytes(s.raster.width);
                let (mut y, cb, cr) = {
                    let p = v210_to_planar(&f2.picture, s.raster.width, s.raster.height);
                    let w = s.raster.width as usize;
                    (
                        p.0[10 * w..11 * w].to_vec(),
                        p.1[10 * w / 2..11 * w / 2].to_vec(),
                        p.2[10 * w / 2..11 * w / 2].to_vec(),
                    )
                };
                y[100] = 900;
                v210::pack_row(&y, &cb, &cr, &mut f2.picture[10 * rb..11 * rb]);
            }
        }
        c.check(D + 2, &f2.picture, &f2.audio, &f2.anc);
        // frame 3: one wrong audio sample.
        let mut f3 = clean_frame(&s, 3);
        f3.audio[17] ^= 0x100;
        c.check(D + 3, &f3.picture, &f3.audio, &f3.anc);
        // frame 4: a missing ancillary packet.
        let mut f4 = clean_frame(&s, 4);
        f4.anc.pop();
        c.check(D + 4, &f4.picture, &f4.audio, &f4.anc);
        // frame 5 is faulted: black with nothing attached is right.
        c.check(D + 5, &black, &[], &[]);
        // frame 6: clean again (timecode continuity resumes after a gap).
        // The fault did not advance the wrapped sim, so ring frame 6 carries
        // sim frame 5.
        let f6 = clean_frame(&s, 5);
        c.check(D + 6, &f6.picture, &f6.audio, &f6.anc);
        c.into_results()
    }

    #[test]
    fn hand_made_frames_are_classified_planar16() {
        let r = run_hand_made(PixelLayout::Planar16);
        assert_eq!(r.frames_checked, D + 7);
        assert_eq!(r.frames_black, D + 1);
        assert_eq!(r.frames_black_unexpected, 0);
        assert_eq!(r.frames_clean, 4, "{r}");
        assert_eq!(r.frames_mixed, 1, "{r}");
        assert_eq!(r.frames_bad, 1, "{r}");
        assert_eq!(r.first_bad.len(), 1);
        assert_eq!(
            (r.first_bad[0].tick, r.first_bad[0].frame),
            (D + 2, Some(2))
        );
        assert_eq!(r.changed_outside, 1);
        assert_eq!(r.written_illegal, 0);
        assert_eq!(r.audio_mismatch_frames, 1);
        assert_eq!(r.audio_offset_samples, 0, "the click was in place");
        assert_eq!(r.anc_mismatch_frames, 1);
        assert_eq!(r.timecode_breaks, 0);
        assert!(!r.passed());
        assert_ne!(r.picture_hash, FNV_INIT);
    }

    #[test]
    fn hand_made_frames_are_classified_v210() {
        let r = run_hand_made(PixelLayout::V210);
        assert_eq!(r.frames_clean, 4, "{r}");
        assert_eq!(r.frames_mixed, 1, "{r}");
        assert_eq!(r.frames_bad, 1, "{r}");
        // The changed sample and its raw group both count.
        assert_eq!(r.changed_outside, 2, "{r}");
        assert_eq!(r.audio_mismatch_frames, 1);
        assert_eq!(r.anc_mismatch_frames, 1);
    }

    #[test]
    fn faults_identity_offset_and_breaks() {
        let sp = spec(PixelLayout::Planar16, false);
        let s = sp.sim;
        let mut c = FrameChecker::new(sp).unwrap();
        // A clean picture at a faulted frame is bad.
        let f5 = clean_frame(&s, 5);
        c.check(D + 5, &f5.picture, &f5.audio, &f5.anc);
        // Black where the input was valid: counted, not bad.
        c.check(D + 6, &black_frame(&s), &[], &[]);
        // After the fault at 5, ring frame n carries sim frame n - 1. Sim
        // frame 7's picture at ring frame 7 (sim 6): identity fails.
        let f8 = clean_frame(&s, 7);
        c.check(D + 7, &f8.picture, &f8.audio, &f8.anc);
        // The same picture at ring frame 8 (sim 7) with its audio shifted by
        // two samples: offset 2, and an ATC payload that repeats 7 -> a
        // timecode break.
        let mut shifted = f8.audio.clone();
        shifted.rotate_right(2 * usize::from(s.audio_channels));
        c.check(D + 8, &f8.picture, &shifted, &f8.anc);
        // Without a test render any change is bad.
        let mut f9 = clean_frame(&s, 8);
        f9.picture[1000] ^= 0xFF;
        c.check(D + 9, &f9.picture, &f9.audio, &f9.anc);
        let r = c.into_results();
        // Sim 7 at ring frame 7 fails the byte compare and the frame code
        // but counts once; its audio is sim 7's, so two frames have wrong
        // audio and the last measured offset is the shift of two.
        assert_eq!(r.frames_bad, 3, "{r}");
        assert_eq!(r.frames_black, 1);
        assert_eq!(r.frames_black_unexpected, 1);
        assert_eq!(r.frames_clean, 1, "{r}");
        assert_eq!(r.audio_mismatch_frames, 2, "{r}");
        assert_eq!(r.audio_offset_samples, 2);
        assert_eq!(r.timecode_breaks, 1);
        assert_eq!(r.first_bad.len(), 3);
        assert!(r.first_bad[0].reason.contains("not valid"));
        assert_eq!(
            (r.first_bad[1].tick, r.first_bad[1].frame),
            (D + 7, Some(7))
        );
        assert!(r.first_bad[1].reason.contains("no layer"));
        assert_eq!(
            (r.first_bad[2].tick, r.first_bad[2].frame),
            (D + 9, Some(9))
        );
        assert!(r.changed_outside >= 1);
        // The frame code alone fails when a picture carries another code:
        // frame 3's code bits in frame 2's picture with a test render on.
        let mut sp = spec(PixelLayout::Planar16, true);
        sp.faults = None;
        let mut c = FrameChecker::new(sp).unwrap();
        let mut f2 = clean_frame(&s, 2);
        for x in 0..sim::CODE_BITS {
            let v = if (3u64 >> x) & 1 == 1 {
                sim::CODE_ONE
            } else {
                sim::CODE_ZERO
            };
            f2.picture[x * 2..x * 2 + 2].copy_from_slice(&v.to_le_bytes());
        }
        c.check(D + 2, &f2.picture, &f2.audio, &f2.anc);
        let r = c.into_results();
        assert_eq!(r.frames_bad, 1);
        assert!(
            r.first_bad[0].reason.contains("neither"),
            "{:?}",
            r.first_bad
        );
        assert_eq!(
            r.changed_outside, 1,
            "one code bit differs, outside the layer"
        );
    }

    #[test]
    fn offline_ticks_are_frames_and_hash_is_deterministic() {
        let mut sp = spec(PixelLayout::Planar16, true);
        sp.mode = Mode::Offline;
        sp.faults = None;
        let s = sp.sim;
        let run = || {
            let mut c = FrameChecker::new(sp.clone()).unwrap();
            for n in 0..4u64 {
                let f = mixed_frame(&s, n);
                c.check(n, &f.picture, &f.audio, &f.anc);
            }
            c.into_results()
        };
        let (a, b) = (run(), run());
        assert_eq!(a, b);
        assert_eq!(a.frames_mixed, 4, "{a}");
        assert!(a.passed());
    }

    #[test]
    fn check_sink_hands_frames_to_its_thread_without_waiting() {
        let mut sp = spec(PixelLayout::Planar16, true);
        sp.faults = None;
        let s = sp.sim;
        let mut sink = Sink::Check(CheckSink::new(sp).unwrap());
        assert_eq!(sink.kind_name(), "check");
        assert_eq!(sink.timing().lead_frames, 1);
        let black = black_frame(&s);
        let t = |k: u64| Tick {
            index: k,
            at: MonoNs(k),
        };
        for k in 0..D {
            let fb = FrameBuf {
                layout: s.layout,
                video: &black,
                audio: &[],
                anc: &[],
            };
            let r = sink.present(t(k), fb, Duration::from_millis(16)).unwrap();
            assert_eq!(r.tick.index, k);
        }
        for n in 0..40u64 {
            let f = if n % 2 == 0 {
                clean_frame(&s, n)
            } else {
                mixed_frame(&s, n)
            };
            let fb = FrameBuf {
                layout: s.layout,
                video: &f.picture,
                audio: &f.audio,
                anc: &f.anc,
            };
            sink.present(t(D + n), fb, Duration::from_millis(16))
                .unwrap();
            // Faster than the checker on purpose: some frames go unchecked,
            // none is lost silently and present never blocks.
        }
        // A wrong size is an error, not a panic.
        let short = FrameBuf {
            layout: s.layout,
            video: &black[1..],
            audio: &[],
            anc: &[],
        };
        assert!(sink.present(t(99), short, Duration::ZERO).is_err());
        let rep = sink.finish(Duration::from_secs(1)).unwrap();
        let r = rep.check.unwrap();
        assert_eq!(r.frames_checked + r.frames_unchecked, D + 40, "{r}");
        assert!(r.frames_checked >= CHECK_COPIES as u64);
        assert_eq!(r.frames_bad, 0, "{r}");
        assert_eq!(r.audio_mismatch_frames + r.anc_mismatch_frames, 0, "{r}");
        assert_eq!(r.changed_outside, 0);
    }

    #[test]
    fn null_sink_checks_sizes_only() {
        let mut sink = Sink::Null(NullSink::new(PixelLayout::V210, RASTER, 1));
        let pic = vec![0u8; sim::picture_bytes(PixelLayout::V210, RASTER)];
        let fb = FrameBuf {
            layout: PixelLayout::V210,
            video: &pic,
            audio: &[1, 2, 3],
            anc: &[],
        };
        let t = Tick {
            index: 7,
            at: MonoNs(1),
        };
        assert_eq!(sink.present(t, fb, Duration::ZERO).unwrap().tick.index, 7);
        let wrong = FrameBuf {
            layout: PixelLayout::Planar16,
            video: &pic,
            audio: &[],
            anc: &[],
        };
        assert!(sink.present(t, wrong, Duration::ZERO).is_err());
        assert_eq!(sink.kind_name(), "null");
        assert_eq!(sink.finish(Duration::ZERO).unwrap(), SinkReport::default());
        assert_eq!(fnv1a(FNV_INIT, b""), FNV_INIT);
        assert_eq!(fnv1a(FNV_INIT, b"a"), 0xaf63_dc4c_8601_ec8c);
    }
}
