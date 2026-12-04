//! The mixer (SPEC §11.3, T-PASS): layer tiles over a delayed frame, in
//! integers, bit-exact between the Planar16 and v210 layouts.
//!
//! - luma with `a_q == 0`: untouched. Else
//!   `num = (Y_v - 64) * (65535 - a_q) + a_q * (y_g - 64)`,
//!   `Y_out = clamp(64 + floor((2 num + 65535) / 131070), 4, 1019)`;
//! - chroma with `a_c4 == 0`: untouched. Else
//!   `num = (C_v - 512) * (262140 - a_c4) + p_c4`,
//!   `C_out = clamp(512 + floor((2 num + 262140) / 524280), 4, 1019)`.
//!
//! Only tiles in the mask are visited. A v210 word is written back only
//! when one of its fields changed, and its top two bits are kept, so a
//! group with no mixed sample is byte-identical. Both mixers are
//! allocation-free; [`mix_reference`] is the per-sample formula over the
//! whole frame for tests and the checker.

use notele_core::video::{MAX_LEGAL_CODE_10, MIN_LEGAL_CODE_10};
use notele_io::v210;

use super::layer::{
    ALPHA_MAX, ALPHA4_MAX, SAMPLE_MASK, TILE_CHROMA_SITES, TILE_H, TILE_ROW_WORDS, TILE_W, TileSet,
    decode_luma, tile_index,
};

/// What a mix wrote.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MixStats {
    /// Luma samples with non-zero alpha (rewritten).
    pub luma_written: u64,
    /// Chroma sites (a Cb and a Cr sample each) with non-zero alpha.
    pub chroma_written: u64,
}

const LUMA_BLACK: i64 = 64;
const CHROMA_CENTRE: i64 = 512;

/// One luma sample.
#[inline]
pub fn mix_luma(y_v: u16, a_q: u32, y_g: u32) -> u16 {
    let a = i64::from(a_q.min(ALPHA_MAX));
    let num = (i64::from(y_v) - LUMA_BLACK) * (i64::from(ALPHA_MAX) - a)
        + a * (i64::from(y_g & SAMPLE_MASK) - LUMA_BLACK);
    let out = LUMA_BLACK + (2 * num + i64::from(ALPHA_MAX)).div_euclid(2 * i64::from(ALPHA_MAX));
    out.clamp(i64::from(MIN_LEGAL_CODE_10), i64::from(MAX_LEGAL_CODE_10)) as u16
}

