//! The 96 x 72 tile layer (docs/SPEC.md §11.3; card M2-05): what the render
//! process publishes to the video core, as integers, so the mix is
//! bit-exact on every machine.
//!
//! # Per-sample contents
//!
//! Alpha `A` is a 16-bit integer `A_q` (0 to 65535 for 0 to 1). The fill
//! codes are carried in 1/16 of a 10-bit code (`FILL_SCALE`): a flat colour
//! converted from R'G'B' and the texture-through excursion are not whole
//! codes, and 1/16 keeps every premultiplied product an exact `i32`:
//!
//! - per pixel: `alpha = A_q`; `py = A_q * (Y'_g16 - 64 * 16)`, the
//!   premultiplied luma excursion `P_Y` at scale `65535 * 16`;
//! - per chroma site (even pixel `x`, co-sited): `ac = A_q[x-1] + 2 A_q[x] +
//!   A_q[x+1]`, the `[1 2 1] / 4` chroma alpha `A_c` at scale `4 * 65535`;
//!   `pcb`, `pcr` = the same filter of the per-pixel premultiplied chroma
//!   excursion `A_q * (C_g16 - 512 * 16)` (D-031 b), at scale
//!   `4 * 65535 * 16`, clamped to `|pc| <= ac * 448 * 16`. The tap at
//!   `x - 1 = -1` repeats pixel 0.
//!
//! Where `A_q = 0` the luma sample passes through; where `ac = 0` the chroma
//! sample does. A tile is active when any of its `alpha` or `ac` samples is
//! non-zero; only active tiles are stored. Because `ac` at a tile's first
//! chroma site reads the last (odd) pixel of the tile to its left, a soft
//! edge ending on a tile boundary activates the next tile too (the T-PASS
//! tile-edge case).
//!
//! # Memory layout of one tile
//!
//! `TILE_WORDS` little-endian `u32` words, in this order: `alpha` packed two
//! `u16` per word (even pixel low), `py` as `i32`, `ac` as `u32`, `pcb` and
//! `pcr` as `i32`. The GPU packing pass (`compositor.wgsl`) and the CPU
//! reference ([`super::reference`]) write this same layout; the readback is a
//! plain buffer copy of the active tiles, so it needs no 256-byte row
//! alignment (the §11.3 choice: tiles are packed by a compute pass, not
//! copied from a texture).

use notele_core::geometry::ImageSize;
use notele_core::video::{LAYER_TILE_HEIGHT_PX, LAYER_TILE_WIDTH_PX};

/// Tile width in pixels (two v210 blocks).
pub const TILE_W: u32 = LAYER_TILE_WIDTH_PX;
/// Tile height in pixels.
pub const TILE_H: u32 = LAYER_TILE_HEIGHT_PX;
/// Luma samples per tile.
pub const TILE_PIXELS: usize = (TILE_W * TILE_H) as usize;
/// Chroma sites per tile.
pub const TILE_SITES: usize = TILE_PIXELS / 2;
/// Full-scale alpha.
pub const ALPHA_FULL: u32 = 65535;
/// Fill codes are carried in 1/16 of a code.
pub const FILL_SCALE: i32 = 16;
/// `ac` full scale: four taps of `ALPHA_FULL`.
pub const CHROMA_ALPHA_FULL: u32 = 4 * ALPHA_FULL;
/// Largest chroma excursion (codes 64 to 960 around 512).
pub const CHROMA_EXCURSION: i32 = 448;
/// The `tile_slot` value of an inactive tile.
pub const NO_SLOT: u32 = u32::MAX;

const ALPHA_WORDS: usize = TILE_PIXELS / 2;
const PY_WORDS: usize = TILE_PIXELS;
const AC_WORDS: usize = TILE_SITES;
const PC_WORDS: usize = TILE_SITES;
const OFF_PY: usize = ALPHA_WORDS;
const OFF_AC: usize = OFF_PY + PY_WORDS;
const OFF_PCB: usize = OFF_AC + AC_WORDS;
const OFF_PCR: usize = OFF_PCB + PC_WORDS;
/// Words per stored tile.
pub const TILE_WORDS: usize = OFF_PCR + PC_WORDS;
/// Bytes per stored tile.
pub const TILE_BYTES: usize = TILE_WORDS * 4;

/// Why a raster or a layer is unusable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LayerError {
    /// The raster is not a whole number of tiles (SPEC §11.3: 1080 rows
    /// are 15 tiles, no partial row; a tile layer for another raster needs
    /// a decision first).
    Partial { raster: ImageSize },
    /// The slot table or the word buffer does not match the raster.
    Shape(String),
}

