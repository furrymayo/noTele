//! The layer ring (SPEC §13.2): one per channel, keyed by `FrameId`. The
//! video core creates it for its run and reads it at the layer deadline; the
//! render writes it.
//!
//! Each slot has a sequence lock like the frame ring's. The render opens a
//! slot with [`LayerRingWriter::begin`] (sequence odd), writes the tiles that
//! have graphics, and [`LayerSlotWriter::commit`]s (sequence even, commit time
//! recorded). At the layer deadline the video core uses a slot only if the
//! sequence is even and unchanged across its copy, the `RunId` and `FrameId`
//! match, and the commit time is not after the deadline; otherwise the frame
//! goes out clean (SPEC §5.4). A render that dies inside a slot leaves it odd,
//! which reads as [`ReadMiss::Busy`]: clean.
//!
//! The ring does not interpret tile bytes: their layout is the compositor's
//! (SPEC §11.3, M2-05). The video core and the render agree on `tile_bytes`;
//! a render whose expectation differs is refused at attach.
//!
//! Layout (after the 64-byte common header, little-endian):
//!
//! | offset | type | field |
//! |---|---|---|
//! | 64 | u32 | slots |
//! | 68 | u32 | tiles per frame |
//! | 72 | u32 | bytes per tile |
//! | 76 | u32 | metadata capacity per slot |
//! | 80 | u64 | slot stride |
//! | 4096 | slots | slot `i` at `4096 + i * stride` |
//!
//! Slot: atomic u64 sequence at +0; run +8, frame +16, scene revision +24,
//! commit time +32 (u64 each); metadata length +40 and tiles set +44 (u32);
//! tile mask at +64 (32 u64 words, tile `t` is bit `t % 64` of word
//! `t / 64`); metadata at +512 (the render's own encoding of pose source and
//! `GraphicConfidence`s, SPEC §13.2, written with `wire`); tile `t` at
//! `+4096 + t * tile_bytes`.

use crate::header::{self, COMMON_LEN, Common, get_u32, get_u64, put_u32, put_u64};
use crate::sys::{self, Access, Mapping};
use crate::{Error, ObjectKind, ReadMiss};
use notele_core::ChannelId;
use notele_core::geometry::ImageSize;
use notele_core::time::{FrameId, MonoNs, RunId};
use notele_core::video::{LAYER_TILE_HEIGHT_PX, LAYER_TILE_WIDTH_PX};
use std::sync::atomic::{Ordering, fence};

/// Slots per layer ring (SPEC §13.2).
pub const LAYER_RING_SLOTS: u32 = 8;
/// Most tiles a frame may have (32 mask words).
pub const MAX_TILES: u32 = 32 * 64;
/// Largest metadata block per slot.
pub const MAX_META: u32 = 4096 - 512;

const MASK_WORDS: usize = (MAX_TILES / 64) as usize;
const OFF_SLOTS: usize = 64;
const OFF_TILES: usize = 68;
const OFF_TILE_BYTES: usize = 72;
const OFF_META_CAP: usize = 76;
const OFF_STRIDE: usize = 80;
const SLOTS_OFFSET: usize = 4096;
const S_RUN: usize = 8;
const S_FRAME: usize = 16;
const S_REV: usize = 24;
const S_COMMIT: usize = 32;
const S_META_LEN: usize = 40;
const S_TILES_SET: usize = 44;
const S_MASK: usize = 64;
const S_META: usize = 512;
const S_TILES: usize = 4096;
const INFO_LEN: usize = S_MASK + MASK_WORDS * 8 - S_RUN;

/// The shape of a layer ring.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerRingSpec {
    pub channel: ChannelId,
    pub slots: u32,
    pub tile_count: u32,
    pub tile_bytes: u32,
    pub meta_capacity: u32,
}