/// One chroma sample.
#[inline]
pub fn mix_chroma(c_v: u16, a_c4: u32, p_c4: i32) -> u16 {
    let a = i64::from(a_c4.min(ALPHA4_MAX));
    let num = (i64::from(c_v) - CHROMA_CENTRE) * (i64::from(ALPHA4_MAX) - a) + i64::from(p_c4);
    let out =
        CHROMA_CENTRE + (2 * num + i64::from(ALPHA4_MAX)).div_euclid(2 * i64::from(ALPHA4_MAX));
    out.clamp(i64::from(MIN_LEGAL_CODE_10), i64::from(MAX_LEGAL_CODE_10)) as u16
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
        let Some(tile) = tiles.tile_words(t) else {
            continue;
        };
        let (tx, ty) = tiles.tile_xy(t);
        let x0 = tx as usize * tile_w;
        let cx0 = x0 / 2;
        if x0 + tile_w > w {
            continue;
        }
        for r in 0..TILE_H as usize {
            let y = ty as usize * TILE_H as usize + r;
            if y >= h {
                break;
            }
            let row = &tile[r * TILE_ROW_WORDS..(r + 1) * TILE_ROW_WORDS];
            let lum = &mut y_plane[(y * w + x0) * 2..(y * w + x0 + tile_w) * 2];
            for (px, &word) in lum.as_chunks_mut::<2>().0.iter_mut().zip(&row[..tile_w]) {
                let (a_q, y_g) = decode_luma(word);
                if a_q == 0 {
                    continue;
                }
                *px = mix_luma(u16::from_le_bytes(*px), a_q, y_g).to_le_bytes();
                stats.luma_written += 1;
            }
            let cbs = &mut cb_plane[(y * cw + cx0) * 2..(y * cw + cx0 + TILE_CHROMA_SITES) * 2];
            let crs = &mut cr_plane[(y * cw + cx0) * 2..(y * cw + cx0 + TILE_CHROMA_SITES) * 2];
            let sites = row[tile_w..].as_chunks::<3>().0;
            for ((cb, cr), site) in cbs
                .as_chunks_mut::<2>()
                .0
                .iter_mut()
                .zip(crs.as_chunks_mut::<2>().0.iter_mut())
                .zip(sites)
            {
                let a_c4 = site[0];
                if a_c4 == 0 {
                    continue;
                }
                *cb = mix_chroma(u16::from_le_bytes(*cb), a_c4, site[1] as i32).to_le_bytes();
                *cr = mix_chroma(u16::from_le_bytes(*cr), a_c4, site[2] as i32).to_le_bytes();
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
        let Some(tile) = tiles.tile_words(t) else {
            continue;
        };
        let (tx, ty) = tiles.tile_xy(t);
        let b0 = tx as usize * tile_bytes;
        if b0 + tile_bytes > rb {
            continue;
        }
        for r in 0..TILE_H as usize {
            let y = ty as usize * TILE_H as usize + r;
            if y >= h {
                break;
            }
            let row = &tile[r * TILE_ROW_WORDS..(r + 1) * TILE_ROW_WORDS];
            let line = &mut frame[y * rb + b0..y * rb + b0 + tile_bytes];
            for (g, group) in line
                .as_chunks_mut::<{ v210::GROUP_BYTES }>()
                .0
                .iter_mut()
                .enumerate()
            {
                let lum = &row[g * 6..g * 6 + 6];
                let sites = &row[TILE_W as usize + 9 * g..TILE_W as usize + 9 * g + 9];
                if lum.iter().all(|&w| w & 0xFFFF == 0)
                    && sites[0] == 0
                    && sites[3] == 0
                    && sites[6] == 0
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
                for (k, &lw) in lum.iter().enumerate() {
                    let (a_q, y_g) = decode_luma(lw);
                    if a_q == 0 {
                        continue;
                    }
                    let v = mix_luma(field(&words, LUMA_POS[k]), a_q, y_g);
                    set_field(&mut words, LUMA_POS[k], v);
                    stats.luma_written += 1;
                }
                for (k, site) in sites.as_chunks::<3>().0.iter().enumerate() {
                    let a_c4 = site[0];
                    if a_c4 == 0 {
                        continue;
                    }
                    let cb = mix_chroma(field(&words, CB_POS[k]), a_c4, site[1] as i32);
                    set_field(&mut words, CB_POS[k], cb);
                    let cr = mix_chroma(field(&words, CR_POS[k]), a_c4, site[2] as i32);
                    set_field(&mut words, CR_POS[k], cr);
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
    for py in 0..height {
        for px in 0..width {
            let t = tile_index(px, py, tiles.tiles_x);
            if !tiles.mask.is_set(t) {
                continue;
            }
            let Some(tile) = tiles.tile_words(t) else {
                continue;
            };
            let word = tile[super::layer::luma_word_index(px, py)];
            let (a_q, y_g) = decode_luma(word);
            if a_q == 0 {
                continue;
            }
            let i = py as usize * w + px as usize;
            y[i] = mix_luma(yi[i], a_q, y_g);
        }
        for cx in 0..width / 2 {
            let px = cx * 2;
            let t = tile_index(px, py, tiles.tiles_x);
            if !tiles.mask.is_set(t) {
                continue;
            }
            let Some(tile) = tiles.tile_words(t) else {
                continue;
            };
            let s = super::layer::chroma_word_index(cx, py);
            let a_c4 = tile[s];
            if a_c4 == 0 {
                continue;
            }
            let i = py as usize * cw + cx as usize;
            cb[i] = mix_chroma(cbi[i], a_c4, tile[s + 1] as i32);
            cr[i] = mix_chroma(cri[i], a_c4, tile[s + 2] as i32);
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
    use crate::video::layer::{
        ChromaSite, MaskRef, TILE_WORDS, chroma_word_index, luma_word, luma_word_index, tiles_for,
    };
    use notele_core::conformance::SplitMix64;
    use notele_core::geometry::ImageSize;

    const LEGAL: std::ops::RangeInclusive<u16> = MIN_LEGAL_CODE_10..=MAX_LEGAL_CODE_10;

    struct Layer {
        words: Vec<u32>,
        mask: Vec<u32>,
        tiles_x: u32,
        tiles_y: u32,
    }

    impl Layer {
        fn empty(raster: ImageSize) -> Layer {
            let (tiles_x, tiles_y) = tiles_for(raster).unwrap();
            Layer {
                words: vec![0u32; (tiles_x * tiles_y) as usize * TILE_WORDS],
                mask: Vec::new(),
                tiles_x,
                tiles_y,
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

        fn tile_mut(&mut self, t: u32) -> &mut [u32] {
            &mut self.words[t as usize * TILE_WORDS..(t as usize + 1) * TILE_WORDS]
        }

        /// Random content in about half the tiles: a_q with ~30% zeros,
        /// any 10-bit y_g, a_c4 with ~30% zeros, p within the clamp.
        fn random(raster: ImageSize, rng: &mut SplitMix64) -> Layer {
            let mut l = Layer::empty(raster);
            for t in 0..l.tiles_x * l.tiles_y {
                if rng.next_u64().is_multiple_of(2) {
                    continue;
                }
                l.mask.push(t);
                let tile = l.tile_mut(t);
                for r in 0..TILE_H as usize {
                    let row = &mut tile[r * TILE_ROW_WORDS..(r + 1) * TILE_ROW_WORDS];
                    for w in row[..TILE_W as usize].iter_mut() {
                        let a_q = if rng.next_u64() % 10 < 3 {
                            0
                        } else {
                            (rng.next_u64() & 0xFFFF) as u32
                        };
                        *w = luma_word(a_q, (rng.next_u64() & 0x3FF) as u32);
                    }
                    for site in row[TILE_W as usize..].as_chunks_mut::<3>().0.iter_mut() {
                        let a_c4 = if rng.next_u64() % 10 < 3 {
                            0
                        } else {
                            (rng.next_u64() % (u64::from(ALPHA4_MAX) + 1)) as u32
                        };
                        let bound = 448 * i64::from(a_c4);
                        let p = |rng: &mut SplitMix64| {
                            if bound == 0 {
                                0
                            } else {
                                ((rng.next_u64() % (2 * bound as u64 + 1)) as i64 - bound) as i32
                            }
                        };
                        let s = ChromaSite {
                            a_c4,
                            p_cb4: p(rng),
                            p_cr4: p(rng),
                        };
                        site.copy_from_slice(&s.to_words());
                    }
                }
            }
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
                let tile = tiles.tile_words(t).unwrap();
                lm[(y * w + x) as usize] = decode_luma(tile[luma_word_index(x, y)]).0 != 0;
                if x.is_multiple_of(2) {
                    cm[(y * w / 2 + x / 2) as usize] = tile[chroma_word_index(x / 2, y)] != 0;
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
        assert!(!layer.mask.is_empty());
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

    #[test]
    fn formula_edge_values() {
        // Full alpha replaces; zero graphic luma lands on the legal floor.
        assert_eq!(mix_luma(500, 65535, 700), 700);
        assert_eq!(mix_luma(500, 65535, 0), 4);
        assert_eq!(mix_luma(500, 65535, 1023), 1019);
        // Half alpha is the rounded midpoint.
        assert_eq!(mix_luma(64, 32768, 940), 64 + 438);
        // Tiny alpha leaves the video sample alone after rounding.
        assert_eq!(mix_luma(300, 1, 300), 300);
        // Chroma: full alpha with p = a (C - 512) gives C.
        let a = ALPHA4_MAX;
        assert_eq!(mix_chroma(100, a, (i64::from(a) * (300 - 512)) as i32), 300);
        assert_eq!(mix_chroma(900, a, (i64::from(a) * (800 - 512)) as i32), 800);
        assert_eq!(mix_chroma(512, a, -(448 * i64::from(a)) as i32), 64);
        assert_eq!(mix_chroma(512, a, (448 * i64::from(a)) as i32), 960);
        // Zero p keeps the centre regardless of alpha.
        assert_eq!(mix_chroma(512, 1000, 0), 512);
        // Out-of-range inputs are clamped, never wrapped.
        assert!(LEGAL.contains(&mix_chroma(0, 262_140, i32::MIN)));
        assert!(LEGAL.contains(&mix_chroma(1023, 262_140, i32::MAX)));
        assert!(LEGAL.contains(&mix_luma(1023, 65535, 1023)));
        assert!(LEGAL.contains(&mix_luma(0, 1, 0)));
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

    /// Chroma words the writer would produce for a luma alpha function
    /// `a(x)` (clamp-to-edge neighbours), fill colour `(cb, cr)`.
    fn chroma_site_for(
        a: &dyn Fn(u32) -> u32,
        cx: u32,
        width: u32,
        cb: i64,
        cr: i64,
    ) -> ChromaSite {
        let xc = cx * 2;
        let xl = xc.saturating_sub(1);
        let xr = (xc + 1).min(width - 1);
        let (al, ac, ar) = (i64::from(a(xl)), i64::from(a(xc)), i64::from(a(xr)));
        let a_c4 = (al + 2 * ac + ar) as u32;
        let sum = al + 2 * ac + ar;
        ChromaSite {
            a_c4,
            p_cb4: ChromaSite::clamp_p(a_c4, sum * (cb - 512)),
            p_cr4: ChromaSite::clamp_p(a_c4, sum * (cr - 512)),
        }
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
        let fill = (300i64, 800i64);
        for y in 0..raster.height {
            let (af, rows_a) = (&a_fn as &dyn Fn(u32) -> u32, (10..60).contains(&y));
            let (bf, rows_b) = (&b_fn as &dyn Fn(u32) -> u32, (72..120).contains(&y));
            for (f, active) in [(af, rows_a), (bf, rows_b)] {
                if !active {
                    continue;
                }
                for x in 0..raster.width {
                    let a = f(x);
                    if a == 0 {
                        continue;
                    }
                    let t = tile_index(x, y, layer.tiles_x);
                    layer.tile_mut(t)[luma_word_index(x, y)] = luma_word(a, 700);
                }
                for cx in 0..raster.width / 2 {
                    let s = chroma_site_for(f, cx, raster.width, fill.0, fill.1);
                    if s.a_c4 == 0 {
                        continue;
                    }
                    let t = tile_index(cx * 2, y, layer.tiles_x);
                    let i = chroma_word_index(cx, y);
                    layer.tile_mut(t)[i..i + 3].copy_from_slice(&s.to_words());
                }
            }
        }
        // Tiles touched: 0 (A luma + chroma), 1 (A's chroma site at x = 96),
        // 4 (B). Tile 3 (rows 72.., x < 96) is not in the mask.
        layer.mask = vec![0, 1, 4];
        let tiles = layer.set();
        assert_ne!(
            tiles.tile_words(1).unwrap()[chroma_word_index(48, 10)],
            0,
            "A bleeds one chroma site into tile 1"
        );
        assert_eq!(
            tiles.tile_words(1).unwrap()[luma_word_index(96, 10)],
            0,
            "A's luma alpha is exactly 0 at x = 96"
        );
        assert_ne!(
            tiles.tile_words(0).unwrap()[luma_word_index(95, 10)] & 0xFFFF,
            0
        );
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
    }
}