impl std::fmt::Display for LayerError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LayerError::Partial { raster } => write!(
                f,
                "raster {}x{} is not a whole number of {TILE_W}x{TILE_H} tiles",
                raster.width, raster.height
            ),
            LayerError::Shape(s) => write!(f, "layer: {s}"),
        }
    }
}

impl std::error::Error for LayerError {}

/// The tile grid of a raster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileGrid {
    pub cols: u32,
    pub rows: u32,
}

impl TileGrid {
    pub fn count(&self) -> usize {
        (self.cols * self.rows) as usize
    }

    /// Row-major tile index of tile `(col, row)`.
    pub fn index(&self, col: u32, row: u32) -> usize {
        (row * self.cols + col) as usize
    }

    /// The tile containing pixel `(x, y)`.
    pub fn tile_of(&self, x: u32, y: u32) -> (u32, u32) {
        (x / TILE_W, y / TILE_H)
    }
}

/// The grid for `raster`; `Err` unless it is a whole number of tiles.
pub fn tile_grid(raster: ImageSize) -> Result<TileGrid, LayerError> {
    if raster.width == 0
        || raster.height == 0
        || !raster.width.is_multiple_of(TILE_W)
        || !raster.height.is_multiple_of(TILE_H)
    {
        return Err(LayerError::Partial { raster });
    }
    Ok(TileGrid {
        cols: raster.width / TILE_W,
        rows: raster.height / TILE_H,
    })
}

/// One stored tile, read-only.
#[derive(Clone, Copy, Debug)]
pub struct TileRef<'a> {
    words: &'a [u32],
}

impl<'a> TileRef<'a> {
    /// `A_q` of the tile pixel `(x, y)`, `x < TILE_W`, `y < TILE_H`.
    pub fn alpha(&self, x: u32, y: u32) -> u32 {
        let p = (y * TILE_W + x) as usize;
        (self.words[p / 2] >> ((p & 1) * 16)) & 0xffff
    }

    /// `P_Y` (scale `65535 * 16`) of the tile pixel `(x, y)`.
    pub fn py(&self, x: u32, y: u32) -> i32 {
        self.words[OFF_PY + (y * TILE_W + x) as usize] as i32
    }

    /// `A_c` (scale `4 * 65535`) of chroma site `k` (`k < TILE_W / 2`) in row
    /// `y`.
    pub fn ac(&self, k: u32, y: u32) -> u32 {
        self.words[OFF_AC + (y * (TILE_W / 2) + k) as usize]
    }

    /// `P_Cb` (scale `4 * 65535 * 16`) of chroma site `k` in row `y`.
    pub fn pcb(&self, k: u32, y: u32) -> i32 {
        self.words[OFF_PCB + (y * (TILE_W / 2) + k) as usize] as i32
    }

    /// `P_Cr` (scale `4 * 65535 * 16`) of chroma site `k` in row `y`.
    pub fn pcr(&self, k: u32, y: u32) -> i32 {
        self.words[OFF_PCR + (y * (TILE_W / 2) + k) as usize] as i32
    }

    /// The raw words of the tile.
    pub fn words(&self) -> &'a [u32] {
        self.words
    }
}

/// One stored tile, writable (the CPU reference and tests).
#[derive(Debug)]
pub struct TileMut<'a> {
    words: &'a mut [u32],
}

impl TileMut<'_> {
    pub fn set_alpha(&mut self, x: u32, y: u32, aq: u32) {
        debug_assert!(aq <= ALPHA_FULL);
        let p = (y * TILE_W + x) as usize;
        let shift = (p & 1) * 16;
        let w = &mut self.words[p / 2];
        *w = (*w & !(0xffff << shift)) | ((aq & 0xffff) << shift);
    }

    pub fn set_py(&mut self, x: u32, y: u32, py: i32) {
        self.words[OFF_PY + (y * TILE_W + x) as usize] = py as u32;
    }

    pub fn set_chroma(&mut self, k: u32, y: u32, ac: u32, pcb: i32, pcr: i32) {
        let i = (y * (TILE_W / 2) + k) as usize;
        self.words[OFF_AC + i] = ac;
        self.words[OFF_PCB + i] = pcb as u32;
        self.words[OFF_PCR + i] = pcr as u32;
    }

    pub fn as_ref(&self) -> TileRef<'_> {
        TileRef { words: self.words }
    }
}

/// The layer of one frame: the active tiles and where they sit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TileLayer {
    raster: ImageSize,
    grid: TileGrid,
    /// Per tile (row-major): the stored tile's index, or `NO_SLOT`.
    slots: Vec<u32>,
    /// `TILE_WORDS` per stored tile, in slot order.
    words: Vec<u32>,
}

