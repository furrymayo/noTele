//! The mix (docs/SPEC.md §11.3; card M2-05): the tile layer into a 10-bit
//! Y'CbCr 4:2:2 frame, in place, for both memory layouts (§6.3).
//!
//! With `A = alpha / 65535`, `P_Y = py / (65535 * 16)`, `A_c = ac / 262140`
//! and `P_C = pc / (262140 * 16)` (see [`super::layer`]) the SPEC's
//!
//! ```text
//! Y'_out = clamp(round(64  + (Y'_v - 64)  * (1 - A)   + P_Y), 4, 1019)
//! C_out  = clamp(round(512 + (C_v  - 512) * (1 - A_c) + P_C), 4, 1019)
//! ```
//!
//! is evaluated in integers: `64 + round((Y'_v - 64) * 16 * (65535 - alpha) +
//! py, 65535 * 16)` where `round(n, d)` is `floor((n + d / 2) / d)`, ties up,
//! for either sign of `n`. Where `alpha = 0` (luma) or `ac = 0` (chroma) the
//! sample is copied, never recomputed. [`mix_reference`] is the plain
//! whole-frame statement of the same formula with `i128` arithmetic; the
//! tiled [`mix_planar16`] and the group-packed [`mix_v210`] must match it
//! bit for bit (tests in `compositor::tests`).

use super::layer::{ALPHA_FULL, CHROMA_ALPHA_FULL, FILL_SCALE, NO_SLOT, TILE_H, TILE_W, TileLayer};
use notele_core::video::{
    MAX_LEGAL_CODE_10, MIN_LEGAL_CODE_10, V210_BYTES_PER_BLOCK, V210_PIXELS_PER_BLOCK,
};
use notele_matte::frame::FrameView;

/// What a mix wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MixStats {
    /// Active tiles visited.
    pub tiles: usize,
    /// Luma samples recomputed (`alpha > 0`).
    pub luma_written: u64,
    /// Chroma sites recomputed (`ac > 0`), two samples each.
    pub chroma_sites_written: u64,
}

/// Why a mix could not run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MixError {
    /// The frame is not the layer's raster.
    Raster { want: (u32, u32), got: (u32, u32) },
    /// A plane or the byte buffer is shorter than the raster needs.
    Short {
        what: &'static str,
        want: usize,
        got: usize,
    },
}

impl std::fmt::Display for MixError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            MixError::Raster { want, got } => write!(
                f,
                "frame {}x{} is not the layer's raster {}x{}",
                got.0, got.1, want.0, want.1
            ),
            MixError::Short { what, want, got } => {
                write!(f, "{what}: {got} elements, the raster needs {want}")
            }
        }
    }
}

impl std::error::Error for MixError {}

const LUMA_DEN: i64 = ALPHA_FULL as i64 * FILL_SCALE as i64;
const CHROMA_DEN: i64 = CHROMA_ALPHA_FULL as i64 * FILL_SCALE as i64;

/// `floor((n + d / 2) / d)`: round half up, `d > 0` even.
#[inline]
fn round_div(n: i64, d: i64) -> i64 {
    (n + d / 2).div_euclid(d)
}

#[inline]
fn clamp_code(v: i64) -> u16 {
    v.clamp(i64::from(MIN_LEGAL_CODE_10), i64::from(MAX_LEGAL_CODE_10)) as u16
}

/// One luma sample: `yv` under `(alpha, py)`.
#[inline]
pub fn mix_luma_sample(yv: u16, alpha: u32, py: i32) -> u16 {
    if alpha == 0 {
        return yv;
    }
    let n =
        (i64::from(yv) - 64) * i64::from(FILL_SCALE) * (i64::from(ALPHA_FULL) - i64::from(alpha))
            + i64::from(py);
    clamp_code(64 + round_div(n, LUMA_DEN))
}

/// One chroma sample: `cv` under `(ac, pc)`.
#[inline]
pub fn mix_chroma_sample(cv: u16, ac: u32, pc: i32) -> u16 {
    if ac == 0 {
        return cv;
    }
    let n = (i64::from(cv) - 512)
        * i64::from(FILL_SCALE)
        * (i64::from(CHROMA_ALPHA_FULL) - i64::from(ac))
        + i64::from(pc);
    clamp_code(512 + round_div(n, CHROMA_DEN))
}

