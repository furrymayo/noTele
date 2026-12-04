//! v210 row codec (SPEC §6.3): six 10-bit 4:2:2 pixels in four little-endian
//! 32-bit words, rows padded to whole 128-byte blocks of 48 pixels.
//!
//! Word order per 6-pixel group, bits 0..10 / 10..20 / 20..30:
//! `w0 = Cb0 | Y0 << 10 | Cr0 << 20`, `w1 = Y1 | Cb1 << 10 | Y2 << 20`,
//! `w2 = Cr1 | Y3 << 10 | Cb2 << 20`, `w3 = Y4 | Cr2 << 10 | Y5 << 20`.
//! Chroma sample `k` of a row belongs to luma `2k` (co-sited, SPEC §6.1).
//! Every function here is allocation-free.

use notele_core::video::{V210_BYTES_PER_BLOCK, V210_PIXELS_PER_BLOCK};

/// Bytes of one v210 row of `width` pixels: whole 128-byte blocks of 48.
pub fn row_bytes(width: u32) -> usize {
    width.div_ceil(V210_PIXELS_PER_BLOCK) as usize * V210_BYTES_PER_BLOCK as usize
}

/// Bytes of a 6-pixel group (four words).
pub const GROUP_BYTES: usize = 16;

const MASK10: u32 = 0x3FF;

#[inline]
fn word(a: u16, b: u16, c: u16) -> [u8; 4] {
    let v =
        (u32::from(a) & MASK10) | ((u32::from(b) & MASK10) << 10) | ((u32::from(c) & MASK10) << 20);
    v.to_le_bytes()
}

#[inline]
fn fields(w: &[u8]) -> (u16, u16, u16) {
    let v = u32::from_le_bytes([w[0], w[1], w[2], w[3]]);
    (
        (v & MASK10) as u16,
        ((v >> 10) & MASK10) as u16,
        ((v >> 20) & MASK10) as u16,
    )
}

/// Packs one row. Width = `y.len()`, which must be a multiple of 6;
/// `cb` and `cr` hold `width / 2` samples each; `out` holds at least
/// [`row_bytes`] bytes. Padding bytes after the last group are written 0.
pub fn pack_row(y: &[u16], cb: &[u16], cr: &[u16], out: &mut [u8]) {
    let width = y.len();
    debug_assert_eq!(width % 6, 0, "v210 rows are whole 6-pixel groups");
    debug_assert!(cb.len() >= width / 2 && cr.len() >= width / 2);
    let groups = width / 6;
    debug_assert!(out.len() >= groups * GROUP_BYTES);
    for g in 0..groups {
        let y = &y[g * 6..g * 6 + 6];
        let cb = &cb[g * 3..g * 3 + 3];
        let cr = &cr[g * 3..g * 3 + 3];
        let o = &mut out[g * GROUP_BYTES..(g + 1) * GROUP_BYTES];
        o[0..4].copy_from_slice(&word(cb[0], y[0], cr[0]));
        o[4..8].copy_from_slice(&word(y[1], cb[1], y[2]));
        o[8..12].copy_from_slice(&word(cr[1], y[3], cb[2]));
        o[12..16].copy_from_slice(&word(y[4], cr[2], y[5]));
    }
    let used = groups * GROUP_BYTES;
    let pad_end = out.len().min(row_bytes_for_pixels(width));
    if pad_end > used {
        out[used..pad_end].fill(0);
    }
}

fn row_bytes_for_pixels(width: usize) -> usize {
    width.div_ceil(V210_PIXELS_PER_BLOCK as usize) * V210_BYTES_PER_BLOCK as usize
}

