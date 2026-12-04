//! The mixer (SPEC §11.3, T-PASS; D-035 a): layer tiles over a delayed
//! frame, in integers, bit-exact between the Planar16 and v210 layouts and
//! with the offline compositor (`crates/render/src/compositor/mix.rs`).
//!
//! With `A = alpha / 65535`, `P_Y = py / (65535 * 16)`, `A_c = ac / 262140`
//! and `P_C = pc / (262140 * 16)` (see [`super::layer`]) the SPEC's
//!
//! ```text
//! Y'_out = clamp(round(64  + (Y'_v - 64)  * (1 - A)   + P_Y), 4, 1019)
//! C_out  = clamp(round(512 + (C_v  - 512) * (1 - A_c) + P_C), 4, 1019)
//! ```
//!
//! is evaluated in `i64`:
//!
//! - luma, `alpha == 0`: the sample is copied. Else
//!   `Y'_out = clamp(64 + round_div((Y'_v - 64) * 16 * (65535 - alpha) + py, 65535 * 16), 4, 1019)`;
//! - chroma, `ac == 0`: the sample is copied. Else
//!   `C_out = clamp(512 + round_div((C_v - 512) * 16 * (262140 - ac) + pc, 262140 * 16), 4, 1019)`;
//!
//! where `round_div(n, d) = floor((n + d / 2) / d)`, half up for either sign
//! of `n`.
//!
//! Only tiles in the mask are visited. A v210 word is written back only
//! when one of its fields changed, and its top two bits are kept, so a
//! group with no mixed sample is byte-identical. Both mixers are
//! allocation-free; [`mix_reference`] is the per-sample formula over the
//! whole frame for tests and the checker.

use notele_core::video::{MAX_LEGAL_CODE_10, MIN_LEGAL_CODE_10};
use notele_io::v210;

use super::layer::{
    ALPHA_FULL, CHROMA_ALPHA_FULL, FILL_SCALE, SAMPLE_MASK, TILE_CHROMA_SITES, TILE_H, TILE_W,
    TileSet, tile_index,
};

/// What a mix wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MixStats {
    /// Luma samples with non-zero alpha (rewritten).
    pub luma_written: u64,
    /// Chroma sites (a Cb and a Cr sample each) with non-zero `ac`.
    pub chroma_written: u64,
}

const LUMA_BLACK: i64 = 64;
const CHROMA_CENTRE: i64 = 512;
/// The luma denominator, `65535 * 16`.
const LUMA_DEN: i64 = ALPHA_FULL as i64 * FILL_SCALE as i64;
/// The chroma denominator, `262140 * 16`.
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

/// One luma sample `yv` under `(alpha, py)`: `alpha == 0` copies, else
/// `clamp(64 + round_div((yv - 64) * 16 * (65535 - alpha) + py, 65535 * 16), 4, 1019)`
/// (`alpha` at scale 65535, `py` at scale `65535 * 16`).
#[inline]
pub fn mix_luma(yv: u16, alpha: u32, py: i32) -> u16 {
    if alpha == 0 {
        return yv;
    }
    let n = (i64::from(yv) - LUMA_BLACK)
        * i64::from(FILL_SCALE)
        * (i64::from(ALPHA_FULL) - i64::from(alpha))
        + i64::from(py);
    clamp_code(LUMA_BLACK + round_div(n, LUMA_DEN))
}

/// One chroma sample `cv` under `(ac, pc)`: `ac == 0` copies, else
/// `clamp(512 + round_div((cv - 512) * 16 * (262140 - ac) + pc, 262140 * 16), 4, 1019)`
/// (`ac` at scale `4 * 65535`, `pc` at scale `4 * 65535 * 16`).
#[inline]
pub fn mix_chroma(cv: u16, ac: u32, pc: i32) -> u16 {
    if ac == 0 {
        return cv;
    }
    let n = (i64::from(cv) - CHROMA_CENTRE)
        * i64::from(FILL_SCALE)
        * (i64::from(CHROMA_ALPHA_FULL) - i64::from(ac))
        + i64::from(pc);
    clamp_code(CHROMA_CENTRE + round_div(n, CHROMA_DEN))
}

/// Mixes into a Planar16 frame (Y' plane, then Cb, then Cr, LE `u16`).
pub fn mix_planar16(frame: &mut [u8], width: u32, height: u32, tiles: &TileSet<'_>) -> MixStats {
    let w = width as usize;
    let h = height as usize;
    let cw = w / 2;
    let y_bytes = w * h * 2;
    let c_bytes = cw * h * 2;
    let mut stats = MixStats::default();
    if frame.len() < y_bytes + 2 * c_bytes {
        return stats;
    }
    let (y_plane, rest) = frame.split_at_mut(y_bytes);
    let (cb_plane, cr_plane) = rest.split_at_mut(c_bytes);
    let tile_w = TILE_W as usize;
    for t in tiles.tiles() {
        let Some(tile) = tiles.tile(t) else {
            continue;
        };
        let (tx, ty) = tiles.tile_xy(t);
        let x0 = tx as usize * tile_w;
        let cx0 = x0 / 2;
        if x0 + tile_w > w {
            continue;
        }
        for r in 0..TILE_H {
            let y = ty as usize * TILE_H as usize + r as usize;
            if y >= h {
                break;
            }
            let lum = &mut y_plane[(y * w + x0) * 2..(y * w + x0 + tile_w) * 2];
            for (c, px) in lum.as_chunks_mut::<2>().0.iter_mut().enumerate() {
                let a = tile.alpha(c as u32, r);
                if a == 0 {
                    continue;
                }
                *px = mix_luma(u16::from_le_bytes(*px), a, tile.py(c as u32, r)).to_le_bytes();
                stats.luma_written += 1;
            }
            let cbs = &mut cb_plane[(y * cw + cx0) * 2..(y * cw + cx0 + TILE_CHROMA_SITES) * 2];
            let crs = &mut cr_plane[(y * cw + cx0) * 2..(y * cw + cx0 + TILE_CHROMA_SITES) * 2];
            for (k, (cb, cr)) in cbs
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(crs.as_chunks_mut::<2>().0.iter_mut())
                .enumerate()
            {
                let ac = tile.ac(k as u32, r);
                if ac == 0 {
                    continue;
                }
                *cb = mix_chroma(u16::from_le_bytes(*cb), ac, tile.pcb(k as u32, r)).to_le_bytes();
                *cr = mix_chroma(u16::from_le_bytes(*cr), ac, tile.pcr(k as u32, r)).to_le_bytes();
                stats.chroma_written += 1;
            }
        }
    }
    stats
}

