//! The frame ring (SPEC §13.1): one per channel, written by the video core,
//! read by render and analysis, and the video core's own delay line.
//!
//! Each slot has a sequence lock: odd while the video core writes it, even
//! when complete. A reader copies what it needs (or uploads it), then checks
//! that the sequence did not change; a copy that raced the writer is
//! discarded and counted ([`ReadMiss::Torn`]). The writer never waits for a
//! reader: a reader cannot hold, lock or slow a slot.
//!
//! Layout (after the 64-byte common header, little-endian):
//!
//! | offset | type | field |
//! |---|---|---|
//! | 64 | u32 | pixel layout (0 `V210`, 1 `Planar16`) |
//! | 68, 72 | u32, u32 | raster width, height |
//! | 76 | u32 | slots |
//! | 80 | u64 | slot stride |
//! | 88 | u64 | picture bytes |
//! | 96, 104 | u64, u64 | audio and ancillary capacity per slot, bytes |
//! | 112 | atomic u64 | newest complete frame + 1 (0: none yet) |
//! | 120 | atomic u64 | time of the newest write, `CLOCK_MONOTONIC` ns |
//! | 4096 | slots | slot `i` at `4096 + i * stride` |
//!
//! Slot: atomic u64 sequence at +0; frame information at +8 (56 bytes:
//! run, frame, capture time, device sequence, audio samples, audio bytes,
//! ancillary bytes, signal, source bit depth, timecode); picture at +4096;
//! audio, then ancillary bytes, each 64-byte aligned; stride rounded up to
//! 4096. Frame `n` lives in slot `n % slots`. Audio and ancillary bytes are
//! opaque here: their per-frame encoding is the video core's (M4-02,
//! SPEC §6.4).

use crate::header::{self, COMMON_LEN, Common, get_u32, get_u64, put_u32, put_u64};
use crate::sys::{self, Access, Mapping};
use crate::{Error, ObjectKind, ReadMiss};
use notele_core::ChannelId;
use notele_core::geometry::ImageSize;
use notele_core::time::{FrameId, MAX_LATENCY_FRAMES, MonoNs, RunId, Timecode};
use notele_core::video::{PixelLayout, V210_BYTES_PER_BLOCK, V210_PIXELS_PER_BLOCK};
use std::sync::atomic::{Ordering, fence};

/// Slots per ring in production (SPEC §13.1).
pub const FRAME_RING_SLOTS: u32 = 16;
/// The fewest slots a ring may have: the delay line needs `L` frames and
/// readers need margin behind the writer (SPEC §13.1: at least `L + 8`).
pub const MIN_FRAME_RING_SLOTS: u32 = MAX_LATENCY_FRAMES + 8;
/// Audio bytes per slot in production: 801 samples x 16 channels x 4 bytes
/// (24-bit samples in 32-bit containers, SPEC §6.4).
pub const HOUSE_AUDIO_CAPACITY: u32 = 801 * 16 * 4;
/// Ancillary bytes per slot in production.
pub const HOUSE_ANC_CAPACITY: u32 = 16 * 1024;

const MAX_SIDE_CAPACITY: u32 = 1 << 20;
const OFF_LAYOUT: usize = 64;
const OFF_WIDTH: usize = 68;
const OFF_HEIGHT: usize = 72;
const OFF_SLOTS: usize = 76;
const OFF_STRIDE: usize = 80;
const OFF_PICTURE: usize = 88;
const OFF_AUDIO_CAP: usize = 96;
const OFF_ANC_CAP: usize = 104;
const OFF_LATEST: usize = 112;
const OFF_LAST_WRITE: usize = 120;
const SLOTS_OFFSET: usize = 4096;
const SLOT_INFO: usize = 8;
const SLOT_INFO_LEN: usize = 56;
const SLOT_DATA: usize = 4096;
const _: () = assert!(OFF_LAYOUT == COMMON_LEN);

/// Input signal state of a frame (the video core maps its device's
/// `SignalStatus` onto it). Only `Valid` slots hold a picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum InputSignal {
    Valid,
    NoSignal,
    WrongFormat,
}