impl LayerRingSpec {
    /// The production ring for the house raster: 8 slots of 20 x 15 = 300
    /// tiles (SPEC §11.3) of `tile_bytes` each.
    pub fn house(channel: ChannelId, tile_bytes: u32) -> LayerRingSpec {
        let r = ImageSize::HD_1080;
        LayerRingSpec {
            channel,
            slots: LAYER_RING_SLOTS,
            tile_count: (r.width / LAYER_TILE_WIDTH_PX) * (r.height / LAYER_TILE_HEIGHT_PX),
            tile_bytes,
            meta_capacity: MAX_META,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Geometry {
    stride: usize,
    total: usize,
}

fn geometry(s: &LayerRingSpec, name: &str) -> Result<Geometry, Error> {
    let bad = |detail: String| Error::Geometry {
        name: name.to_owned(),
        detail,
    };
    if !(2..=64).contains(&s.slots) {
        return Err(bad(format!(
            "{} slots; a layer ring needs 2 to 64",
            s.slots
        )));
    }
    if s.tile_count == 0 || s.tile_count > MAX_TILES {
        return Err(bad(format!("{} tiles; 1 to {MAX_TILES}", s.tile_count)));
    }
    if s.tile_bytes == 0 || s.tile_bytes > (1 << 20) || s.meta_capacity > MAX_META {
        return Err(bad("tile bytes or metadata capacity out of range".into()));
    }
    let tiles = (s.tile_count as usize)
        .checked_mul(s.tile_bytes as usize)
        .ok_or_else(|| bad("tiles overflow".into()))?;
    let stride = (S_TILES + tiles).div_ceil(4096) * 4096;
    let total = stride
        .checked_mul(s.slots as usize)
        .and_then(|v| v.checked_add(SLOTS_OFFSET))
        .ok_or_else(|| bad("ring size overflows".into()))?;
    Ok(Geometry { stride, total })
}

/// Which tiles of a frame have graphics (SPEC §11.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerMask {
    words: [u64; MASK_WORDS],
    tiles: u32,
}

impl LayerMask {
    fn empty(tiles: u32) -> LayerMask {
        LayerMask {
            words: [0; MASK_WORDS],
            tiles,
        }
    }

    pub fn is_set(&self, tile: u32) -> bool {
        tile < self.tiles && self.words[(tile / 64) as usize] & (1u64 << (tile % 64)) != 0
    }

    pub fn count(&self) -> u32 {
        self.words.iter().map(|w| w.count_ones()).sum()
    }

    /// Set tiles in increasing order.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.tiles).filter(|&t| self.is_set(t))
    }

    fn set(&mut self, tile: u32) {
        self.words[(tile / 64) as usize] |= 1u64 << (tile % 64);
    }
}

/// A committed layer slot as read back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LayerSlotInfo {
    /// The video-core run the layer was rendered for.
    pub run: RunId,
    pub frame: FrameId,
    pub scene_revision: u64,
    pub committed_at: MonoNs,
    pub meta_len: u32,
    pub mask: LayerMask,
}

fn decode_info(b: &[u8; INFO_LEN], tiles: u32) -> LayerSlotInfo {
    let u64_at = |o: usize| {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b[o - S_RUN..o - S_RUN + 8]);
        u64::from_le_bytes(a)
    };
    let mut a = [0u8; 4];
    a.copy_from_slice(&b[S_META_LEN - S_RUN..S_META_LEN - S_RUN + 4]);
    let meta_len = u32::from_le_bytes(a);
    let mut mask = LayerMask::empty(tiles);
    for (i, w) in mask.words.iter_mut().enumerate() {
        *w = u64_at(S_MASK + 8 * i);
    }
    // Bits beyond the tile count are never set by a writer; ignore them.
    LayerSlotInfo {
        run: RunId(u64_at(S_RUN)),
        frame: FrameId(u64_at(S_FRAME)),
        scene_revision: u64_at(S_REV),
        committed_at: MonoNs(u64_at(S_COMMIT)),
        meta_len,
        mask,
    }
}

