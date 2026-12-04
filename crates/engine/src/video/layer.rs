//! Layer tile encoding (SPEC §11.3; D-034 b, d; D-035 a): the render ↔
//! video-core contract, the same words `crates/render/src/compositor/layer.rs`
//! writes. `notele-engine` does not depend on `notele-render`, so the layout
//! constants live in both crates and a test in each pins them to the numbers
//! in D-035 (a).
//!
//! A frame is tiles of 96 x 72 pixels, tile `t = (y / 72) * tiles_x + x / 96`
//! (row-major); the layer ring's mask says which tiles are present. A tile is
//! [`TILE_WORDS`] little-endian `u32` words in five sections (pixel
//! `p = y * 96 + x`, chroma site `k = x / 2`, both tile-local):
//!
//! | section | first word | words | contents |
//! |---|---|---|---|
//! | `alpha` | 0 | 3 456 | `A_q` as `u16` pairs, pixel `p` in word `p / 2`, even pixel in the low half |
//! | `py` | [`OFF_PY`] | 6 912 | `P_Y = A_q * (Y'_g16 - 64 * 16)` per pixel, `i32`, scale `65535 * 16` |
//! | `ac` | [`OFF_AC`] | 3 456 | `A_c = A_q[x-1] + 2 A_q[x] + A_q[x+1]` per site, `u32`, scale `4 * 65535` |
//! | `pcb` | [`OFF_PCB`] | 3 456 | `P_Cb` per site, `i32`, scale `4 * 65535 * 16` |
//! | `pcr` | [`OFF_PCR`] | 3 456 | `P_Cr` per site, `i32`, scale `4 * 65535 * 16` |
//!
//! The fill codes are carried in 1/16 of a 10-bit code ([`FILL_SCALE`]);
//! `P_C` is the `[1 2 1]` filter of the per-pixel premultiplied chroma
//! excursion `A_q * (C_g16 - 512 * 16)`, which the writer clamps to
//! `|P_C| <= A_c * 448 * 16` ([`CHROMA_EXCURSION`]). Because `ac` at a tile's
//! first site reads the last pixel of the tile to its left, a drawn pixel in
//! a tile's last column also marks the tile to its right present (D-034 d).
//!
//! The mixer (`video::mix`) reads only tiles in the layer mask; a sample
//! whose `alpha` (luma) or `ac` (chroma) is zero is never rewritten (T-PASS).

use notele_core::geometry::ImageSize;
use notele_core::video::{LAYER_TILE_HEIGHT_PX, LAYER_TILE_WIDTH_PX};
use notele_ipc::LayerMask;

/// Tile width in pixels (SPEC §11.3).
pub const TILE_W: u32 = LAYER_TILE_WIDTH_PX;
/// Tile height in pixels.
pub const TILE_H: u32 = LAYER_TILE_HEIGHT_PX;
/// Luma samples per tile.
pub const TILE_PIXELS: usize = (TILE_W * TILE_H) as usize;
/// Chroma sites per tile.
pub const TILE_SITES: usize = TILE_PIXELS / 2;
/// Chroma sites per tile row (4:2:2).
pub const TILE_CHROMA_SITES: usize = TILE_W as usize / 2;
/// First word of the `py` section.
pub const OFF_PY: usize = TILE_PIXELS / 2;
/// First word of the `ac` section.
pub const OFF_AC: usize = OFF_PY + TILE_PIXELS;
/// First word of the `pcb` section.
pub const OFF_PCB: usize = OFF_AC + TILE_SITES;
/// First word of the `pcr` section.
pub const OFF_PCR: usize = OFF_PCB + TILE_SITES;
/// Words per tile.
pub const TILE_WORDS: usize = OFF_PCR + TILE_SITES;
/// Bytes per tile (the layer ring's `tile_bytes`).
pub const TILE_BYTES: u32 = (TILE_WORDS * 4) as u32;
/// Full-scale luma alpha `A_q`.
pub const ALPHA_FULL: u32 = 65_535;
/// Fill codes are carried in 1/16 of a 10-bit code.
pub const FILL_SCALE: i32 = 16;
/// Full-scale chroma alpha `A_c`: four taps of [`ALPHA_FULL`].
pub const CHROMA_ALPHA_FULL: u32 = 4 * ALPHA_FULL;
/// Largest chroma excursion in codes (64 to 960 around 512); the writer
/// clamps `|P_C| <= A_c * CHROMA_EXCURSION * FILL_SCALE`.
pub const CHROMA_EXCURSION: i32 = 448;
/// Mask of a 10-bit sample.
pub const SAMPLE_MASK: u32 = 0x3FF;