impl InputSignal {
    fn code(self) -> u8 {
        match self {
            InputSignal::Valid => 0,
            InputSignal::NoSignal => 1,
            InputSignal::WrongFormat => 2,
        }
    }
    fn from_code(c: u8) -> Option<InputSignal> {
        match c {
            0 => Some(InputSignal::Valid),
            1 => Some(InputSignal::NoSignal),
            2 => Some(InputSignal::WrongFormat),
            _ => None,
        }
    }
}

/// What the video core writes about one input frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameMeta {
    pub frame: FrameId,
    /// When the frame was completely received (SPEC §5.3 deadlines count from
    /// here).
    pub captured_at: MonoNs,
    /// The device's own frame counter (dropped input frames show as gaps).
    pub device_sequence: u64,
    pub timecode: Option<Timecode>,
    pub signal: InputSignal,
    /// Bit depth of the source before widening (8 for an 8-bit NDI source,
    /// SPEC §6.1).
    pub source_bit_depth: u8,
    /// Audio samples per channel in this frame (800 or 801 at 59.94 Hz).
    pub audio_samples: u32,
}

/// A slot's frame information as read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameSlotInfo {
    pub run: RunId,
    pub meta: FrameMeta,
    pub audio_bytes: u32,
    pub anc_bytes: u32,
}

/// Bytes of one picture in `layout` at `raster` (SPEC §6.3). `None` for an
/// odd width (4:2:2 needs pairs) or a size that overflows.
pub fn picture_bytes(layout: PixelLayout, raster: ImageSize) -> Option<usize> {
    let w = usize::try_from(raster.width).ok()?;
    let h = usize::try_from(raster.height).ok()?;
    if w == 0 || h == 0 || w % 2 != 0 {
        return None;
    }
    match layout {
        // Y' plane w x h, Cb and Cr planes w/2 x h, two bytes per sample.
        PixelLayout::Planar16 => w.checked_mul(h)?.checked_mul(4),
        PixelLayout::V210 => {
            let ppb = usize::try_from(V210_PIXELS_PER_BLOCK).ok()?;
            let bpb = usize::try_from(V210_BYTES_PER_BLOCK).ok()?;
            w.div_ceil(ppb).checked_mul(bpb)?.checked_mul(h)
        }
    }
}

fn layout_code(l: PixelLayout) -> u32 {
    match l {
        PixelLayout::V210 => 0,
        PixelLayout::Planar16 => 1,
    }
}

fn layout_from_code(c: u32) -> Option<PixelLayout> {
    match c {
        0 => Some(PixelLayout::V210),
        1 => Some(PixelLayout::Planar16),
        _ => None,
    }
}

const fn align_up(v: usize, a: usize) -> usize {
    v.div_ceil(a) * a
}

/// The shape of a frame ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FrameRingSpec {
    pub channel: ChannelId,
    pub layout: PixelLayout,
    pub raster: ImageSize,
    pub slots: u32,
    pub audio_capacity: u32,
    pub anc_capacity: u32,
}

impl FrameRingSpec {
    /// The production ring: 1080 raster, 16 slots, room for 16 channels of
    /// audio and 16 KiB of ancillary data per frame.
    pub fn house(channel: ChannelId, layout: PixelLayout) -> FrameRingSpec {
        FrameRingSpec {
            channel,
            layout,
            raster: ImageSize::HD_1080,
            slots: FRAME_RING_SLOTS,
            audio_capacity: HOUSE_AUDIO_CAPACITY,
            anc_capacity: HOUSE_ANC_CAPACITY,
        }
    }
}

/// Byte offsets derived from a spec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geometry {
    picture: usize,
    audio_off: usize,
    anc_off: usize,
    stride: usize,
    total: usize,
}

fn geometry(spec: &FrameRingSpec, name: &str) -> Result<Geometry, Error> {
    let bad = |detail: String| Error::Geometry {
        name: name.to_owned(),
        detail,
    };
    if !(MIN_FRAME_RING_SLOTS..=64).contains(&spec.slots) {
        return Err(bad(format!(
            "{} slots; a frame ring needs {MIN_FRAME_RING_SLOTS} to 64",
            spec.slots
        )));
    }
    if spec.audio_capacity > MAX_SIDE_CAPACITY || spec.anc_capacity > MAX_SIDE_CAPACITY {
        return Err(bad("audio or ancillary capacity above 1 MiB".into()));
    }
    let picture = picture_bytes(spec.layout, spec.raster)
        .ok_or_else(|| bad(format!("raster {:?} has no picture size", spec.raster)))?;
    let audio_off = align_up(SLOT_DATA + picture, 64);
    let anc_off = align_up(audio_off + spec.audio_capacity as usize, 64);
    let stride = align_up(anc_off + spec.anc_capacity as usize, 4096);
    let total = stride
        .checked_mul(spec.slots as usize)
        .and_then(|s| s.checked_add(SLOTS_OFFSET))
        .ok_or_else(|| bad("ring size overflows".into()))?;
    Ok(Geometry {
        picture,
        audio_off,
        anc_off,
        stride,
        total,
    })
}