fn read_spec(map: &Mapping, name: &str) -> Result<(Common, LayerRingSpec, Geometry), Error> {
    let common = header::validate(map, name, ObjectKind::LayerRing)?;
    let bad = |detail: &str| Error::Geometry {
        name: name.to_owned(),
        detail: detail.to_owned(),
    };
    let spec = LayerRingSpec {
        channel: common.channel.ok_or(bad("no channel"))?,
        slots: get_u32(map, OFF_SLOTS)?,
        tile_count: get_u32(map, OFF_TILES)?,
        tile_bytes: get_u32(map, OFF_TILE_BYTES)?,
        meta_capacity: get_u32(map, OFF_META_CAP)?,
    };
    let g = geometry(&spec, name)?;
    if g.total as u64 != common.total || g.stride as u64 != get_u64(map, OFF_STRIDE)? {
        return Err(bad(
            "header sizes disagree with the layout this build computes",
        ));
    }
    Ok((common, spec, g))
}

fn slot_base(spec: &LayerRingSpec, g: &Geometry, frame: FrameId) -> usize {
    SLOTS_OFFSET + (frame.0 % u64::from(spec.slots)) as usize * g.stride
}

/// The video core's side: creates the ring for its run, then maps it
/// read-only, so it can never write a layer itself.
#[derive(Debug)]
pub struct LayerRingOwner {
    map: Mapping,
    name: String,
    spec: LayerRingSpec,
    geom: Geometry,
    run: RunId,
    torn: u64,
    unlink_on_drop: bool,
}

impl LayerRingOwner {
    pub fn create(name: &str, spec: LayerRingSpec, run: RunId) -> Result<LayerRingOwner, Error> {
        let geom = geometry(&spec, name)?;
        {
            let rw = Mapping::create(name, geom.total)?;
            header::init(
                &rw,
                &Common {
                    kind: ObjectKind::LayerRing,
                    total: geom.total as u64,
                    pid: std::process::id(),
                    channel: Some(spec.channel),
                    run,
                    created: sys::now(),
                },
            )?;
            put_u32(&rw, OFF_SLOTS, spec.slots)?;
            put_u32(&rw, OFF_TILES, spec.tile_count)?;
            put_u32(&rw, OFF_TILE_BYTES, spec.tile_bytes)?;
            put_u32(&rw, OFF_META_CAP, spec.meta_capacity)?;
            put_u64(&rw, OFF_STRIDE, geom.stride as u64)?;
            header::publish(&rw)?;
        }
        let map = Mapping::open(name, Access::ReadOnly)?;
        Ok(LayerRingOwner {
            map,
            name: name.to_owned(),
            spec,
            geom,
            run,
            torn: 0,
            unlink_on_drop: false,
        })
    }

    /// Removes the name on drop (tests).
    pub fn set_unlink_on_drop(&mut self, on: bool) {
        self.unlink_on_drop = on;
    }

    pub fn spec(&self) -> &LayerRingSpec {
        &self.spec
    }

    pub fn run(&self) -> RunId {
        self.run
    }

    /// Torn reads detected and discarded so far.
    pub fn torn_reads(&self) -> u64 {
        self.torn
    }