fn check_raster(layer: &TileLayer, width: u32, height: u32) -> Result<(), MixError> {
    let r = layer.raster();
    if (r.width, r.height) != (width, height) {
        return Err(MixError::Raster {
            want: (r.width, r.height),
            got: (width, height),
        });
    }
    Ok(())
}

fn check_len(what: &'static str, want: usize, got: usize) -> Result<(), MixError> {
    if got < want {
        return Err(MixError::Short { what, want, got });
    }
    Ok(())
}

/// Mixes `layer` into a `Planar16` frame (`y` at `width x height`, `cb` and
/// `cr` at `width / 2 x height`, unpadded rows) in place.
pub fn mix_planar16(
    layer: &TileLayer,
    width: u32,
    height: u32,
    y: &mut [u16],
    cb: &mut [u16],
    cr: &mut [u16],
) -> Result<MixStats, MixError> {
    check_raster(layer, width, height)?;
    let (w, h) = (width as usize, height as usize);
    check_len("Y' plane", w * h, y.len())?;
    check_len("Cb plane", w / 2 * h, cb.len())?;
    check_len("Cr plane", w / 2 * h, cr.len())?;
    let grid = layer.grid();
    let mut stats = MixStats::default();
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let Some(tile) = layer.tile(col, row) else {
                continue;
            };
            stats.tiles += 1;
            for ty in 0..TILE_H {
                let fy = (row * TILE_H + ty) as usize;
                let x0 = (col * TILE_W) as usize;
                let yrow = &mut y[fy * w + x0..fy * w + x0 + TILE_W as usize];
                for (tx, s) in yrow.iter_mut().enumerate() {
                    let a = tile.alpha(tx as u32, ty);
                    if a != 0 {
                        *s = mix_luma_sample(*s, a, tile.py(tx as u32, ty));
                        stats.luma_written += 1;
                    }
                }
                let k0 = fy * (w / 2) + x0 / 2;
                for k in 0..TILE_W / 2 {
                    let ac = tile.ac(k, ty);
                    if ac != 0 {
                        let i = k0 + k as usize;
                        cb[i] = mix_chroma_sample(cb[i], ac, tile.pcb(k, ty));
                        cr[i] = mix_chroma_sample(cr[i], ac, tile.pcr(k, ty));
                        stats.chroma_sites_written += 1;
                    }
                }
            }
        }
    }
    Ok(stats)
}

/// Bytes of one v210 row of `width` pixels.
fn v210_row_bytes(width: u32) -> usize {
    width.div_ceil(V210_PIXELS_PER_BLOCK) as usize * V210_BYTES_PER_BLOCK as usize
}