fn encode_info(run: RunId, m: &FrameMeta, audio: u32, anc: u32) -> [u8; SLOT_INFO_LEN] {
    let mut b = [0u8; SLOT_INFO_LEN];
    b[0..8].copy_from_slice(&run.0.to_le_bytes());
    b[8..16].copy_from_slice(&m.frame.0.to_le_bytes());
    b[16..24].copy_from_slice(&m.captured_at.0.to_le_bytes());
    b[24..32].copy_from_slice(&m.device_sequence.to_le_bytes());
    b[32..36].copy_from_slice(&m.audio_samples.to_le_bytes());
    b[36..40].copy_from_slice(&audio.to_le_bytes());
    b[40..44].copy_from_slice(&anc.to_le_bytes());
    b[44] = m.signal.code();
    b[45] = m.source_bit_depth;
    if let Some(tc) = m.timecode {
        b[46] = 1 | if tc.drop_frame { 2 } else { 0 };
        b[48..52].copy_from_slice(&[tc.hours, tc.minutes, tc.seconds, tc.frames]);
    }
    b
}

fn le_u64(b: &[u8], at: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[at..at + 8]);
    u64::from_le_bytes(a)
}

fn le_u32(b: &[u8], at: usize) -> u32 {
    let mut a = [0u8; 4];
    a.copy_from_slice(&b[at..at + 4]);
    u32::from_le_bytes(a)
}

fn decode_info(b: &[u8; SLOT_INFO_LEN]) -> Option<FrameSlotInfo> {
    let timecode = (b[46] & 1 != 0).then(|| Timecode {
        hours: b[48],
        minutes: b[49],
        seconds: b[50],
        frames: b[51],
        drop_frame: b[46] & 2 != 0,
    });
    Some(FrameSlotInfo {
        run: RunId(le_u64(b, 0)),
        meta: FrameMeta {
            frame: FrameId(le_u64(b, 8)),
            captured_at: MonoNs(le_u64(b, 16)),
            device_sequence: le_u64(b, 24),
            timecode,
            signal: InputSignal::from_code(b[44])?,
            source_bit_depth: b[45],
            audio_samples: le_u32(b, 32),
        },
        audio_bytes: le_u32(b, 36),
        anc_bytes: le_u32(b, 40),
    })
}

/// A reader's own copy of one slot, allocated once and reused.
#[derive(Clone, Debug)]
pub struct FrameBuf {
    pub picture: Vec<u8>,
    pub audio: Vec<u8>,
    pub anc: Vec<u8>,
}

impl FrameBuf {
    pub fn new(spec: &FrameRingSpec) -> Result<FrameBuf, Error> {
        let g = geometry(spec, "FrameBuf")?;
        Ok(FrameBuf {
            picture: vec![0; g.picture],
            audio: vec![0; spec.audio_capacity as usize],
            anc: vec![0; spec.anc_capacity as usize],
        })
    }
}

/// The video core's side: creates the ring for one run and writes every
/// input frame into it.
#[derive(Debug)]
pub struct FrameRingWriter {
    map: Mapping,
    name: String,
    spec: FrameRingSpec,
    geom: Geometry,
    run: RunId,
    last: Option<FrameId>,
    unlink_on_drop: bool,
}