/// `(word, shift)` of luma `k` (0..6) in a v210 group.
const LUMA_POS: [(usize, u32); 6] = [(0, 10), (1, 0), (1, 20), (2, 10), (3, 0), (3, 20)];
/// `(word, shift)` of Cb `k` (0..3) in a v210 group.
const CB_POS: [(usize, u32); 3] = [(0, 0), (1, 10), (2, 20)];
/// `(word, shift)` of Cr `k` (0..3) in a v210 group.
const CR_POS: [(usize, u32); 3] = [(0, 20), (2, 0), (3, 10)];

#[inline]
fn field(words: &[u32; 4], pos: (usize, u32)) -> u16 {
    ((words[pos.0] >> pos.1) & SAMPLE_MASK) as u16
}

#[inline]
fn set_field(words: &mut [u32; 4], pos: (usize, u32), v: u16) {
    words[pos.0] = (words[pos.0] & !(SAMPLE_MASK << pos.1)) | (u32::from(v) << pos.1);
}

/// Mixes into a v210 frame (rows of `v210::row_bytes(width)`). A tile column
/// is 16 groups (256 bytes) of a row; every group is unpacked, the samples
/// with non-zero alpha mixed, and only the changed words written back with
/// their top two bits kept.
pub fn mix_v210(frame: &mut [u8], width: u32, height: u32, tiles: &TileSet<'_>) -> MixStats {
    let rb = v210::row_bytes(width);
    let h = height as usize;
    let mut stats = MixStats::default();
    if frame.len() < rb * h || !width.is_multiple_of(TILE_W) {
        return stats;
    }
    let groups_per_tile = TILE_W as usize / 6;
    let tile_bytes = groups_per_tile * v210::GROUP_BYTES;
    for t in tiles.tiles() {
        let Some(tile) = tiles.tile(t) else {
            continue;
        };
        let (tx, ty) = tiles.tile_xy(t);
        let b0 = tx as usize * tile_bytes;
        if b0 + tile_bytes > rb {
            continue;
        }
        for r in 0..TILE_H {
            let y = ty as usize * TILE_H as usize + r as usize;
            if y >= h {
                break;
            }
            let line = &mut frame[y * rb + b0..y * rb + b0 + tile_bytes];
            for (g, group) in line
                .as_chunks_mut::<{ v210::GROUP_BYTES }>()
                .0
                .iter_mut()
                .enumerate()
            {
                let px0 = g as u32 * 6;
                let k0 = px0 / 2;
                if (0..6).all(|j| tile.alpha(px0 + j, r) == 0)
                    && (0..3).all(|j| tile.ac(k0 + j, r) == 0)
                {
                    continue;
                }
                let orig = [
                    u32::from_le_bytes([group[0], group[1], group[2], group[3]]),
                    u32::from_le_bytes([group[4], group[5], group[6], group[7]]),
                    u32::from_le_bytes([group[8], group[9], group[10], group[11]]),
                    u32::from_le_bytes([group[12], group[13], group[14], group[15]]),
                ];
                let mut words = orig;
                for (j, &pos) in LUMA_POS.iter().enumerate() {
                    let x = px0 + j as u32;
                    let a = tile.alpha(x, r);
                    if a == 0 {
                        continue;
                    }
                    let v = mix_luma(field(&words, pos), a, tile.py(x, r));
                    set_field(&mut words, pos, v);
                    stats.luma_written += 1;
                }
                for j in 0..3u32 {
                    let k = k0 + j;
                    let ac = tile.ac(k, r);
                    if ac == 0 {
                        continue;
                    }
                    let cb = mix_chroma(field(&words, CB_POS[j as usize]), ac, tile.pcb(k, r));
                    set_field(&mut words, CB_POS[j as usize], cb);
                    let cr = mix_chroma(field(&words, CR_POS[j as usize]), ac, tile.pcr(k, r));
                    set_field(&mut words, CR_POS[j as usize], cr);
                    stats.chroma_written += 1;
                }
                for (i, (nw, ow)) in words.iter().zip(&orig).enumerate() {
                    if nw != ow {
                        group[i * 4..i * 4 + 4].copy_from_slice(&nw.to_le_bytes());
                    }
                }
            }
        }
    }
    stats
}