    /// At the layer deadline: reads the layer for `frame` through `f` (which
    /// copies tiles out or mixes from copies). `Ok` only if the slot was
    /// committed for this run and frame no later than `deadline` and did not
    /// change while `f` ran; on any miss the frame goes out clean.
    pub fn read_with<T>(
        &mut self,
        frame: FrameId,
        deadline: MonoNs,
        f: impl FnOnce(&LayerView<'_>) -> T,
    ) -> Result<(LayerSlotInfo, T), ReadMiss> {
        let base = slot_base(&self.spec, &self.geom, frame);
        let seq = self.map.atomic(base).map_err(|_| ReadMiss::Corrupt)?;
        let s1 = seq.load(Ordering::Acquire);
        if s1 % 2 == 1 {
            return Err(ReadMiss::Busy);
        }
        if s1 == 0 {
            return Err(ReadMiss::NotYet);
        }
        let mut raw = [0u8; INFO_LEN];
        self.map
            .read(base + S_RUN, &mut raw)
            .map_err(|_| ReadMiss::Corrupt)?;
        fence(Ordering::Acquire);
        if seq.load(Ordering::Relaxed) != s1 {
            self.torn += 1;
            return Err(ReadMiss::Torn);
        }
        let info = decode_info(&raw, self.spec.tile_count);
        if info.run != self.run {
            return Err(ReadMiss::OtherRun);
        }
        match info.frame.cmp(&frame) {
            std::cmp::Ordering::Less => return Err(ReadMiss::NotYet),
            std::cmp::Ordering::Greater => return Err(ReadMiss::Overwritten),
            std::cmp::Ordering::Equal => {}
        }
        if info.committed_at > deadline {
            return Err(ReadMiss::Late);
        }
        if info.meta_len > self.spec.meta_capacity {
            return Err(ReadMiss::Corrupt);
        }
        let view = LayerView {
            map: &self.map,
            spec: &self.spec,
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
}

impl Drop for LayerRingOwner {
    fn drop(&mut self) {
        if self.unlink_on_drop {
            let _ = sys::unlink(&self.name);
        }
    }
}

/// A copy-only view of one layer slot during [`LayerRingOwner::read_with`].
#[derive(Debug)]
pub struct LayerView<'a> {
    map: &'a Mapping,
    spec: &'a LayerRingSpec,
    base: usize,
    info: LayerSlotInfo,
}

impl LayerView<'_> {
    pub fn info(&self) -> &LayerSlotInfo {
        &self.info
    }

    /// Copies tile `tile` into `dst` (exactly `tile_bytes` long). `false` if
    /// the tile is not set or `dst` has the wrong size.
    pub fn read_tile(&self, tile: u32, dst: &mut [u8]) -> bool {
        self.info.mask.is_set(tile)
            && dst.len() == self.spec.tile_bytes as usize
            && self
                .map
                .read(
                    self.base + S_TILES + tile as usize * self.spec.tile_bytes as usize,
                    dst,
                )
                .is_ok()
    }

    /// Copies the metadata block; returns its length (0 if `dst` is too
    /// small).
    pub fn read_meta(&self, dst: &mut [u8]) -> usize {
        let n = self.info.meta_len as usize;
        dst.get_mut(..n).map_or(0, |d| {
            if self.map.read(self.base + S_META, d).is_ok() {
                n
            } else {
                0
            }
        })
    }
}

/// The render's side: attaches read-write to the ring the video core
/// created.
#[derive(Debug)]
pub struct LayerRingWriter {
    map: Mapping,
    spec: LayerRingSpec,
    geom: Geometry,
    run: RunId,
}

impl LayerRingWriter {
    /// Attaches to the ring under `name`. Refuses another protocol version,
    /// another kind, and a ring whose shape is not `expected` (for example a
    /// different tile size).
    pub fn attach(name: &str, expected: &LayerRingSpec) -> Result<LayerRingWriter, Error> {
        let map = Mapping::open(name, Access::ReadWrite)?;
        let (common, spec, geom) = read_spec(&map, name)?;
        if spec != *expected {
            return Err(Error::Geometry {
                name: name.to_owned(),
                detail: format!("ring is {spec:?}, this render expects {expected:?}"),
            });
        }
        Ok(LayerRingWriter {
            map,
            spec,
            geom,
            run: common.run,
        })
    }

    pub fn spec(&self) -> &LayerRingSpec {
        &self.spec
    }

    /// The video-core run that created the ring.
    pub fn run(&self) -> RunId {
        self.run
    }

    /// Opens the slot of `frame` for writing (sequence odd). Dropping the
    /// returned writer without [`LayerSlotWriter::commit`] leaves the slot
    /// odd, so the video core outputs that frame clean.
    pub fn begin(&mut self, run: RunId, frame: FrameId) -> Result<LayerSlotWriter<'_>, Error> {
        let base = slot_base(&self.spec, &self.geom, frame);
        let tiles = self.spec.tile_count;
        let seq = self.map.atomic(base)?;
        let s = seq.load(Ordering::Relaxed);
        // A render that died inside the slot left it odd; stay odd.
        let odd = if s.is_multiple_of(2) { s + 1 } else { s + 2 };
        seq.store(odd, Ordering::Relaxed);
        fence(Ordering::Release);
        Ok(LayerSlotWriter {
            ring: self,
            base,
            odd,
            run,
            frame,
            mask: LayerMask::empty(tiles),
            meta_len: 0,
        })
    }
}