impl FrameRingWriter {
    /// Creates the ring under `name` for video-core run `run`, replacing a
    /// ring left by an earlier run (its readers re-attach when they see the
    /// new `RunId`, SPEC §3.3).
    pub fn create(name: &str, spec: FrameRingSpec, run: RunId) -> Result<FrameRingWriter, Error> {
        let geom = geometry(&spec, name)?;
        let map = Mapping::create(name, geom.total)?;
        header::init(
            &map,
            &Common {
                kind: ObjectKind::FrameRing,
                total: geom.total as u64,
                pid: std::process::id(),
                channel: Some(spec.channel),
                run,
                created: sys::now(),
            },
        )?;
        put_u32(&map, OFF_LAYOUT, layout_code(spec.layout))?;
        put_u32(&map, OFF_WIDTH, spec.raster.width)?;
        put_u32(&map, OFF_HEIGHT, spec.raster.height)?;
        put_u32(&map, OFF_SLOTS, spec.slots)?;
        put_u64(&map, OFF_STRIDE, geom.stride as u64)?;
        put_u64(&map, OFF_PICTURE, geom.picture as u64)?;
        put_u64(&map, OFF_AUDIO_CAP, u64::from(spec.audio_capacity))?;
        put_u64(&map, OFF_ANC_CAP, u64::from(spec.anc_capacity))?;
        header::publish(&map)?;
        Ok(FrameRingWriter {
            map,
            name: name.to_owned(),
            spec,
            geom,
            run,
            last: None,
            unlink_on_drop: false,
        })
    }

    /// Removes the name when this writer is dropped (tests; production keeps
    /// the ring so readers can finish with it, SPEC §3.3).
    pub fn set_unlink_on_drop(&mut self, on: bool) {
        self.unlink_on_drop = on;
    }

    pub fn spec(&self) -> &FrameRingSpec {
        &self.spec
    }

    pub fn run(&self) -> RunId {
        self.run
    }

    pub fn picture_bytes(&self) -> usize {
        self.geom.picture
    }

    pub fn latest(&self) -> Option<FrameId> {
        self.last
    }

    fn slot_base(&self, frame: FrameId) -> usize {
        SLOTS_OFFSET + (frame.0 % u64::from(self.spec.slots)) as usize * self.geom.stride
    }

    /// Writes one frame. Never waits and never allocates (SPEC §3.4): it
    /// copies into the slot under its sequence lock. `picture` is required
    /// for a `Valid` signal and ignored otherwise. Frame ids must increase.
    pub fn publish(
        &mut self,
        meta: &FrameMeta,
        picture: Option<&[u8]>,
        audio: &[u8],
        anc: &[u8],
    ) -> Result<(), Error> {
        if let Some(last) = self.last
            && meta.frame <= last
        {
            return Err(Error::FrameOrder {
                last: last.0,
                got: meta.frame.0,
            });
        }
        let bad = |detail: String| Error::Geometry {
            name: self.name.clone(),
            detail,
        };
        let picture = match (meta.signal, picture) {
            (InputSignal::Valid, Some(p)) if p.len() == self.geom.picture => Some(p),
            (InputSignal::Valid, p) => {
                return Err(bad(format!(
                    "picture of {} bytes, ring holds {}",
                    p.map_or(0, <[u8]>::len),
                    self.geom.picture
                )));
            }
            _ => None,
        };
        if audio.len() > self.spec.audio_capacity as usize
            || anc.len() > self.spec.anc_capacity as usize
        {
            return Err(bad(format!(
                "audio {} / ancillary {} bytes above capacity",
                audio.len(),
                anc.len()
            )));
        }
        let base = self.slot_base(meta.frame);
        let seq = self.map.atomic(base)?;
        let s = seq.load(Ordering::Relaxed);
        // A writer that died inside the slot left it odd; stay odd.
        let odd = if s.is_multiple_of(2) { s + 1 } else { s + 2 };
        seq.store(odd, Ordering::Relaxed);
        fence(Ordering::Release);
        if let Some(p) = picture {
            self.map.write(base + SLOT_DATA, p)?;
        }
        self.map.write(base + self.geom.audio_off, audio)?;
        self.map.write(base + self.geom.anc_off, anc)?;
        let info = encode_info(self.run, meta, audio.len() as u32, anc.len() as u32);
        self.map.write(base + SLOT_INFO, &info)?;
        seq.store(odd + 1, Ordering::Release);
        self.map
            .atomic(OFF_LATEST)?
            .store(meta.frame.0 + 1, Ordering::Release);
        self.map
            .atomic(OFF_LAST_WRITE)?
            .store(sys::now().0, Ordering::Relaxed);
        self.last = Some(meta.frame);
        Ok(())
    }