/// Tiles across and down a raster of whole tiles; `None` if the raster is
/// not whole tiles.
pub fn tiles_for(raster: ImageSize) -> Option<(u32, u32)> {
    if raster.width == 0
        || raster.height == 0
        || !raster.width.is_multiple_of(TILE_W)
        || !raster.height.is_multiple_of(TILE_H)
    {
        return None;
    }
    Some((raster.width / TILE_W, raster.height / TILE_H))
}

/// Tile count of a raster of whole tiles.
pub fn tile_count(raster: ImageSize) -> Option<u32> {
    tiles_for(raster).map(|(x, y)| x * y)
}

/// Tile index of pixel `(x, y)`.
pub fn tile_index(x: u32, y: u32, tiles_x: u32) -> u32 {
    (y / TILE_H) * tiles_x + x / TILE_W
}

/// The writer's clamp on a premultiplied chroma excursion:
/// `|pc| <= ac * 448 * 16`.
pub fn clamp_pc(ac: u32, pc: i64) -> i32 {
    let bound = i64::from(ac) * i64::from(CHROMA_EXCURSION) * i64::from(FILL_SCALE);
    pc.clamp(-bound, bound) as i32
}

/// One tile's words, read-only. Coordinates are tile-local: `x < TILE_W`,
/// `y < TILE_H`, site `k < TILE_W / 2`.
#[derive(Clone, Copy, Debug)]
pub struct TileRef<'a> {
    words: &'a [u32],
}

impl<'a> TileRef<'a> {
    /// The first [`TILE_WORDS`] of `words`; `None` if there are fewer.
    pub fn new(words: &'a [u32]) -> Option<TileRef<'a>> {
        words.get(..TILE_WORDS).map(|words| TileRef { words })
    }

    /// `A_q` of pixel `(x, y)`.
    #[inline]
    pub fn alpha(&self, x: u32, y: u32) -> u32 {
        let p = (y * TILE_W + x) as usize;
        (self.words[p / 2] >> ((p & 1) * 16)) & 0xFFFF
    }

    /// `P_Y` (scale `65535 * 16`) of pixel `(x, y)`.
    #[inline]
    pub fn py(&self, x: u32, y: u32) -> i32 {
        self.words[OFF_PY + (y * TILE_W + x) as usize] as i32
    }

    /// `A_c` (scale `4 * 65535`) of chroma site `k` in row `y`.
    #[inline]
    pub fn ac(&self, k: u32, y: u32) -> u32 {
        self.words[OFF_AC + y as usize * TILE_CHROMA_SITES + k as usize]
    }

    /// `P_Cb` (scale `4 * 65535 * 16`) of chroma site `k` in row `y`.
    #[inline]
    pub fn pcb(&self, k: u32, y: u32) -> i32 {
        self.words[OFF_PCB + y as usize * TILE_CHROMA_SITES + k as usize] as i32
    }

    /// `P_Cr` (scale `4 * 65535 * 16`) of chroma site `k` in row `y`.
    #[inline]
    pub fn pcr(&self, k: u32, y: u32) -> i32 {
        self.words[OFF_PCR + y as usize * TILE_CHROMA_SITES + k as usize] as i32
    }

    /// The tile's words.
    pub fn words(&self) -> &'a [u32] {
        self.words
    }
}

/// One tile's words, writable (the test render and tests write what a real
/// render would).
#[derive(Debug)]
pub struct TileMut<'a> {
    words: &'a mut [u32],
}