impl TileLayer {
    /// A layer with no active tile.
    pub fn empty(raster: ImageSize) -> Result<TileLayer, LayerError> {
        let grid = tile_grid(raster)?;
        Ok(TileLayer {
            raster,
            grid,
            slots: vec![NO_SLOT; grid.count()],
            words: Vec::new(),
        })
    }

    /// A layer from a slot table and the stored tiles' words (the GPU
    /// readback). Every slot must be `NO_SLOT` or a distinct index below the
    /// number of stored tiles.
    pub fn from_parts(
        raster: ImageSize,
        slots: Vec<u32>,
        words: Vec<u32>,
    ) -> Result<TileLayer, LayerError> {
        let grid = tile_grid(raster)?;
        if slots.len() != grid.count() {
            return Err(LayerError::Shape(format!(
                "{} slots for {} tiles",
                slots.len(),
                grid.count()
            )));
        }
        if !words.len().is_multiple_of(TILE_WORDS) {
            return Err(LayerError::Shape(format!(
                "{} words is not a whole number of tiles",
                words.len()
            )));
        }
        let stored = words.len() / TILE_WORDS;
        let mut seen = vec![false; stored];
        for &s in &slots {
            if s == NO_SLOT {
                continue;
            }
            match seen.get_mut(s as usize) {
                Some(flag) if !*flag => *flag = true,
                _ => {
                    return Err(LayerError::Shape(format!(
                        "slot {s} is out of range or repeated ({stored} tiles stored)"
                    )));
                }
            }
        }
        if seen.iter().any(|f| !f) {
            return Err(LayerError::Shape(
                "a stored tile is referenced by no slot".into(),
            ));
        }
        Ok(TileLayer {
            raster,
            grid,
            slots,
            words,
        })
    }

    pub fn raster(&self) -> ImageSize {
        self.raster
    }

    pub fn grid(&self) -> TileGrid {
        self.grid
    }

    /// Number of stored (active) tiles.
    pub fn active_tiles(&self) -> usize {
        self.words.len() / TILE_WORDS
    }

    /// Bytes the stored tiles occupy.
    pub fn bytes(&self) -> usize {
        self.words.len() * 4
    }

    /// The slot table, `NO_SLOT` for inactive tiles.
    pub fn slots(&self) -> &[u32] {
        &self.slots
    }

    /// Whether tile `(col, row)` is stored.
    pub fn is_active(&self, col: u32, row: u32) -> bool {
        self.slots[self.grid.index(col, row)] != NO_SLOT
    }