    /// The delay line (SPEC §13.1): copies frame `frame` back out of the
    /// ring for output. Only this writer writes the ring, so no sequence
    /// check is needed. Misses with `Overwritten` or `NotYet` if the slot
    /// holds another frame. `buf` must come from [`FrameBuf::new`] with this
    /// ring's spec.
    pub fn read_delayed(
        &self,
        frame: FrameId,
        buf: &mut FrameBuf,
    ) -> Result<FrameSlotInfo, ReadMiss> {
        let base = self.slot_base(frame);
        let mut raw = [0u8; SLOT_INFO_LEN];
        self.map
            .read(base + SLOT_INFO, &mut raw)
            .map_err(|_| ReadMiss::Corrupt)?;
        let info = decode_info(&raw).ok_or(ReadMiss::NotYet)?;
        let seq = self.map.atomic(base).map_err(|_| ReadMiss::Corrupt)?;
        if seq.load(Ordering::Relaxed) == 0 {
            return Err(ReadMiss::NotYet);
        }
        compare_frame(info.meta.frame, frame)?;
        copy_out(&self.map, &self.geom, base, &info, buf)?;
        Ok(info)
    }
}

impl Drop for FrameRingWriter {
    fn drop(&mut self) {
        if self.unlink_on_drop {
            let _ = sys::unlink(&self.name);
        }
    }
}

fn compare_frame(held: FrameId, wanted: FrameId) -> Result<(), ReadMiss> {
    match held.cmp(&wanted) {
        std::cmp::Ordering::Equal => Ok(()),
        std::cmp::Ordering::Less => Err(ReadMiss::NotYet),
        std::cmp::Ordering::Greater => Err(ReadMiss::Overwritten),
    }
}

fn copy_out(
    map: &Mapping,
    g: &Geometry,
    base: usize,
    info: &FrameSlotInfo,
    buf: &mut FrameBuf,
) -> Result<(), ReadMiss> {
    let a = info.audio_bytes as usize;
    let n = info.anc_bytes as usize;
    if buf.picture.len() < g.picture || buf.audio.len() < a || buf.anc.len() < n {
        return Err(ReadMiss::Corrupt);
    }
    if info.meta.signal == InputSignal::Valid {
        map.read(base + SLOT_DATA, &mut buf.picture[..g.picture])
            .map_err(|_| ReadMiss::Corrupt)?;
    }
    map.read(base + g.audio_off, &mut buf.audio[..a])
        .map_err(|_| ReadMiss::Corrupt)?;
    map.read(base + g.anc_off, &mut buf.anc[..n])
        .map_err(|_| ReadMiss::Corrupt)?;
    Ok(())
}

/// A copy-only view of one slot during [`FrameRingReader::read_with`]. What
/// it copies is valid only if `read_with` returns `Ok`.
#[derive(Debug)]
pub struct SlotView<'a> {
    map: &'a Mapping,
    geom: &'a Geometry,
    base: usize,
    info: FrameSlotInfo,
}

impl SlotView<'_> {
    pub fn info(&self) -> &FrameSlotInfo {
        &self.info
    }

    /// Copies `dst.len()` picture bytes starting `offset` bytes into the
    /// picture (a whole picture, or rows of it). `false` if out of range.
    pub fn read_picture(&self, offset: usize, dst: &mut [u8]) -> bool {
        offset
            .checked_add(dst.len())
            .is_some_and(|end| end <= self.geom.picture)
            && self.map.read(self.base + SLOT_DATA + offset, dst).is_ok()
    }

    /// Copies the frame's audio bytes; returns how many (0 if `dst` is too
    /// small).
    pub fn read_audio(&self, dst: &mut [u8]) -> usize {
        let n = self.info.audio_bytes as usize;
        dst.get_mut(..n).map_or(0, |d| {
            if self.map.read(self.base + self.geom.audio_off, d).is_ok() {
                n
            } else {
                0
            }
        })
    }

    /// Copies the frame's ancillary bytes; returns how many (0 if `dst` is
    /// too small).
    pub fn read_anc(&self, dst: &mut [u8]) -> usize {
        let n = self.info.anc_bytes as usize;
        dst.get_mut(..n).map_or(0, |d| {
            if self.map.read(self.base + self.geom.anc_off, d).is_ok() {
                n
            } else {
                0
            }
        })
    }
}

