//! Layer tile encoding (SPEC §11.3): the render ↔ video-core contract, the
//! same words card M2-05's GPU layer writes.
//!
//! A frame is tiles of 96 x 72 pixels, tile `t = (y / 72) * tiles_x + x / 96`.
//! A tile is `72 * 240` little-endian `u32` words; row `r = y % 72` starts
//! at word `r * 240`:
//!
//! - luma, column `c = x % 96`, word `r * 240 + c`: `a_q | (y_g << 16)`
//!   (`a_q` alpha 0..=65535, `y_g` 10-bit graphic luma);
//! - chroma site `j = c / 2` (0..48), words `r * 240 + 96 + 3 * j`:
//!   `[a_c4, p_cb4, p_cr4]` with `a_c4 = A(xl) + 2 A(xc) + A(xr)` in `a_q`
//!   units (0..=262140) and `p_c4 = Σ w A (C - 512)` (`i32` bits), which the
//!   writer clamps to `±448 * a_c4`.
//!
//! The mixer (`video::mix`) reads only tiles in the layer mask; a sample
//! whose alpha is zero is never rewritten (T-PASS).

use notele_core::geometry::ImageSize;
use notele_core::video::{LAYER_TILE_HEIGHT_PX, LAYER_TILE_WIDTH_PX};
use notele_ipc::LayerMask;

/// Tile width in pixels (SPEC §11.3).
pub const TILE_W: u32 = LAYER_TILE_WIDTH_PX;
/// Tile height in pixels.
pub const TILE_H: u32 = LAYER_TILE_HEIGHT_PX;
/// Chroma sites per tile row (4:2:2).
pub const TILE_CHROMA_SITES: usize = TILE_W as usize / 2;
/// Words per tile row: 96 luma words + 48 chroma sites x 3 words.
pub const TILE_ROW_WORDS: usize = TILE_W as usize + 3 * TILE_CHROMA_SITES;
/// Words per tile.
pub const TILE_WORDS: usize = TILE_H as usize * TILE_ROW_WORDS;
/// Bytes per tile (the layer ring's `tile_bytes`).
pub const TILE_BYTES: u32 = (TILE_WORDS * 4) as u32;
/// Full luma alpha.
pub const ALPHA_MAX: u32 = 65_535;
/// Full chroma alpha (`[1 2 1]` weights of full luma alpha).
pub const ALPHA4_MAX: u32 = 4 * ALPHA_MAX;
/// The writer's clamp on `p_c4`: `|p_c4| <= 448 * a_c4`.
pub const CHROMA_CLAMP_PER_ALPHA: i64 = 448;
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

/// Word index of the luma word of pixel `(x, y)` inside its tile.
pub fn luma_word_index(x: u32, y: u32) -> usize {
    (y % TILE_H) as usize * TILE_ROW_WORDS + (x % TILE_W) as usize
}

/// Word index of the first chroma word (`a_c4`) of chroma site `cx`
/// (chroma-plane index, `x / 2`) in row `y` inside its tile.
pub fn chroma_word_index(cx: u32, y: u32) -> usize {
    (y % TILE_H) as usize * TILE_ROW_WORDS + TILE_W as usize + 3 * (cx as usize % TILE_CHROMA_SITES)
}

/// Encodes a luma word.
pub fn luma_word(a_q: u32, y_g: u32) -> u32 {
    (a_q & 0xFFFF) | ((y_g & SAMPLE_MASK) << 16)
}

/// `(a_q, y_g)` of a luma word.
pub fn decode_luma(word: u32) -> (u32, u32) {
    (word & 0xFFFF, (word >> 16) & SAMPLE_MASK)
}

/// The three words of a chroma site.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ChromaSite {
    pub a_c4: u32,
    pub p_cb4: i32,
    pub p_cr4: i32,
}

impl ChromaSite {
    pub fn to_words(self) -> [u32; 3] {
        [self.a_c4, self.p_cb4 as u32, self.p_cr4 as u32]
    }

    pub fn from_words(w: &[u32]) -> ChromaSite {
        ChromaSite {
            a_c4: w.first().copied().unwrap_or(0),
            p_cb4: w.get(1).copied().unwrap_or(0) as i32,
            p_cr4: w.get(2).copied().unwrap_or(0) as i32,
        }
    }

    /// Clamps `p` to the writer's bound for this alpha.
    pub fn clamp_p(a_c4: u32, p: i64) -> i32 {
        let bound = CHROMA_CLAMP_PER_ALPHA * i64::from(a_c4);
        p.clamp(-bound, bound) as i32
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
    fn constants_match_the_spec() {
        assert_eq!(TILE_ROW_WORDS, 240);
        assert_eq!(TILE_WORDS, 17_280);
        assert_eq!(TILE_BYTES, 69_120);
        assert_eq!(ALPHA4_MAX, 262_140);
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
        assert_eq!(luma_word_index(97, 73), 240 + 1);
        assert_eq!(chroma_word_index(49, 73), 240 + 96 + 3);
        assert_eq!(decode_luma(luma_word(65535, 700)), (65535, 700));
        assert_eq!(decode_luma(luma_word(0, 1023)), (0, 1023));
        let s = ChromaSite {
            a_c4: 262_140,
            p_cb4: -448 * 262_140,
            p_cr4: 7,
        };
        assert_eq!(ChromaSite::from_words(&s.to_words()), s);
        assert_eq!(ChromaSite::clamp_p(100, 1_000_000), 44_800);
        assert_eq!(ChromaSite::clamp_p(100, -1_000_000), -44_800);
        assert_eq!(ChromaSite::clamp_p(100, -5), -5);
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
        assert!(ts.tile_words(6).is_none());
    }
}