/// The direct per-sample formula over the whole frame (tests and the
/// checker only; allocates). Input and output are planar `u16` samples:
/// `(Y', Cb, Cr)`.
pub fn mix_reference(
    planar_in: (&[u16], &[u16], &[u16]),
    width: u32,
    height: u32,
    tiles: &TileSet<'_>,
) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
    let (yi, cbi, cri) = planar_in;
    let mut y = yi.to_vec();
    let mut cb = cbi.to_vec();
    let mut cr = cri.to_vec();
    let w = width as usize;
    let cw = w / 2;
    for fy in 0..height {
        let ty = fy % TILE_H;
        for fx in 0..width {
            let t = tile_index(fx, fy, tiles.tiles_x);
            if !tiles.mask.is_set(t) {
                continue;
            }
            let Some(tile) = tiles.tile(t) else {
                continue;
            };
            let tx = fx % TILE_W;
            let a = tile.alpha(tx, ty);
            if a == 0 {
                continue;
            }
            let i = fy as usize * w + fx as usize;
            y[i] = mix_luma(yi[i], a, tile.py(tx, ty));
        }
        for k in 0..width / 2 {
            let t = tile_index(k * 2, fy, tiles.tiles_x);
            if !tiles.mask.is_set(t) {
                continue;
            }
            let Some(tile) = tiles.tile(t) else {
                continue;
            };
            let tk = k % (TILE_W / 2);
            let ac = tile.ac(tk, ty);
            if ac == 0 {
                continue;
            }
            let i = fy as usize * cw + k as usize;
            cb[i] = mix_chroma(cbi[i], ac, tile.pcb(tk, ty));
            cr[i] = mix_chroma(cri[i], ac, tile.pcr(tk, ty));
        }
    }
    (y, cb, cr)
}

/// Planar `u16` samples to Planar16 bytes (`(Y', Cb, Cr)` planes, LE).
pub fn planar_to_bytes(planes: (&[u16], &[u16], &[u16]), out: &mut [u8]) {
    let (y, cb, cr) = planes;
    let mut o = 0usize;
    for plane in [y, cb, cr] {
        for s in plane {
            out[o..o + 2].copy_from_slice(&s.to_le_bytes());
            o += 2;
        }
    }
}

/// Planar16 bytes to planar `u16` samples.
pub fn bytes_to_planar(bytes: &[u8], width: u32, height: u32) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
    let w = width as usize;
    let h = height as usize;
    let all: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|b| u16::from_le_bytes(*b))
        .collect();
    let n_y = w * h;
    let n_c = (w / 2) * h;
    (
        all[..n_y].to_vec(),
        all[n_y..n_y + n_c].to_vec(),
        all[n_y + n_c..n_y + 2 * n_c].to_vec(),
    )
}

/// Planar `u16` samples to v210 bytes.
pub fn planar_to_v210(planes: (&[u16], &[u16], &[u16]), width: u32, height: u32, out: &mut [u8]) {
    let (y, cb, cr) = planes;
    let w = width as usize;
    let cw = w / 2;
    let rb = v210::row_bytes(width);
    for r in 0..height as usize {
        v210::pack_row(
            &y[r * w..(r + 1) * w],
            &cb[r * cw..(r + 1) * cw],
            &cr[r * cw..(r + 1) * cw],
            &mut out[r * rb..(r + 1) * rb],
        );
    }
}