/// Unpacks one row. Width = `y.len()`, a multiple of 6; `cb` and `cr`
/// receive `width / 2` samples each; `row` holds at least the groups' bytes.
pub fn unpack_row(row: &[u8], y: &mut [u16], cb: &mut [u16], cr: &mut [u16]) {
    let width = y.len();
    debug_assert_eq!(width % 6, 0, "v210 rows are whole 6-pixel groups");
    let groups = width / 6;
    debug_assert!(row.len() >= groups * GROUP_BYTES);
    debug_assert!(cb.len() >= width / 2 && cr.len() >= width / 2);
    for g in 0..groups {
        let r = &row[g * GROUP_BYTES..(g + 1) * GROUP_BYTES];
        let (cb0, y0, cr0) = fields(&r[0..4]);
        let (y1, cb1, y2) = fields(&r[4..8]);
        let (cr1, y3, cb2) = fields(&r[8..12]);
        let (y4, cr2, y5) = fields(&r[12..16]);
        let ys = &mut y[g * 6..g * 6 + 6];
        ys[0] = y0;
        ys[1] = y1;
        ys[2] = y2;
        ys[3] = y3;
        ys[4] = y4;
        ys[5] = y5;
        let cbs = &mut cb[g * 3..g * 3 + 3];
        cbs[0] = cb0;
        cbs[1] = cb1;
        cbs[2] = cb2;
        let crs = &mut cr[g * 3..g * 3 + 3];
        crs[0] = cr0;
        crs[1] = cr1;
        crs[2] = cr2;
    }
}

/// Reads luma sample `x` of a packed row without unpacking the whole row.
/// `None` if the row is too short.
pub fn luma_at(row: &[u8], x: usize) -> Option<u16> {
    let g = x / 6;
    let k = x % 6;
    let r = row.get(g * GROUP_BYTES..(g + 1) * GROUP_BYTES)?;
    // (word index, field index) of luma k within the group.
    let (w, f) = match k {
        0 => (0, 1),
        1 => (1, 0),
        2 => (1, 2),
        3 => (2, 1),
        4 => (3, 0),
        _ => (3, 2),
    };
    let (a, b, c) = fields(&r[w * 4..w * 4 + 4]);
    Some(match f {
        0 => a,
        1 => b,
        _ => c,
    })
}

/// Black in limited range: Y' = 64, Cb = Cr = 512.
pub const BLACK_Y: u16 = 64;
/// See [`BLACK_Y`].
pub const BLACK_C: u16 = 512;

/// Fills a Planar16 picture (Y' plane, then Cb, then Cr, LE u16) with black.
pub fn fill_black_planar16(buf: &mut [u8], width: u32, height: u32) {
    let w = width as usize;
    let h = height as usize;
    let y_bytes = w * h * 2;
    let c_bytes = (w / 2) * h * 2;
    let total = y_bytes + 2 * c_bytes;
    debug_assert!(buf.len() >= total);
    let end = buf.len().min(total);
    let yb = BLACK_Y.to_le_bytes();
    let cb = BLACK_C.to_le_bytes();
    let y_end = end.min(y_bytes);
    buf[..y_end].as_chunks_mut::<2>().0.fill(yb);
    buf[y_end..end].as_chunks_mut::<2>().0.fill(cb);
}