    /// Tile `(col, row)` if it is stored.
    pub fn tile(&self, col: u32, row: u32) -> Option<TileRef<'_>> {
        let s = self.slots[self.grid.index(col, row)];
        (s != NO_SLOT).then(|| TileRef {
            words: &self.words[s as usize * TILE_WORDS..(s as usize + 1) * TILE_WORDS],
        })
    }

    /// Activates tile `(col, row)` (zero-filled if new) and returns it for
    /// writing.
    pub fn tile_mut(&mut self, col: u32, row: u32) -> TileMut<'_> {
        let i = self.grid.index(col, row);
        if self.slots[i] == NO_SLOT {
            self.slots[i] = self.active_tiles() as u32;
            self.words.resize(self.words.len() + TILE_WORDS, 0);
        }
        let s = self.slots[i] as usize;
        TileMut {
            words: &mut self.words[s * TILE_WORDS..(s + 1) * TILE_WORDS],
        }
    }

    /// Drops stored tiles whose every sample is zero (the CPU reference
    /// activates tiles as it writes; the GPU only stores active ones).
    pub fn prune(&mut self) {
        let mut slots = vec![NO_SLOT; self.slots.len()];
        let mut words = Vec::with_capacity(self.words.len());
        for (i, &s) in self.slots.iter().enumerate() {
            if s == NO_SLOT {
                continue;
            }
            let tile = &self.words[s as usize * TILE_WORDS..(s as usize + 1) * TILE_WORDS];
            if tile[..OFF_PY].iter().any(|&w| w != 0)
                || tile[OFF_AC..OFF_PCB].iter().any(|&w| w != 0)
            {
                slots[i] = (words.len() / TILE_WORDS) as u32;
                words.extend_from_slice(tile);
            }
        }
        self.slots = slots;
        self.words = words;
    }

    /// `A_q` of frame pixel `(x, y)`; 0 outside active tiles.
    pub fn alpha_at(&self, x: u32, y: u32) -> u32 {
        let (c, r) = self.grid.tile_of(x, y);
        self.tile(c, r)
            .map_or(0, |t| t.alpha(x % TILE_W, y % TILE_H))
    }

    /// `(A_q, P_Y)` of frame pixel `(x, y)`; zeros outside active tiles.
    pub fn luma_at(&self, x: u32, y: u32) -> (u32, i32) {
        let (c, r) = self.grid.tile_of(x, y);
        self.tile(c, r).map_or((0, 0), |t| {
            (
                t.alpha(x % TILE_W, y % TILE_H),
                t.py(x % TILE_W, y % TILE_H),
            )
        })
    }

    /// `(A_c, P_Cb, P_Cr)` of frame chroma site `k` (pixel `2k`) in row `y`;
    /// zeros outside active tiles.
    pub fn chroma_at(&self, k: u32, y: u32) -> (u32, i32, i32) {
        let (c, r) = self.grid.tile_of(2 * k, y);
        self.tile(c, r).map_or((0, 0, 0), |t| {
            let kk = k % (TILE_W / 2);
            (
                t.ac(kk, y % TILE_H),
                t.pcb(kk, y % TILE_H),
                t.pcr(kk, y % TILE_H),
            )
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raster(w: u32, h: u32) -> ImageSize {
        ImageSize {
            width: w,
            height: h,
        }
    }

    #[test]
    fn tile_layout_constants() {
        assert_eq!(TILE_PIXELS, 6912);
        assert_eq!(TILE_SITES, 3456);
        // alpha 3456 + py 6912 + ac 3456 + pcb 3456 + pcr 3456
        assert_eq!(TILE_WORDS, 20736);
        assert_eq!(TILE_BYTES, 82944);
        // A whole 1080 frame fits the §11.3 count.
        let g = tile_grid(raster(1920, 1080)).unwrap();
        assert_eq!((g.cols, g.rows, g.count()), (20, 15, 300));
    }

    #[test]
    fn partial_rasters_are_refused() {
        assert_eq!(
            tile_grid(raster(1280, 720)),
            Err(LayerError::Partial {
                raster: raster(1280, 720)
            })
        );
        assert!(tile_grid(raster(0, 72)).is_err());
    }

    #[test]
    fn samples_round_trip_through_the_word_layout() {
        let mut layer = TileLayer::empty(raster(192, 144)).unwrap();
        {
            let mut t = layer.tile_mut(1, 1);
            t.set_alpha(95, 71, 65535);
            t.set_alpha(94, 71, 1);
            t.set_py(95, 71, -123_456);
            t.set_chroma(47, 71, 262140, -2_000_000_000, 2_000_000_000);
        }
        assert_eq!(layer.active_tiles(), 1);
        assert!(!layer.is_active(0, 0));
        let t = layer.tile(1, 1).unwrap();
        assert_eq!(t.alpha(95, 71), 65535);
        assert_eq!(t.alpha(94, 71), 1);
        assert_eq!(t.alpha(93, 71), 0);
        assert_eq!(t.py(95, 71), -123_456);
        assert_eq!(t.ac(47, 71), 262140);
        assert_eq!(t.pcb(47, 71), -2_000_000_000);
        assert_eq!(t.pcr(47, 71), 2_000_000_000);
        assert_eq!(layer.luma_at(191, 143), (65535, -123_456));
        assert_eq!(
            layer.chroma_at(95, 143),
            (262140, -2_000_000_000, 2_000_000_000)
        );
        assert_eq!(layer.luma_at(0, 0), (0, 0));
        // Reassembling from parts gives the same layer.
        let again = TileLayer::from_parts(
            raster(192, 144),
            layer.slots().to_vec(),
            layer.words.clone(),
        )
        .unwrap();
        assert_eq!(again, layer);
    }

    #[test]
    fn prune_drops_all_zero_tiles() {
        let mut layer = TileLayer::empty(raster(192, 72)).unwrap();
        layer.tile_mut(0, 0);
        layer.tile_mut(1, 0).set_chroma(0, 0, 3, 0, 0);
        assert_eq!(layer.active_tiles(), 2);
        layer.prune();
        assert_eq!(layer.active_tiles(), 1);
        assert!(!layer.is_active(0, 0));
        assert_eq!(layer.chroma_at(48, 0), (3, 0, 0));
    }

    #[test]
    fn from_parts_checks_the_slot_table() {
        let r = raster(192, 72);
        assert!(TileLayer::from_parts(r, vec![NO_SLOT], vec![]).is_err());
        assert!(TileLayer::from_parts(r, vec![0, 0], vec![0; TILE_WORDS]).is_err());
        assert!(TileLayer::from_parts(r, vec![1, NO_SLOT], vec![0; TILE_WORDS]).is_err());
        assert!(TileLayer::from_parts(r, vec![NO_SLOT; 2], vec![0; TILE_WORDS]).is_err());
        assert!(TileLayer::from_parts(r, vec![NO_SLOT, 0], vec![0; TILE_WORDS]).is_ok());
    }
}