/// A reader's side (render, analysis): maps the ring read-only.
#[derive(Debug)]
pub struct FrameRingReader {
    map: Mapping,
    spec: FrameRingSpec,
    geom: Geometry,
    run: RunId,
    torn: u64,
}

impl FrameRingReader {
    /// Attaches to the ring under `name`. Refuses another protocol version,
    /// another object kind and an inconsistent geometry.
    pub fn open(name: &str) -> Result<FrameRingReader, Error> {
        let map = Mapping::open(name, Access::ReadOnly)?;
        let common = header::validate(&map, name, ObjectKind::FrameRing)?;
        let bad = |detail: &str| Error::Geometry {
            name: name.to_owned(),
            detail: detail.to_owned(),
        };
        let layout = layout_from_code(get_u32(&map, OFF_LAYOUT)?).ok_or(bad("pixel layout"))?;
        let spec = FrameRingSpec {
            channel: common.channel.ok_or(bad("no channel"))?,
            layout,
            raster: ImageSize {
                width: get_u32(&map, OFF_WIDTH)?,
                height: get_u32(&map, OFF_HEIGHT)?,
            },
            slots: get_u32(&map, OFF_SLOTS)?,
            audio_capacity: u32::try_from(get_u64(&map, OFF_AUDIO_CAP)?)
                .map_err(|_| bad("audio capacity"))?,
            anc_capacity: u32::try_from(get_u64(&map, OFF_ANC_CAP)?)
                .map_err(|_| bad("ancillary capacity"))?,
        };
        let geom = geometry(&spec, name)?;
        if geom.total as u64 != common.total
            || geom.stride as u64 != get_u64(&map, OFF_STRIDE)?
            || geom.picture as u64 != get_u64(&map, OFF_PICTURE)?
        {
            return Err(bad(
                "header sizes disagree with the layout this build computes",
            ));
        }
        Ok(FrameRingReader {
            map,
            spec,
            geom,
            run: common.run,
            torn: 0,
        })
    }

    pub fn spec(&self) -> &FrameRingSpec {
        &self.spec
    }

    /// The video-core run that created this ring. When the video core's
    /// status block shows another run, re-attach (SPEC §3.3).
    pub fn run(&self) -> RunId {
        self.run
    }

    pub fn picture_bytes(&self) -> usize {
        self.geom.picture
    }

    /// The newest complete frame (readers take the newest, SPEC §5.3).
    pub fn latest(&self) -> Option<FrameId> {
        let v = self.map.atomic(OFF_LATEST).ok()?.load(Ordering::Acquire);
        v.checked_sub(1).map(FrameId)
    }

    /// Time of the writer's newest write (a ring that stops moving belongs to
    /// a video core that stopped).
    pub fn last_write(&self) -> MonoNs {
        MonoNs(
            self.map
                .atomic(OFF_LAST_WRITE)
                .map_or(0, |a| a.load(Ordering::Relaxed)),
        )
    }

    /// Torn reads detected and discarded so far (SPEC §13.1, §17.2).
    pub fn torn_reads(&self) -> u64 {
        self.torn
    }