/// Fills a v210 picture with black, padding bytes 0.
pub fn fill_black_v210(buf: &mut [u8], width: u32, height: u32) {
    let rb = row_bytes(width);
    let groups = (width as usize).div_ceil(6);
    let mut group = [0u8; GROUP_BYTES];
    group[0..4].copy_from_slice(&word(BLACK_C, BLACK_Y, BLACK_C));
    group[4..8].copy_from_slice(&word(BLACK_Y, BLACK_C, BLACK_Y));
    group[8..12].copy_from_slice(&word(BLACK_C, BLACK_Y, BLACK_C));
    group[12..16].copy_from_slice(&word(BLACK_Y, BLACK_C, BLACK_Y));
    debug_assert!(buf.len() >= rb * height as usize);
    for row in buf.chunks_exact_mut(rb).take(height as usize) {
        let used = groups * GROUP_BYTES;
        row[..used].as_chunks_mut::<GROUP_BYTES>().0.fill(group);
        row[used..].fill(0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::conformance::SplitMix64;

    #[test]
    fn row_bytes_matches_spec() {
        assert_eq!(row_bytes(1920), 5120);
        assert_eq!(row_bytes(48), 128);
        assert_eq!(row_bytes(6), 128);
        assert_eq!(row_bytes(384), 1024);
    }

    #[test]
    fn hand_packed_group() {
        let y = [1u16, 2, 3, 4, 5, 6];
        let cb = [10u16, 11, 12];
        let cr = [20u16, 21, 22];
        let mut out = [0xFFu8; 128];
        pack_row(&y, &cb, &cr, &mut out);
        let w = |i: usize| {
            u32::from_le_bytes([out[i * 4], out[i * 4 + 1], out[i * 4 + 2], out[i * 4 + 3]])
        };
        assert_eq!(w(0), 10 | (1 << 10) | (20 << 20));
        assert_eq!(w(1), 2 | (11 << 10) | (3 << 20));
        assert_eq!(w(2), 21 | (4 << 10) | (12 << 20));
        assert_eq!(w(3), 5 | (22 << 10) | (6 << 20));
        assert!(out[16..].iter().all(|&b| b == 0), "padding is zero");
        for (x, &v) in y.iter().enumerate() {
            assert_eq!(luma_at(&out, x), Some(v));
        }
        assert_eq!(luma_at(&out[..8], 5), None);
    }

    #[test]
    fn pack_unpack_round_trip_random() {
        let mut rng = SplitMix64::new(0x5EED);
        for &width in &[6usize, 48, 96, 192, 1920] {
            let mut y = vec![0u16; width];
            let mut cb = vec![0u16; width / 2];
            let mut cr = vec![0u16; width / 2];
            for v in y.iter_mut().chain(cb.iter_mut()).chain(cr.iter_mut()) {
                *v = (rng.next_u64() & 0x3FF) as u16;
            }
            let mut row = vec![0u8; row_bytes(width as u32)];
            pack_row(&y, &cb, &cr, &mut row);
            let mut y2 = vec![0u16; width];
            let mut cb2 = vec![0u16; width / 2];
            let mut cr2 = vec![0u16; width / 2];
            unpack_row(&row, &mut y2, &mut cb2, &mut cr2);
            assert_eq!(y, y2);
            assert_eq!(cb, cb2);
            assert_eq!(cr, cr2);
            for (x, &v) in y.iter().enumerate() {
                assert_eq!(luma_at(&row, x), Some(v));
            }
        }
    }

    #[test]
    fn black_fills() {
        let (w, h) = (96u32, 4u32);
        let mut p = vec![0xAAu8; (w * h * 4) as usize];
        fill_black_planar16(&mut p, w, h);
        let n_y = (w * h) as usize;
        for (i, s) in p.as_chunks::<2>().0.iter().enumerate() {
            let v = u16::from_le_bytes(*s);
            assert_eq!(v, if i < n_y { 64 } else { 512 });
        }
        let mut v = vec![0xAAu8; row_bytes(w) * h as usize];
        fill_black_v210(&mut v, w, h);
        let mut y = vec![0u16; w as usize];
        let mut cb = vec![0u16; w as usize / 2];
        let mut cr = vec![0u16; w as usize / 2];
        for row in v.chunks_exact(row_bytes(w)) {
            unpack_row(row, &mut y, &mut cb, &mut cr);
            assert!(y.iter().all(|&s| s == 64));
            assert!(cb.iter().all(|&s| s == 512));
            assert!(cr.iter().all(|&s| s == 512));
        }
        // 90 px: 15 groups = 240 bytes used of a 256-byte row, 16 pad bytes.
        let mut v = vec![0xAAu8; row_bytes(90) * 2];
        fill_black_v210(&mut v, 90, 2);
        assert!(v[240..256].iter().all(|&b| b == 0));
        assert!(v[496..512].iter().all(|&b| b == 0));
    }
}