impl<'a> TileMut<'a> {
    /// The first [`TILE_WORDS`] of `words`; `None` if there are fewer.
    pub fn new(words: &'a mut [u32]) -> Option<TileMut<'a>> {
        words.get_mut(..TILE_WORDS).map(|words| TileMut { words })
    }

    /// Sets `A_q` of pixel `(x, y)` (`aq <= ALPHA_FULL`).
    pub fn set_alpha(&mut self, x: u32, y: u32, aq: u32) {
        debug_assert!(aq <= ALPHA_FULL);
        let p = (y * TILE_W + x) as usize;
        let shift = (p & 1) * 16;
        let w = &mut self.words[p / 2];
        *w = (*w & !(0xFFFF << shift)) | ((aq & 0xFFFF) << shift);
    }

    /// Sets `P_Y` of pixel `(x, y)`.
    pub fn set_py(&mut self, x: u32, y: u32, py: i32) {
        self.words[OFF_PY + (y * TILE_W + x) as usize] = py as u32;
    }

    /// Sets `A_c`, `P_Cb` and `P_Cr` of chroma site `k` in row `y`.
    pub fn set_chroma(&mut self, k: u32, y: u32, ac: u32, pcb: i32, pcr: i32) {
        let i = y as usize * TILE_CHROMA_SITES + k as usize;
        self.words[OFF_AC + i] = ac;
        self.words[OFF_PCB + i] = pcb as u32;
        self.words[OFF_PCR + i] = pcr as u32;
    }

    /// The tile, read-only.
    pub fn as_ref(&self) -> TileRef<'_> {
        TileRef { words: self.words }
    }
}

/// Which tiles hold graphics: the ring's own mask, or a sorted list of
/// tile indices (tests, the checker and the test render, which have no
/// ring slot to read a `LayerMask` from).
#[derive(Clone, Copy, Debug)]
pub enum MaskRef<'a> {
    Ipc(&'a LayerMask),
    /// Sorted, unique tile indices.
    Tiles(&'a [u32]),
}

impl<'a> MaskRef<'a> {
    pub fn is_set(&self, tile: u32) -> bool {
        match self {
            MaskRef::Ipc(m) => m.is_set(tile),
            MaskRef::Tiles(t) => t.binary_search(&tile).is_ok(),
        }
    }

    /// Set tiles below `end`, in increasing order. Allocation-free.
    pub fn iter(&self, end: u32) -> MaskIter<'a> {
        match *self {
            MaskRef::Ipc(m) => MaskIter::Ipc {
                mask: m,
                next: 0,
                end,
            },
            MaskRef::Tiles(t) => MaskIter::Tiles {
                iter: t.iter(),
                end,
            },
        }
    }
}

/// See [`MaskRef::iter`].
pub enum MaskIter<'a> {
    Ipc {
        mask: &'a LayerMask,
        next: u32,
        end: u32,
    },
    Tiles {
        iter: std::slice::Iter<'a, u32>,
        end: u32,
    },
}

impl Iterator for MaskIter<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<u32> {
        match self {
            MaskIter::Ipc { mask, next, end } => {
                while *next < *end {
                    let t = *next;
                    *next += 1;
                    if mask.is_set(t) {
                        return Some(t);
                    }
                }
                None
            }
            MaskIter::Tiles { iter, end } => {
                for &t in iter.by_ref() {
                    if t < *end {
                        return Some(t);
                    }
                }
                None
            }
        }
    }
}

/// A frame's worth of layer tiles: `words` holds tile `t` at
/// `t * TILE_WORDS` (a full-frame scratch); tiles not in `mask` are never
/// read.
#[derive(Clone, Copy, Debug)]
pub struct TileSet<'a> {
    pub mask: MaskRef<'a>,
    pub words: &'a [u32],
    pub tiles_x: u32,
    pub tiles_y: u32,
}

impl<'a> TileSet<'a> {
    pub fn tile_total(&self) -> u32 {
        self.tiles_x * self.tiles_y
    }