/// One open layer slot. Write the tiles with graphics, then commit.
#[derive(Debug)]
pub struct LayerSlotWriter<'a> {
    ring: &'a mut LayerRingWriter,
    base: usize,
    odd: u64,
    run: RunId,
    frame: FrameId,
    mask: LayerMask,
    meta_len: u32,
}

impl LayerSlotWriter<'_> {
    /// Writes tile `tile` (exactly `tile_bytes` long) and marks it set.
    pub fn write_tile(&mut self, tile: u32, bytes: &[u8]) -> Result<(), Error> {
        let s = &self.ring.spec;
        if tile >= s.tile_count || bytes.len() != s.tile_bytes as usize {
            return Err(Error::Geometry {
                name: format!("layer slot {}", self.frame.0),
                detail: format!(
                    "tile {tile} of {} bytes; ring has {} tiles of {}",
                    bytes.len(),
                    s.tile_count,
                    s.tile_bytes
                ),
            });
        }
        self.ring.map.write(
            self.base + S_TILES + tile as usize * s.tile_bytes as usize,
            bytes,
        )?;
        self.mask.set(tile);
        Ok(())
    }

    /// Sets the metadata block (pose source, confidences; the render's
    /// encoding).
    pub fn set_meta(&mut self, bytes: &[u8]) -> Result<(), Error> {
        if bytes.len() > self.ring.spec.meta_capacity as usize {
            return Err(Error::Geometry {
                name: format!("layer slot {}", self.frame.0),
                detail: format!("{} metadata bytes above capacity", bytes.len()),
            });
        }
        self.ring.map.write(self.base + S_META, bytes)?;
        self.meta_len = bytes.len() as u32;
        Ok(())
    }

    /// Publishes the slot: writes its header and mask, records the commit
    /// time, and makes the sequence even. Returns the commit time.
    pub fn commit(self, scene_revision: u64) -> Result<MonoNs, Error> {
        let m = &self.ring.map;
        let b = self.base;
        let at = sys::now();
        put_u64(m, b + S_RUN, self.run.0)?;
        put_u64(m, b + S_FRAME, self.frame.0)?;
        put_u64(m, b + S_REV, scene_revision)?;
        put_u64(m, b + S_COMMIT, at.0)?;
        put_u32(m, b + S_META_LEN, self.meta_len)?;
        put_u32(m, b + S_TILES_SET, self.mask.count())?;
        for (i, w) in self.mask.words.iter().enumerate() {
            put_u64(m, b + S_MASK + 8 * i, *w)?;
        }
        m.atomic(b)?.store(self.odd + 1, Ordering::Release);
        Ok(at)
    }
}