    /// Reads frame `frame` through `f`, which copies or uploads what it
    /// needs from the [`SlotView`]. `Ok` only if the slot held that frame of
    /// this ring's run before and after `f` ran unchanged; otherwise what `f`
    /// copied must be discarded. Never blocks the writer.
    pub fn read_with<T>(
        &mut self,
        frame: FrameId,
        f: impl FnOnce(&SlotView<'_>) -> T,
    ) -> Result<(FrameSlotInfo, T), ReadMiss> {
        let base =
            SLOTS_OFFSET + (frame.0 % u64::from(self.spec.slots)) as usize * self.geom.stride;
        let seq = self.map.atomic(base).map_err(|_| ReadMiss::Corrupt)?;
        let s1 = seq.load(Ordering::Acquire);
        if s1 % 2 == 1 {
            return Err(ReadMiss::Busy);
        }
        if s1 == 0 {
            return Err(ReadMiss::NotYet);
        }
        let mut raw = [0u8; SLOT_INFO_LEN];
        self.map
            .read(base + SLOT_INFO, &mut raw)
            .map_err(|_| ReadMiss::Corrupt)?;
        fence(Ordering::Acquire);
        if seq.load(Ordering::Relaxed) != s1 {
            self.torn += 1;
            return Err(ReadMiss::Torn);
        }
        let info = decode_info(&raw).ok_or(ReadMiss::Corrupt)?;
        if info.run != self.run {
            return Err(ReadMiss::OtherRun);
        }
        compare_frame(info.meta.frame, frame)?;
        let view = SlotView {
            map: &self.map,
            geom: &self.geom,
            base,
            info,
        };
        let out = f(&view);
        fence(Ordering::Acquire);
        if seq.load(Ordering::Relaxed) != s1 {
            self.torn += 1;
            return Err(ReadMiss::Torn);
        }
        Ok((info, out))
    }

    /// Copies a whole frame into `buf` (from [`FrameBuf::new`]); see
    /// [`FrameRingReader::read_with`].
    pub fn read(&mut self, frame: FrameId, buf: &mut FrameBuf) -> Result<FrameSlotInfo, ReadMiss> {
        let geom = self.geom;
        let (info, r) = self.read_with(frame, |v| copy_out(v.map, &geom, v.base, &v.info, buf))?;
        r.map(|()| info)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::unique;

    fn small(layout: PixelLayout) -> FrameRingSpec {
        FrameRingSpec {
            channel: ChannelId(2),
            layout,
            raster: ImageSize {
                width: 96,
                height: 8,
            },
            slots: 16,
            audio_capacity: 256,
            anc_capacity: 64,
        }
    }

    fn meta(n: u64) -> FrameMeta {
        FrameMeta {
            frame: FrameId(n),
            captured_at: MonoNs(1000 + n),
            device_sequence: 10 + n,
            timecode: n.is_multiple_of(2).then_some(Timecode {
                hours: 1,
                minutes: 2,
                seconds: 3,
                frames: (n % 60) as u8,
                drop_frame: true,
            }),
            signal: InputSignal::Valid,
            source_bit_depth: 10,
            audio_samples: 801,
        }
    }

    #[test]
    fn picture_sizes_match_spec_6_3() {
        let hd = ImageSize::HD_1080;
        assert_eq!(picture_bytes(PixelLayout::Planar16, hd), Some(8_294_400));
        assert_eq!(picture_bytes(PixelLayout::V210, hd), Some(5120 * 1080));
        assert_eq!(
            picture_bytes(
                PixelLayout::Planar16,
                ImageSize {
                    width: 3,
                    height: 2
                }
            ),
            None
        );
        let g = geometry(
            &FrameRingSpec::house(ChannelId(0), PixelLayout::Planar16),
            "x",
        )
        .unwrap();
        assert_eq!(g.stride % 4096, 0);
        // 16 slots of 1080 Planar16: about 133 MB of shared memory.
        assert!(g.total < 140_000_000, "{}", g.total);
    }

    #[test]
    fn too_few_slots_are_refused() {
        let mut s = small(PixelLayout::Planar16);
        s.slots = MIN_FRAME_RING_SLOTS - 1;
        assert!(matches!(geometry(&s, "x"), Err(Error::Geometry { .. })));
    }

    #[test]
    fn written_frames_read_back_exactly_and_misses_are_named() {
        let name = unique("fr");
        let spec = small(PixelLayout::Planar16);
        let mut w = FrameRingWriter::create(&name, spec, RunId(5)).unwrap();
        w.set_unlink_on_drop(true);
        let mut r = FrameRingReader::open(&name).unwrap();
        assert_eq!((r.spec(), r.run(), r.latest()), (&spec, RunId(5), None));
        let mut buf = FrameBuf::new(&spec).unwrap();
        assert_eq!(r.read(FrameId(0), &mut buf), Err(ReadMiss::NotYet));
        let pb = w.picture_bytes();
        let pic = |n: u64| vec![(n % 251) as u8; pb];
        for n in 0..20u64 {
            w.publish(&meta(n), Some(&pic(n)), &[n as u8; 7], &[1, 2, 3])
                .unwrap();
        }
        assert_eq!(r.latest(), Some(FrameId(19)));
        let info = r.read(FrameId(19), &mut buf).unwrap();
        assert_eq!(info.meta, meta(19));
        assert_eq!(
            (info.run, info.audio_bytes, info.anc_bytes),
            (RunId(5), 7, 3)
        );
        assert_eq!(buf.picture, pic(19));
        assert_eq!(
            (&buf.audio[..7], &buf.anc[..3]),
            (&[19u8; 7][..], &[1u8, 2, 3][..])
        );
        // Frame 3 shares slot 3 with frame 19: overwritten. Frame 20 not yet.
        assert_eq!(r.read(FrameId(3), &mut buf), Err(ReadMiss::Overwritten));
        assert_eq!(r.read(FrameId(20), &mut buf), Err(ReadMiss::NotYet));
        // The delay line reads its own ring.
        let d = w.read_delayed(FrameId(15), &mut buf).unwrap();
        assert_eq!((d.meta.frame, buf.picture[0]), (FrameId(15), 15));
        assert_eq!(
            w.read_delayed(FrameId(2), &mut buf),
            Err(ReadMiss::Overwritten)
        );
        assert_eq!(r.torn_reads(), 0);
        assert!(r.last_write().0 > 0);
    }

    #[test]
    fn writer_refuses_out_of_order_frames_and_wrong_sizes() {
        let name = unique("fo");
        let spec = small(PixelLayout::V210);
        let mut w = FrameRingWriter::create(&name, spec, RunId(1)).unwrap();
        w.set_unlink_on_drop(true);
        let p = vec![0u8; w.picture_bytes()];
        w.publish(&meta(4), Some(&p), &[], &[]).unwrap();
        assert!(matches!(
            w.publish(&meta(4), Some(&p), &[], &[]),
            Err(Error::FrameOrder { last: 4, got: 4 })
        ));
        assert!(matches!(
            w.publish(&meta(5), Some(&p[1..]), &[], &[]),
            Err(Error::Geometry { .. })
        ));
        assert!(matches!(
            w.publish(&meta(5), Some(&p), &[0; 257], &[]),
            Err(Error::Geometry { .. })
        ));
        let mut lost = meta(6);
        lost.signal = InputSignal::NoSignal;
        w.publish(&lost, None, &[], &[]).unwrap();
        let mut r = FrameRingReader::open(&name).unwrap();
        let mut buf = FrameBuf::new(&spec).unwrap();
        assert_eq!(
            r.read(FrameId(6), &mut buf).unwrap().meta.signal,
            InputSignal::NoSignal
        );
    }

    #[test]
    fn a_slot_left_odd_by_a_dead_writer_reads_busy() {
        let name = unique("fb");
        let spec = small(PixelLayout::Planar16);
        let mut w = FrameRingWriter::create(&name, spec, RunId(1)).unwrap();
        w.set_unlink_on_drop(true);
        let p = vec![0u8; w.picture_bytes()];
        w.publish(&meta(0), Some(&p), &[], &[]).unwrap();
        // Simulate a writer that died inside slot 0.
        let seq = w.map.atomic(SLOTS_OFFSET).unwrap();
        seq.fetch_add(1, Ordering::SeqCst);
        let mut r = FrameRingReader::open(&name).unwrap();
        let mut buf = FrameBuf::new(&spec).unwrap();
        assert_eq!(r.read(FrameId(0), &mut buf), Err(ReadMiss::Busy));
        // The next write to that slot recovers it.
        w.publish(&meta(16), Some(&p), &[], &[]).unwrap();
        assert!(r.read(FrameId(16), &mut buf).is_ok());
    }

    #[test]
    fn a_ring_of_another_version_or_kind_is_refused() {
        let name = unique("fv");
        let mut w = FrameRingWriter::create(&name, small(PixelLayout::Planar16), RunId(1)).unwrap();
        w.set_unlink_on_drop(true);
        assert!(
            crate::layer_ring::LayerRingWriter::attach(
                &name,
                &crate::layer_ring::LayerRingSpec::house(ChannelId(2), 64)
            )
            .is_err()
        );
        header::set_version(&w.map, crate::PROTOCOL_VERSION + 1).unwrap();
        assert!(matches!(
            FrameRingReader::open(&name),
            Err(Error::VersionMismatch { .. })
        ));
    }
}