/// Mixes `layer` into a `V210` frame in place. A tile row is sixteen
/// 6-pixel groups (four words each); every group under the tile is
/// unpacked, mixed and repacked, and the two padding bits of every word are
/// kept as they were, so a group with no alpha is written back unchanged.
pub fn mix_v210(
    layer: &TileLayer,
    width: u32,
    height: u32,
    bytes: &mut [u8],
) -> Result<MixStats, MixError> {
    check_raster(layer, width, height)?;
    let row_bytes = v210_row_bytes(width);
    check_len("v210 bytes", row_bytes * height as usize, bytes.len())?;
    let grid = layer.grid();
    let mut stats = MixStats::default();
    // Sample positions inside a group: (word, shift) for Y0..Y5, then
    // Cb0 Cb1 Cb2, then Cr0 Cr1 Cr2.
    const Y: [(usize, u32); 6] = [(0, 10), (1, 0), (1, 20), (2, 10), (3, 0), (3, 20)];
    const CB: [(usize, u32); 3] = [(0, 0), (1, 10), (2, 20)];
    const CR: [(usize, u32); 3] = [(0, 20), (2, 0), (3, 10)];
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            let Some(tile) = layer.tile(col, row) else {
                continue;
            };
            stats.tiles += 1;
            for ty in 0..TILE_H {
                let fy = (row * TILE_H + ty) as usize;
                let row_start = fy * row_bytes;
                for g in 0..TILE_W / 6 {
                    let px0 = g * 6;
                    let group_x = col * TILE_W + px0;
                    let off = row_start + (group_x / 6) as usize * 16;
                    let mut words = [0u32; 4];
                    for (i, wd) in words.iter_mut().enumerate() {
                        *wd = u32::from_le_bytes([
                            bytes[off + 4 * i],
                            bytes[off + 4 * i + 1],
                            bytes[off + 4 * i + 2],
                            bytes[off + 4 * i + 3],
                        ]);
                    }
                    let mut touched = false;
                    for (j, &(wi, sh)) in Y.iter().enumerate() {
                        let tx = px0 + j as u32;
                        let a = tile.alpha(tx, ty);
                        if a == 0 {
                            continue;
                        }
                        let yv = ((words[wi] >> sh) & 0x3ff) as u16;
                        let out = mix_luma_sample(yv, a, tile.py(tx, ty));
                        words[wi] = (words[wi] & !(0x3ff << sh)) | (u32::from(out) << sh);
                        stats.luma_written += 1;
                        touched = true;
                    }
                    for j in 0..3u32 {
                        let k = px0 / 2 + j;
                        let ac = tile.ac(k, ty);
                        if ac == 0 {
                            continue;
                        }
                        let (bw, bs) = CB[j as usize];
                        let (rw, rs) = CR[j as usize];
                        let cbv = ((words[bw] >> bs) & 0x3ff) as u16;
                        let crv = ((words[rw] >> rs) & 0x3ff) as u16;
                        let cbo = mix_chroma_sample(cbv, ac, tile.pcb(k, ty));
                        let cro = mix_chroma_sample(crv, ac, tile.pcr(k, ty));
                        words[bw] = (words[bw] & !(0x3ff << bs)) | (u32::from(cbo) << bs);
                        words[rw] = (words[rw] & !(0x3ff << rs)) | (u32::from(cro) << rs);
                        stats.chroma_sites_written += 1;
                        touched = true;
                    }
                    if touched {
                        for (i, wd) in words.iter().enumerate() {
                            bytes[off + 4 * i..off + 4 * i + 4].copy_from_slice(&wd.to_le_bytes());
                        }
                    }
                }
            }
        }
    }
    Ok(stats)
}

/// The reference mix: every sample of a `Planar16` frame, straight from the
/// SPEC formula in `i128`, no tiles walked (the layer is asked per sample).
pub fn mix_reference(
    layer: &TileLayer,
    width: u32,
    height: u32,
    y: &mut [u16],
    cb: &mut [u16],
    cr: &mut [u16],
) -> Result<MixStats, MixError> {
    check_raster(layer, width, height)?;
    let (w, h) = (width as usize, height as usize);
    check_len("Y' plane", w * h, y.len())?;
    check_len("Cb plane", w / 2 * h, cb.len())?;
    check_len("Cr plane", w / 2 * h, cr.len())?;
    let d_l = i128::from(ALPHA_FULL) * i128::from(FILL_SCALE);
    let d_c = i128::from(CHROMA_ALPHA_FULL) * i128::from(FILL_SCALE);
    // round(x / d), x and d integers, half up.
    let round = |x: i128, d: i128| (x + d / 2).div_euclid(d);
    let legal =
        |v: i128| v.clamp(i128::from(MIN_LEGAL_CODE_10), i128::from(MAX_LEGAL_CODE_10)) as u16;
    let mut stats = MixStats {
        tiles: layer.active_tiles(),
        ..Default::default()
    };
    for fy in 0..h {
        for fx in 0..w {
            let (a, py) = layer.luma_at(fx as u32, fy as u32);
            if a == 0 {
                continue;
            }
            let yv = i128::from(y[fy * w + fx]);
            // 64 + (Y'_v - 64) * (1 - A) + P_Y, all over d_l.
            let x = 64 * d_l
                + (yv - 64) * (d_l - i128::from(a) * i128::from(FILL_SCALE))
                + i128::from(py);
            y[fy * w + fx] = legal(round(x, d_l));
            stats.luma_written += 1;
        }
        for k in 0..w / 2 {
            let (ac, pcb, pcr) = layer.chroma_at(k as u32, fy as u32);
            if ac == 0 {
                continue;
            }
            let i = fy * (w / 2) + k;
            let one_minus = d_c - i128::from(ac) * i128::from(FILL_SCALE);
            let xb = 512 * d_c + (i128::from(cb[i]) - 512) * one_minus + i128::from(pcb);
            let xr = 512 * d_c + (i128::from(cr[i]) - 512) * one_minus + i128::from(pcr);
            cb[i] = legal(round(xb, d_c));
            cr[i] = legal(round(xr, d_c));
            stats.chroma_sites_written += 1;
        }
    }
    Ok(stats)
}