    /// The words of tile `t`, if the scratch holds it.
    pub fn tile_words(&self, t: u32) -> Option<&'a [u32]> {
        let start = t as usize * TILE_WORDS;
        self.words.get(start..start + TILE_WORDS)
    }

    /// Tile `t`, if the scratch holds it (the mask is not consulted).
    pub fn tile(&self, t: u32) -> Option<TileRef<'a>> {
        self.tile_words(t).and_then(TileRef::new)
    }

    /// Tiles in the mask, in increasing order.
    pub fn tiles(&self) -> MaskIter<'a> {
        self.mask.iter(self.tile_total())
    }

    /// `(tx, ty)` of tile `t`.
    pub fn tile_xy(&self, t: u32) -> (u32, u32) {
        (t % self.tiles_x, t / self.tiles_x)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_the_merged_contract() {
        // D-035 (a): the compositor's layout, pinned in both crates.
        assert_eq!(TILE_PIXELS, 6_912);
        assert_eq!(TILE_SITES, 3_456);
        assert_eq!(OFF_PY, 3_456);
        assert_eq!(OFF_AC, 10_368);
        assert_eq!(OFF_PCB, 13_824);
        assert_eq!(OFF_PCR, 17_280);
        assert_eq!(TILE_WORDS, 20_736);
        assert_eq!(TILE_BYTES, 82_944);
        assert_eq!(ALPHA_FULL, 65_535);
        assert_eq!(CHROMA_ALPHA_FULL, 262_140);
        assert_eq!(FILL_SCALE, 16);
        assert_eq!(CHROMA_EXCURSION, 448);
        assert_eq!(tiles_for(ImageSize::HD_1080), Some((20, 15)));
        assert_eq!(tile_count(ImageSize::HD_1080), Some(300));
        assert_eq!(
            tiles_for(ImageSize {
                width: 384,
                height: 288
            }),
            Some((4, 4))
        );
        assert_eq!(
            tiles_for(ImageSize {
                width: 960,
                height: 540
            }),
            None
        );
        assert_eq!(tile_index(95, 71, 20), 0);
        assert_eq!(tile_index(96, 71, 20), 1);
        assert_eq!(tile_index(0, 72, 20), 20);
        // The writer's clamp.
        assert_eq!(clamp_pc(100, 1_000_000_000), 100 * 448 * 16);
        assert_eq!(clamp_pc(100, -1_000_000_000), -100 * 448 * 16);
        assert_eq!(clamp_pc(100, -5), -5);
        assert_eq!(clamp_pc(CHROMA_ALPHA_FULL, i64::MAX), 262_140 * 448 * 16);
    }

    #[test]
    fn accessors_read_hand_written_words() {
        let mut words = vec![0u32; TILE_WORDS];
        // Row 3, pixels 10 (even, low half) and 11 (odd, high half):
        // p = 3 * 96 + 10 = 298, word 149.
        words[149] = 0x1234_ABCD;
        // Row 71, pixel 95: p = 6911, word 3455, high half.
        words[3455] = 0xFFFF_0000;
        // py of pixel (10, 3): word OFF_PY + 298; negative, two's complement.
        words[OFF_PY + 298] = (-123_456i32) as u32;
        words[OFF_PY + 6911] = 1_005_569_040; // 65535 * (1023 * 16 - 64 * 16)
        // Chroma site k = 5 in row 3: index 3 * 48 + 5 = 149.
        words[OFF_AC + 149] = 262_140;
        words[OFF_PCB + 149] = (-1_879_019_520i32) as u32; // -262140 * 448 * 16
        words[OFF_PCR + 149] = 1_879_019_520;
        // Site k = 47 in row 71: index 3455.
        words[OFF_AC + 3455] = 7;
        words[OFF_PCB + 3455] = (-1i32) as u32;
        words[OFF_PCR + 3455] = 1;

        let t = TileRef::new(&words).unwrap();
        assert_eq!(t.alpha(10, 3), 0xABCD);
        assert_eq!(t.alpha(11, 3), 0x1234);
        assert_eq!(t.alpha(12, 3), 0);
        assert_eq!(t.alpha(95, 71), 0xFFFF);
        assert_eq!(t.alpha(94, 71), 0);
        assert_eq!(t.py(10, 3), -123_456);
        assert_eq!(t.py(95, 71), 1_005_569_040);
        assert_eq!(t.py(11, 3), 0);
        assert_eq!(t.ac(5, 3), 262_140);
        assert_eq!(t.pcb(5, 3), -1_879_019_520);
        assert_eq!(t.pcr(5, 3), 1_879_019_520);
        assert_eq!(t.ac(47, 71), 7);
        assert_eq!(t.pcb(47, 71), -1);
        assert_eq!(t.pcr(47, 71), 1);
        assert_eq!(t.ac(4, 3), 0);
        assert_eq!(t.words().len(), TILE_WORDS);
        // A short slice is not a tile.
        assert!(TileRef::new(&words[..TILE_WORDS - 1]).is_none());
    }

    #[test]
    fn setters_write_what_the_accessors_read() {
        let mut words = vec![0u32; TILE_WORDS];
        {
            let mut t = TileMut::new(&mut words).unwrap();
            t.set_alpha(95, 71, 65_535);
            t.set_alpha(94, 71, 1);
            t.set_alpha(0, 0, 0x5555);
            t.set_alpha(1, 0, 0xAAAA);
            t.set_py(95, 71, -123_456);
            t.set_py(0, 0, 7);
            t.set_chroma(47, 71, 262_140, -2_000_000_000, 2_000_000_000);
            t.set_chroma(0, 0, 3, -1, 1);
            // Overwriting one half leaves the other.
            t.set_alpha(0, 0, 0x1111);
            let r = t.as_ref();
            assert_eq!(r.alpha(0, 0), 0x1111);
            assert_eq!(r.alpha(1, 0), 0xAAAA);
        }
        assert_eq!(words[0], 0xAAAA_1111);
        assert_eq!(words[3455], 0xFFFF_0001);
        assert_eq!(words[OFF_PY], 7);
        assert_eq!(words[OFF_PY + 6911], (-123_456i32) as u32);
        assert_eq!(words[OFF_AC], 3);
        assert_eq!(words[OFF_PCB], u32::MAX);
        assert_eq!(words[OFF_PCR], 1);
        let t = TileRef::new(&words).unwrap();
        assert_eq!(t.alpha(95, 71), 65_535);
        assert_eq!(t.alpha(94, 71), 1);
        assert_eq!(t.alpha(93, 71), 0);
        assert_eq!(t.py(95, 71), -123_456);
        assert_eq!(t.ac(47, 71), 262_140);
        assert_eq!(t.pcb(47, 71), -2_000_000_000);
        assert_eq!(t.pcr(47, 71), 2_000_000_000);
        assert_eq!(t.ac(0, 0), 3);
        assert_eq!(t.pcb(0, 0), -1);
        assert_eq!(t.pcr(0, 0), 1);
        let mut short = vec![0u32; 10];
        assert!(TileMut::new(&mut short).is_none());
    }

    #[test]
    fn tile_mask_iterates_sorted_and_bounded() {
        let idx = [1u32, 4, 5, 300];
        let words = vec![0u32; 6 * TILE_WORDS];
        let ts = TileSet {
            mask: MaskRef::Tiles(&idx),
            words: &words,
            tiles_x: 3,
            tiles_y: 2,
        };
        assert_eq!(ts.tiles().collect::<Vec<_>>(), vec![1, 4, 5]);
        assert!(ts.mask.is_set(4));
        assert!(!ts.mask.is_set(3));
        assert_eq!(ts.tile_xy(4), (1, 1));
        assert!(ts.tile_words(5).is_some());
        assert!(ts.tile(5).is_some());
        assert!(ts.tile_words(6).is_none());
        assert!(ts.tile(6).is_none());
    }
}