// COMMON_LEN documents where the object header starts; keep the constant
// referenced so the layout table above stays checked.
const _: () = assert!(OFF_SLOTS == COMMON_LEN);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_util::unique;

    fn spec() -> LayerRingSpec {
        LayerRingSpec {
            channel: ChannelId(1),
            slots: 8,
            tile_count: 300,
            tile_bytes: 32,
            meta_capacity: 128,
        }
    }

    #[test]
    fn house_ring_has_300_tiles() {
        let s = LayerRingSpec::house(ChannelId(0), 41_472);
        assert_eq!((s.slots, s.tile_count), (8, 300));
        assert!(geometry(&s, "x").is_ok());
    }

    #[test]
    fn committed_layer_reads_back_and_every_miss_is_named() {
        let name = unique("ly");
        let mut owner = LayerRingOwner::create(&name, spec(), RunId(9)).unwrap();
        owner.set_unlink_on_drop(true);
        let mut w = LayerRingWriter::attach(&name, &spec()).unwrap();
        assert_eq!(w.run(), RunId(9));
        let far = MonoNs(u64::MAX);
        assert_eq!(
            owner.read_with(FrameId(3), far, |_| ()).unwrap_err(),
            ReadMiss::NotYet
        );

        let mut s = w.begin(RunId(9), FrameId(3)).unwrap();
        s.write_tile(0, &[7; 32]).unwrap();
        s.write_tile(299, &[8; 32]).unwrap();
        assert!(s.write_tile(300, &[0; 32]).is_err());
        assert!(s.write_tile(1, &[0; 31]).is_err());
        s.set_meta(b"pose").unwrap();
        // Open slot: the video core sees it busy and outputs clean.
        let mut o2 = LayerRingOwner {
            map: Mapping::open(&name, Access::ReadOnly).unwrap(),
            name: name.clone(),
            spec: spec(),
            geom: geometry(&spec(), &name).unwrap(),
            run: RunId(9),
            torn: 0,
            unlink_on_drop: false,
        };
        assert_eq!(
            o2.read_with(FrameId(3), far, |_| ()).unwrap_err(),
            ReadMiss::Busy
        );
        let at = s.commit(42).unwrap();

        let (info, (t0, t299, t5, meta)) = owner
            .read_with(FrameId(3), at, |v| {
                let mut a = [0u8; 32];
                let mut b = [0u8; 32];
                let mut c = [0u8; 32];
                let mut m = [0u8; 16];
                let n = v.read_meta(&mut m);
                (
                    v.read_tile(0, &mut a).then_some(a),
                    v.read_tile(299, &mut b).then_some(b),
                    v.read_tile(5, &mut c),
                    m[..n].to_vec(),
                )
            })
            .unwrap();
        assert_eq!(
            (info.run, info.frame, info.scene_revision),
            (RunId(9), FrameId(3), 42)
        );
        assert_eq!(info.mask.iter().collect::<Vec<_>>(), vec![0, 299]);
        assert_eq!((t0, t299, t5), (Some([7; 32]), Some([8; 32]), false));
        assert_eq!(meta, b"pose");

        // Committed after the deadline: clean (SPEC §13.2).
        assert_eq!(
            owner
                .read_with(FrameId(3), MonoNs(at.0 - 1), |_| ())
                .unwrap_err(),
            ReadMiss::Late
        );
        // Another frame in the same slot.
        assert_eq!(
            owner.read_with(FrameId(11), far, |_| ()).unwrap_err(),
            ReadMiss::NotYet
        );
        // Rendered for another video-core run: never applied.
        let s = w.begin(RunId(8), FrameId(4)).unwrap();
        s.commit(1).unwrap();
        assert_eq!(
            owner.read_with(FrameId(4), far, |_| ()).unwrap_err(),
            ReadMiss::OtherRun
        );
        // A render that drops the slot without committing leaves it busy.
        let _open = w.begin(RunId(9), FrameId(5)).unwrap();
        assert_eq!(
            owner.read_with(FrameId(5), far, |_| ()).unwrap_err(),
            ReadMiss::Busy
        );
        // The video core cannot write its own ring.
        assert!(matches!(owner.map.write(0, &[0]), Err(Error::ReadOnly)));
    }

    #[test]
    fn a_render_expecting_another_shape_or_version_is_refused() {
        let name = unique("lv");
        let mut owner = LayerRingOwner::create(&name, spec(), RunId(1)).unwrap();
        owner.set_unlink_on_drop(true);
        let mut other = spec();
        other.tile_bytes = 64;
        assert!(matches!(
            LayerRingWriter::attach(&name, &other),
            Err(Error::Geometry { .. })
        ));
        let w = LayerRingWriter::attach(&name, &spec()).unwrap();
        header::set_version(&w.map, crate::PROTOCOL_VERSION + 1).unwrap();
        assert!(matches!(
            LayerRingWriter::attach(&name, &spec()),
            Err(Error::VersionMismatch { .. })
        ));
    }
}