/// v210 bytes to planar `u16` samples.
pub fn v210_to_planar(bytes: &[u8], width: u32, height: u32) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
    let w = width as usize;
    let cw = w / 2;
    let h = height as usize;
    let rb = v210::row_bytes(width);
    let mut y = vec![0u16; w * h];
    let mut cb = vec![0u16; cw * h];
    let mut cr = vec![0u16; cw * h];
    for r in 0..h {
        v210::unpack_row(
            &bytes[r * rb..(r + 1) * rb],
            &mut y[r * w..(r + 1) * w],
            &mut cb[r * cw..(r + 1) * cw],
            &mut cr[r * cw..(r + 1) * cw],
        );
    }
    (y, cb, cr)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::video::layer::{MaskRef, TILE_WORDS, TileMut, TileRef, clamp_pc, tiles_for};
    use notele_core::conformance::SplitMix64;
    use notele_core::geometry::ImageSize;

    const LEGAL: std::ops::RangeInclusive<u16> = MIN_LEGAL_CODE_10..=MAX_LEGAL_CODE_10;
    const A: u32 = ALPHA_FULL;
    const AC_FULL: u32 = CHROMA_ALPHA_FULL;
    const F: i32 = FILL_SCALE;

    /// `P_Y` of a flat fill `y_g` (10-bit code) under alpha `a`.
    fn py_of(a: u32, y_g: i32) -> i32 {
        (i64::from(a) * i64::from((y_g - 64) * F)) as i32
    }

    /// A frame's worth of tiles with a mask, written like a render would:
    /// per-pixel `(alpha, Y'_g, Cb_g, Cr_g)` in 10-bit codes, then the
    /// chroma filter over the whole raster (alpha 0 outside it), and every
    /// tile with a non-zero `alpha` or `ac` in the mask.
    struct Layer {
        words: Vec<u32>,
        mask: Vec<u32>,
        tiles_x: u32,
        tiles_y: u32,
        raster: ImageSize,
    }

    impl Layer {
        fn empty(raster: ImageSize) -> Layer {
            let (tiles_x, tiles_y) = tiles_for(raster).unwrap();
            Layer {
                words: vec![0u32; (tiles_x * tiles_y) as usize * TILE_WORDS],
                mask: Vec::new(),
                tiles_x,
                tiles_y,
                raster,
            }
        }

        fn set(&self) -> TileSet<'_> {
            TileSet {
                mask: MaskRef::Tiles(&self.mask),
                words: &self.words,
                tiles_x: self.tiles_x,
                tiles_y: self.tiles_y,
            }
        }

        fn tile_mut(&mut self, t: u32) -> TileMut<'_> {
            TileMut::new(&mut self.words[t as usize * TILE_WORDS..]).unwrap()
        }

        fn tile(&self, t: u32) -> TileRef<'_> {
            TileRef::new(&self.words[t as usize * TILE_WORDS..]).unwrap()
        }

        /// Encodes a drawn picture: `pixel(x, y) -> (alpha, y_g, cb_g, cr_g)`
        /// in 10-bit codes, and sets the mask from the words written.
        fn paint(&mut self, pixel: &dyn Fn(u32, u32) -> (u32, i32, i32, i32)) {
            let (w, h) = (self.raster.width, self.raster.height);
            let alpha = |x: i64, y: u32| -> u32 {
                if x < 0 || x >= i64::from(w) {
                    0
                } else {
                    pixel(x as u32, y).0
                }
            };
            // Per-pixel premultiplied chroma excursions at 1/16 code.
            let pm = |x: i64, y: u32| -> (i64, i64) {
                if x < 0 || x >= i64::from(w) {
                    return (0, 0);
                }
                let (a, _, cb, cr) = pixel(x as u32, y);
                let a = i64::from(a);
                (a * i64::from((cb - 512) * F), a * i64::from((cr - 512) * F))
            };
            for y in 0..h {
                for x in 0..w {
                    let (a, y_g, _, _) = pixel(x, y);
                    if a == 0 {
                        continue;
                    }
                    let t = tile_index(x, y, self.tiles_x);
                    let mut tile = self.tile_mut(t);
                    tile.set_alpha(x % TILE_W, y % TILE_H, a);
                    tile.set_py(x % TILE_W, y % TILE_H, py_of(a, y_g));
                }
                for k in 0..w / 2 {
                    let xc = i64::from(k * 2);
                    let ac = alpha(xc - 1, y) + 2 * alpha(xc, y) + alpha(xc + 1, y);
                    if ac == 0 {
                        continue;
                    }
                    let (l, c, r) = (pm(xc - 1, y), pm(xc, y), pm(xc + 1, y));
                    let pcb = clamp_pc(ac, l.0 + 2 * c.0 + r.0);
                    let pcr = clamp_pc(ac, l.1 + 2 * c.1 + r.1);
                    let t = tile_index(k * 2, y, self.tiles_x);
                    self.tile_mut(t)
                        .set_chroma(k % (TILE_W / 2), y % TILE_H, ac, pcb, pcr);
                }
            }
            self.mask = (0..self.tiles_x * self.tiles_y)
                .filter(|&t| self.tile(t).words().iter().any(|&w| w != 0))
                .collect();
        }

        /// A random picture: about half the tiles drawn (random alpha with
        /// ~30% zeros, random fill codes per pixel), one drawn tile whose
        /// last column is fully covered with an otherwise empty tile to its
        /// right (the D-034 d spill), rows 0..4 of every drawn tile empty.
        fn random(raster: ImageSize, rng: &mut SplitMix64) -> Layer {
            fn code(rng: &mut SplitMix64) -> i32 {
                (rng.next_u64() % 1024) as i32
            }
            let mut l = Layer::empty(raster);
            let mut drawn: Vec<bool> = (0..l.tiles_x * l.tiles_y)
                .map(|_| rng.next_u64().is_multiple_of(2))
                .collect();
            // The spill tile: the first drawn tile that has a right
            // neighbour (tile 0 if none was drawn); the neighbour is forced
            // empty.
            let spill = (0..l.tiles_x * l.tiles_y)
                .find(|&t| drawn[t as usize] && (t + 1) % l.tiles_x != 0)
                .unwrap_or(0);
            drawn[spill as usize] = true;
            drawn[spill as usize + 1] = false;
            let n = (raster.width * raster.height) as usize;
            let pixels: Vec<(u32, i32, i32, i32)> = (0..n)
                .map(|i| {
                    let (x, y) = (i as u32 % raster.width, i as u32 / raster.width);
                    let t = tile_index(x, y, l.tiles_x);
                    let last_col = t == spill && x % TILE_W == TILE_W - 1;
                    let a = if !drawn[t as usize] || y % TILE_H < 4 {
                        0
                    } else if last_col {
                        A
                    } else if rng.next_u64() % 10 < 3 {
                        0
                    } else {
                        (rng.next_u64() & 0xFFFF) as u32
                    };
                    (a, code(rng), code(rng), code(rng))
                })
                .collect();
            let w = raster.width;
            l.paint(&|x, y| pixels[(y * w + x) as usize]);
            assert!(l.mask.contains(&spill) && l.mask.contains(&(spill + 1)));
            let right = l.tile(spill + 1);
            assert!((0..TILE_H).all(|r| (0..TILE_W).all(|c| right.alpha(c, r) == 0)));
            assert!((4..TILE_H).all(|r| right.ac(0, r) == A));
            assert!((0..TILE_H).all(|r| (1..TILE_W / 2).all(|k| right.ac(k, r) == 0)));
            l
        }
    }

    fn random_video(raster: ImageSize, rng: &mut SplitMix64) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
        let n = (raster.width * raster.height) as usize;
        let mut samples = |n: usize| {
            (0..n)
                .map(|_| (rng.next_u64() & 0x3FF) as u16)
                .collect::<Vec<u16>>()
        };
        let y = samples(n);
        let cb = samples(n / 2);
        let cr = samples(n / 2);
        (y, cb, cr)
    }

    /// Which samples have non-zero alpha: (luma mask, chroma-site mask).
    fn alpha_masks(raster: ImageSize, tiles: &TileSet<'_>) -> (Vec<bool>, Vec<bool>) {
        let w = raster.width;
        let mut lm = vec![false; (w * raster.height) as usize];
        let mut cm = vec![false; (w / 2 * raster.height) as usize];
        for y in 0..raster.height {
            for x in 0..w {
                let t = tile_index(x, y, tiles.tiles_x);
                if !tiles.mask.is_set(t) {
                    continue;
                }
                let tile = tiles.tile(t).unwrap();
                lm[(y * w + x) as usize] = tile.alpha(x % TILE_W, y % TILE_H) != 0;
                if x.is_multiple_of(2) {
                    cm[(y * w / 2 + x / 2) as usize] =
                        tile.ac((x / 2) % (TILE_W / 2), y % TILE_H) != 0;
                }
            }
        }
        (lm, cm)
    }

    /// T-PASS on planar samples: zero-alpha samples bit-identical to the
    /// input, written samples legal.
    fn check_pass(
        input: &(Vec<u16>, Vec<u16>, Vec<u16>),
        output: &(Vec<u16>, Vec<u16>, Vec<u16>),
        masks: &(Vec<bool>, Vec<bool>),
    ) -> (u64, u64) {
        let mut written = 0u64;
        let mut untouched = 0u64;
        for (i, (&a, &b)) in input.0.iter().zip(&output.0).enumerate() {
            if masks.0[i] {
                assert!(LEGAL.contains(&b), "luma {i}: written {b} is illegal");
                written += 1;
            } else {
                assert_eq!(a, b, "luma {i}: zero alpha but changed");
                untouched += 1;
            }
        }
        for plane in [(&input.1, &output.1), (&input.2, &output.2)] {
            for (i, (&a, &b)) in plane.0.iter().zip(plane.1).enumerate() {
                if masks.1[i] {
                    assert!(LEGAL.contains(&b), "chroma {i}: written {b} is illegal");
                    written += 1;
                } else {
                    assert_eq!(a, b, "chroma {i}: zero alpha but changed");
                    untouched += 1;
                }
            }
        }
        (written, untouched)
    }

    fn mixer_matches_reference(raster: ImageSize, seed: u64) {
        let mut rng = SplitMix64::new(seed);
        let layer = Layer::random(raster, &mut rng);
        let tiles = layer.set();
        assert!(layer.mask.len() >= 2);
        let video = random_video(raster, &mut rng);
        let reference = mix_reference(
            (&video.0, &video.1, &video.2),
            raster.width,
            raster.height,
            &tiles,
        );
        let masks = alpha_masks(raster, &tiles);

        // Planar16.
        let mut planar = vec![0u8; (raster.width * raster.height * 4) as usize];
        planar_to_bytes((&video.0, &video.1, &video.2), &mut planar);
        let stats = mix_planar16(&mut planar, raster.width, raster.height, &tiles);
        let out = bytes_to_planar(&planar, raster.width, raster.height);
        assert_eq!(out, reference, "Planar16 mixer differs from the reference");
        let (written, untouched) = check_pass(&video, &out, &masks);
        assert_eq!(stats.luma_written + 2 * stats.chroma_written, written);
        assert!(untouched > 0 && written > 0);
        assert_eq!(
            stats.luma_written,
            masks.0.iter().filter(|&&m| m).count() as u64
        );
        assert_eq!(
            stats.chroma_written,
            masks.1.iter().filter(|&&m| m).count() as u64
        );

        // V210, with random top bits and padding so that "kept" is proven.
        let rb = v210::row_bytes(raster.width);
        let mut packed = vec![0u8; rb * raster.height as usize];
        planar_to_v210(
            (&video.0, &video.1, &video.2),
            raster.width,
            raster.height,
            &mut packed,
        );
        for word in packed.as_chunks_mut::<4>().0.iter_mut() {
            let v = u32::from_le_bytes(*word) | (((rng.next_u64() & 3) as u32) << 30);
            *word = v.to_le_bytes();
        }
        let before = packed.clone();
        let stats_v = mix_v210(&mut packed, raster.width, raster.height, &tiles);
        assert_eq!(stats_v, stats);
        let out_v = v210_to_planar(&packed, raster.width, raster.height);
        assert_eq!(
            out_v, reference,
            "V210 mixer differs from the Planar16 mixer"
        );
        // Top two bits of every word kept; untouched groups byte-identical.
        let mut groups_same = 0u64;
        let mut groups_mixed = 0u64;
        for y in 0..raster.height as usize {
            for g in 0..(raster.width as usize / 6) {
                let o = y * rb + g * 16;
                let any = (0..6).any(|k| masks.0[y * raster.width as usize + g * 6 + k])
                    || (0..3).any(|k| masks.1[y * raster.width as usize / 2 + g * 3 + k]);
                if any {
                    groups_mixed += 1;
                } else {
                    assert_eq!(
                        &packed[o..o + 16],
                        &before[o..o + 16],
                        "row {y} group {g}: no mixed sample but bytes changed"
                    );
                    groups_same += 1;
                }
                for k in 0..4 {
                    let a =
                        u32::from_le_bytes(packed[o + k * 4..o + k * 4 + 4].try_into().unwrap());
                    let b =
                        u32::from_le_bytes(before[o + k * 4..o + k * 4 + 4].try_into().unwrap());
                    assert_eq!(
                        a >> 30,
                        b >> 30,
                        "row {y} group {g} word {k}: top bits changed"
                    );
                }
            }
            // Row padding untouched.
            let used = raster.width as usize / 6 * 16;
            assert_eq!(
                &packed[y * rb + used..(y + 1) * rb],
                &before[y * rb + used..(y + 1) * rb]
            );
        }
        assert!(groups_same > 0 && groups_mixed > 0);
    }

    #[test]
    fn planar16_and_v210_match_reference_192x144() {
        for seed in 1..=3 {
            mixer_matches_reference(
                ImageSize {
                    width: 192,
                    height: 144,
                },
                seed,
            );
        }
    }

    #[test]
    fn planar16_and_v210_match_reference_288x144() {
        for seed in 10..=12 {
            mixer_matches_reference(
                ImageSize {
                    width: 288,
                    height: 144,
                },
                seed,
            );
        }
    }

    /// The compositor's vectors (`crates/render/src/compositor/tests.rs`,
    /// `luma_sample_follows_the_spec_formula`): both crates must give these
    /// numbers.
    #[test]
    fn luma_sample_follows_the_spec_formula() {
        // Zero alpha copies the input, whatever py says.
        assert_eq!(mix_luma(700, 0, 1_000_000), 700);
        // Full alpha, fill at exactly code 500: 500.
        let py = A as i32 * ((500 - 64) * F);
        assert_eq!(mix_luma(100, A, py), 500);
        // Half alpha, video 64, fill 940: 64 + 876 / 2 = 502.
        let half = A.div_ceil(2);
        let py = half as i32 * ((940 - 64) * F);
        assert_eq!(mix_luma(64, half, py), 502);
        // Fill 64 with full alpha over any video: 64.
        assert_eq!(mix_luma(1019, A, 0), 64);
        // Legal range is enforced on sub-black video partially covered.
        assert!(mix_luma(4, 1, 0) >= 4);
        // Chroma: zero ac copies; full ac onto fill 960: 960.
        assert_eq!(mix_chroma(10, 0, 5), 10);
        let pc = 4 * A as i32 * (448 * F);
        assert_eq!(mix_chroma(100, 4 * A, pc), 960);
        assert_eq!(mix_chroma(100, 4 * A, -pc), 64);
    }

    /// The compositor's per-pixel chroma vector
    /// (`chroma_differs_across_the_pair_uses_per_pixel_premultiplied_excursion`):
    /// even pixels blue, odd pixels red, full alpha. The site's `P_Cb` is
    /// the `[1 2 1]` filter of two different excursions, not `A_c` x one
    /// colour, and the mixed Cb is the mean of the two colours' Cb.
    #[test]
    fn chroma_differs_across_the_pair_uses_per_pixel_premultiplied_excursion() {
        // BT.709 Cb of pure blue and pure red in 1/16 of a 10-bit code.
        let (cb_blue16, cb_red16) = (960 * F, 6550);
        let a = A as i32;
        // Taps at site 10 (x = 20): red (19), blue x 2 (20), red (21).
        let pcb = 2 * a * (cb_red16 - 512 * F) + 2 * a * (cb_blue16 - 512 * F);
        assert_ne!(pcb, 4 * a * (cb_blue16 - 512 * F));
        let mean = ((cb_blue16 + cb_red16) as f64 / 32.0).round() as u16;
        assert_eq!(mean, 685);
        assert_eq!(mix_chroma(512, 4 * A, pcb), mean);
        assert_eq!(mix_chroma(4, 4 * A, pcb), mean);
        assert_eq!(mix_chroma(1019, 4 * A, pcb), mean);
        // Through the tile layout: row 10 of one tile, alternating fills,
        // written like a render; the two mixers and the reference agree and
        // read the mean at every interior site.
        let raster = ImageSize {
            width: 96,
            height: 72,
        };
        let mut layer = Layer::empty(raster);
        let (cb_blue, cb_red) = (cb_blue16 / F, 409);
        layer.paint(&|x, y| {
            if y != 10 {
                return (0, 0, 512, 512);
            }
            let cb = if x.is_multiple_of(2) { cb_blue } else { cb_red };
            (A, 700, cb, 512)
        });
        assert_eq!(layer.mask, vec![0]);
        let tile = layer.tile(0);
        assert_eq!(tile.ac(10, 10), 4 * A);
        // Codes, not the exact 1/16 vectors: cb_red at a whole code.
        let want = 2 * a * ((cb_red - 512) * F) + 2 * a * ((cb_blue - 512) * F);
        assert_eq!(tile.pcb(10, 10), want);
        assert_eq!(tile.ac(0, 10), 3 * A, "site 0 has no left tap");
        let video = random_video(raster, &mut SplitMix64::new(9));
        let tiles = layer.set();
        let reference = mix_reference((&video.0, &video.1, &video.2), 96, 72, &tiles);
        let mut planar = vec![0u8; 96 * 72 * 4];
        planar_to_bytes((&video.0, &video.1, &video.2), &mut planar);
        mix_planar16(&mut planar, 96, 72, &tiles);
        assert_eq!(bytes_to_planar(&planar, 96, 72), reference);
        let mut packed = vec![0u8; v210::row_bytes(96) * 72];
        planar_to_v210((&video.0, &video.1, &video.2), 96, 72, &mut packed);
        mix_v210(&mut packed, 96, 72, &tiles);
        assert_eq!(v210_to_planar(&packed, 96, 72), reference);
        let mean_codes = ((cb_blue + cb_red) as f64 / 2.0).round() as u16;
        for k in 1..47 {
            assert_eq!(reference.1[10 * 48 + k], mean_codes, "site {k}");
            assert_eq!(reference.0[10 * 96 + 2 * k], 700);
        }
    }

    #[test]
    fn full_alpha_reproduces_the_fill_exactly() {
        for y_g in 64..=940 {
            for yv in [4u16, 64, 500, 1019] {
                assert_eq!(mix_luma(yv, A, py_of(A, y_g)), y_g as u16, "fill {y_g}");
            }
        }
        for c_g in 64..=960 {
            let pc = (i64::from(AC_FULL) * i64::from((c_g - 512) * F)) as i32;
            for cv in [4u16, 512, 1019] {
                assert_eq!(mix_chroma(cv, AC_FULL, pc), c_g as u16, "fill {c_g}");
            }
        }
    }

    #[test]
    fn zero_alpha_copies_whatever_the_premultiplied_terms_say() {
        for v in [0u16, 3, 4, 64, 512, 1019, 1020, 1023] {
            for p in [i32::MIN, -1, 0, 1, 1_000_000, i32::MAX] {
                assert_eq!(mix_luma(v, 0, p), v);
                assert_eq!(mix_chroma(v, 0, p), v);
            }
        }
    }

    #[test]
    fn outputs_are_clamped_to_the_legal_range() {
        // Full alpha, fill 0: 64 - 64 = 0 -> 4; fill 1023 -> 1019.
        assert_eq!(mix_luma(500, A, py_of(A, 0)), 4);
        assert_eq!(mix_luma(500, A, py_of(A, 1023)), 1019);
        // Full chroma alpha at the excursion clamp: 64 and 960; beyond it,
        // the legal bounds.
        let bound = (i64::from(AC_FULL) * 448 * i64::from(F)) as i32;
        assert_eq!(mix_chroma(512, AC_FULL, -bound), 64);
        assert_eq!(mix_chroma(512, AC_FULL, bound), 960);
        assert_eq!(mix_chroma(0, AC_FULL, i32::MIN), 4);
        assert_eq!(mix_chroma(1023, AC_FULL, i32::MAX), 1019);
        // Illegal video partially covered stays legal.
        assert_eq!(mix_luma(0, 1, 0), 4);
        assert_eq!(mix_luma(1023, 1, 0), 1019);
        assert_eq!(mix_chroma(0, 1, 0), 4);
        assert_eq!(mix_chroma(1023, 1, 0), 1019);
        for (v, a, p) in [
            (0u16, 1u32, i32::MIN),
            (1023, A, i32::MAX),
            (1023, 1, i32::MAX),
            (0, A, i32::MIN),
        ] {
            assert!(LEGAL.contains(&mix_luma(v, a, p)));
        }
        for (v, a, p) in [(0u16, 1u32, i32::MIN), (1023, AC_FULL, i32::MAX)] {
            assert!(LEGAL.contains(&mix_chroma(v, a, p)));
        }
    }

    #[test]
    fn formula_edge_values() {
        // Half alpha is the rounded midpoint: 64 + 876 / 2 = 502 with the
        // half-up tie at 32768 / 65535.
        assert_eq!(mix_luma(64, 32768, py_of(32768, 940)), 502);
        // Tiny alpha leaves the video sample alone after rounding.
        assert_eq!(mix_luma(300, 1, py_of(1, 300)), 300);
        // Zero p keeps the centre regardless of alpha.
        assert_eq!(mix_chroma(512, 1000, 0), 512);
        // round_div is half up for either sign.
        assert_eq!(round_div(5, 10), 1);
        assert_eq!(round_div(4, 10), 0);
        assert_eq!(round_div(-5, 10), 0);
        assert_eq!(round_div(-6, 10), -1);
        assert_eq!(round_div(-15, 10), -1);
        assert_eq!(round_div(-16, 10), -2);
    }

    #[test]
    fn empty_mask_touches_nothing() {
        let raster = ImageSize {
            width: 192,
            height: 144,
        };
        let mut rng = SplitMix64::new(5);
        let mut layer = Layer::random(raster, &mut rng);
        layer.mask.clear();
        let tiles = layer.set();
        let video = random_video(raster, &mut rng);
        let mut planar = vec![0u8; (raster.width * raster.height * 4) as usize];
        planar_to_bytes((&video.0, &video.1, &video.2), &mut planar);
        let before = planar.clone();
        assert_eq!(
            mix_planar16(&mut planar, 192, 144, &tiles),
            MixStats::default()
        );
        assert_eq!(planar, before);
        let mut packed = vec![0xA5u8; v210::row_bytes(192) * 144];
        let before = packed.clone();
        assert_eq!(mix_v210(&mut packed, 192, 144, &tiles), MixStats::default());
        assert_eq!(packed, before);
        // Short buffers are refused, not overrun.
        let mut short = vec![0u8; 100];
        assert_eq!(
            mix_planar16(&mut short, 192, 144, &layer.set()),
            MixStats::default()
        );
        assert_eq!(
            mix_v210(&mut short, 192, 144, &layer.set()),
            MixStats::default()
        );
    }

    #[test]
    fn v210_tile_edge_case_288x144() {
        let raster = ImageSize {
            width: 288,
            height: 144,
        };
        let mut layer = Layer::empty(raster);
        // Graphic A: rows 10..60, alpha ramps to exactly 0 at x = 96
        // (non-zero at 95): a(x) = 65535 * (96 - x) / 12 for x in 84..96.
        let a_fn = |x: u32| -> u32 {
            if (84..96).contains(&x) {
                65535 * (96 - x) / 12
            } else {
                0
            }
        };
        // Graphic B: x in 96..150, rows 72..120, full alpha (hard edges at
        // x = 96 and y = 72).
        let b_fn = |x: u32| -> u32 { if (96..150).contains(&x) { 65535 } else { 0 } };
        layer.paint(&|x, y| {
            let a = if (10..60).contains(&y) {
                a_fn(x)
            } else if (72..120).contains(&y) {
                b_fn(x)
            } else {
                0
            };
            (a, 700, 300, 800)
        });
        // Tiles touched: 0 (A luma + chroma), 1 (A's chroma site at x = 96),
        // 4 (B). Tile 3 (rows 72.., x < 96) is not in the mask.
        assert_eq!(layer.mask, vec![0, 1, 4]);
        let tiles = layer.set();
        let t1 = layer.tile(1);
        assert_eq!(
            t1.ac(0, 10),
            a_fn(95),
            "A bleeds one chroma site into tile 1"
        );
        assert_eq!(
            t1.pcb(0, 10),
            clamp_pc(a_fn(95), i64::from(a_fn(95)) * i64::from((300 - 512) * F))
        );
        assert_eq!(t1.alpha(0, 10), 0, "A's luma alpha is exactly 0 at x = 96");
        assert_ne!(layer.tile(0).alpha(95, 10), 0);
        let masks = alpha_masks(raster, &tiles);

        let mut rng = SplitMix64::new(77);
        let video = random_video(raster, &mut rng);
        let reference = mix_reference((&video.0, &video.1, &video.2), 288, 144, &tiles);
        let mut planar = vec![0u8; 288 * 144 * 4];
        planar_to_bytes((&video.0, &video.1, &video.2), &mut planar);
        mix_planar16(&mut planar, 288, 144, &tiles);
        let out_p = bytes_to_planar(&planar, 288, 144);
        assert_eq!(out_p, reference);
        check_pass(&video, &out_p, &masks);

        let rb = v210::row_bytes(288);
        let mut packed = vec![0u8; rb * 144];
        planar_to_v210((&video.0, &video.1, &video.2), 288, 144, &mut packed);
        let before = packed.clone();
        mix_v210(&mut packed, 288, 144, &tiles);
        assert_eq!(
            v210_to_planar(&packed, 288, 144),
            reference,
            "V210 result equals Planar16"
        );

        // Groups touching x = 96: group 15 (90..95) and group 16 (96..101).
        let mut same_at_edge = 0;
        let mut mixed_at_edge = 0;
        for y in 0..144usize {
            for g in [15usize, 16] {
                let o = y * rb + g * 16;
                let any = (0..6).any(|k| masks.0[y * 288 + g * 6 + k])
                    || (0..3).any(|k| masks.1[y * 144 + g * 3 + k]);
                if any {
                    mixed_at_edge += 1;
                } else {
                    assert_eq!(
                        &packed[o..o + 16],
                        &before[o..o + 16],
                        "row {y} group {g} changed without a mixed sample"
                    );
                    same_at_edge += 1;
                }
            }
        }
        // Rows outside both graphics (0..10, 60..72, 120..144) have no
        // mixed sample at the edge; B's rows mix group 16 but not 15;
        // A's rows mix both (15 by luma, 16 by its chroma site).
        assert_eq!(same_at_edge, (10 + 12 + 24) * 2 + 48);
        assert_eq!(mixed_at_edge, 50 * 2 + 48);
        // Row 71 (above B's hard edge) is untouched everywhere.
        assert_eq!(&packed[71 * rb..72 * rb], &before[71 * rb..72 * rb]);
        // Row 72 group 16 is mixed and group 15 is not.
        assert_ne!(
            &packed[72 * rb + 256..72 * rb + 272],
            &before[72 * rb + 256..72 * rb + 272]
        );
        assert_eq!(
            &packed[72 * rb + 240..72 * rb + 256],
            &before[72 * rb + 240..72 * rb + 256]
        );
        // B's hard edge at x = 96 with full alpha: inside B the fill is
        // exact; the site at x = 96 has taps (0, A, A) -> 3 A of fill.
        assert_eq!(reference.0[80 * 288 + 100], 700);
        assert_eq!(reference.1[80 * 144 + 60], 300);
        assert_eq!(reference.2[80 * 144 + 60], 800);
        assert_eq!(layer.tile(4).ac(0, 8), 3 * A);
    }
}