/// T-PASS (docs/ACCEPTANCE.md): what changed between the frame before and
/// after a mix, against the layer that was mixed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PassCheck {
    /// Luma samples that changed where `alpha = 0`.
    pub luma_changed_under_zero: u64,
    /// Chroma samples that changed where `ac = 0`.
    pub chroma_changed_under_zero: u64,
    /// Samples that changed in tiles the layer does not store.
    pub changed_outside_tiles: u64,
    /// Output samples outside codes 4 to 1019.
    pub illegal: u64,
    /// Every sample that changed.
    pub changed: u64,
    /// Samples compared.
    pub samples: u64,
}

impl PassCheck {
    /// T-PASS holds: nothing changed under zero alpha or outside the tiles,
    /// and every output code is legal.
    pub fn pass(&self) -> bool {
        self.luma_changed_under_zero == 0
            && self.chroma_changed_under_zero == 0
            && self.changed_outside_tiles == 0
            && self.illegal == 0
    }
}

/// Compares `before` and `after` (same raster, either layout each) sample by
/// sample against `layer`.
pub fn pass_check(layer: &TileLayer, before: &FrameView<'_>, after: &FrameView<'_>) -> PassCheck {
    let mut c = PassCheck::default();
    let (w, h) = (before.width(), before.height());
    let r = layer.raster();
    if (w, h) != (after.width(), after.height()) || (w, h) != (r.width, r.height) {
        // Not comparable: report every sample as changed outside the tiles.
        c.changed_outside_tiles = u64::from(w) * u64::from(h) * 2;
        c.changed = c.changed_outside_tiles;
        return c;
    }
    let slots = layer.slots();
    let grid = layer.grid();
    let legal = |v: u16| (MIN_LEGAL_CODE_10..=MAX_LEGAL_CODE_10).contains(&v);
    for y in 0..h {
        for x in 0..w {
            let (col, row) = grid.tile_of(x, y);
            let stored = slots[grid.index(col, row)] != NO_SLOT;
            let (b, a) = (
                before.luma(x as usize, y as usize),
                after.luma(x as usize, y as usize),
            );
            c.samples += 1;
            if !legal(a) {
                c.illegal += 1;
            }
            if a != b {
                c.changed += 1;
                if !stored {
                    c.changed_outside_tiles += 1;
                } else if layer.alpha_at(x, y) == 0 {
                    c.luma_changed_under_zero += 1;
                }
            }
        }
        for k in 0..w / 2 {
            let (col, row) = grid.tile_of(2 * k, y);
            let stored = slots[grid.index(col, row)] != NO_SLOT;
            let (bb, br) = before.chroma(k as usize, y as usize);
            let (ab, ar) = after.chroma(k as usize, y as usize);
            let under_zero = layer.chroma_at(k, y).0 == 0;
            for (b, a) in [(bb, ab), (br, ar)] {
                c.samples += 1;
                if !legal(a) {
                    c.illegal += 1;
                }
                if a != b {
                    c.changed += 1;
                    if !stored {
                        c.changed_outside_tiles += 1;
                    } else if under_zero {
                        c.chroma_changed_under_zero += 1;
                    }
                }
            }
        }
    }
    c
}
