//! Colour conversion and sample packing (SPEC §6.1 to §6.3; card M1-04,
//! D4.8): gamma-encoded BT.709 R'G'B' to limited-range 10-bit Y'CbCr, 4:2:2
//! chroma co-sited with even luma samples, Gaussian code noise, rounding
//! and the legal-code clamp, the `Planar16` frame and its v210 packing.

use super::hash::{self, Stream};
use super::shot::NoiseSpec;
use notele_core::video::{MAX_LEGAL_CODE_10, MIN_LEGAL_CODE_10};

/// BT.709 luma coefficients.
const KR: f64 = 0.2126;
const KG: f64 = 0.7152;
const KB: f64 = 0.0722;

/// R'G'B' (0 to 1) to the exact (unrounded) 10-bit limited-range codes
/// `[Y', Cb, Cr]`: `Y = 64 + 876 Y'`, `C = 512 + 896 C'`.
pub fn ycbcr_codes(rgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = rgb;
    let y = KR * r + KG * g + KB * b;
    let cb = (b - y) / (2.0 * (1.0 - KB));
    let cr = (r - y) / (2.0 * (1.0 - KR));
    [64.0 + 876.0 * y, 512.0 + 896.0 * cb, 512.0 + 896.0 * cr]
}

/// The inverse, for display only (the contact sheet): codes to R'G'B'
/// clamped to 0 to 1.
pub fn display_rgb(y: f64, cb: f64, cr: f64) -> [f64; 3] {
    let yn = (y - 64.0) / 876.0;
    let cbn = (cb - 512.0) / 896.0;
    let crn = (cr - 512.0) / 896.0;
    let r = yn + 2.0 * (1.0 - KR) * crn;
    let b = yn + 2.0 * (1.0 - KB) * cbn;
    let g = (yn - KR * r - KB * b) / KG;
    [r.clamp(0.0, 1.0), g.clamp(0.0, 1.0), b.clamp(0.0, 1.0)]
}

/// Round to the nearest code and clamp to the legal range (SPEC §6.2).
pub fn quantise(v: f64) -> u16 {
    let r = v.round();
    if r.is_nan() {
        return MIN_LEGAL_CODE_10;
    }
    r.clamp(f64::from(MIN_LEGAL_CODE_10), f64::from(MAX_LEGAL_CODE_10)) as u16
}

/// A `Planar16` frame (SPEC §6.3): Y' at full resolution, Cb and Cr at
/// half horizontal resolution, each sample a 10-bit code in a `u16`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Planar {
    pub width: u32,
    pub height: u32,
    pub y: Vec<u16>,
    pub cb: Vec<u16>,
    pub cr: Vec<u16>,
}

impl Planar {
    /// Bytes per frame as `yuv422p10le` raw video: `w * h * 2` of Y' plus
    /// two chroma planes of `w / 2 * h * 2` each.
    pub fn byte_len(width: u32, height: u32) -> usize {
        let w = width as usize;
        let h = height as usize;
        w * h * 2 + 2 * (w / 2) * h * 2
    }

    /// The frame as little-endian `u16` bytes, Y' then Cb then Cr (the
    /// `yuv422p10le` raw layout, which is what FFmpeg decodes v210 to).
    #[allow(dead_code, reason = "used by tests and by card M1-05's verifier")]
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(Self::byte_len(self.width, self.height));
        for plane in [&self.y, &self.cb, &self.cr] {
            for s in plane {
                out.extend_from_slice(&s.to_le_bytes());
            }
        }
        out
    }

    /// FNV-1a 64 of [`Planar::to_bytes`].
    pub fn fnv1a64(&self) -> u64 {
        let mut h = 0xCBF2_9CE4_8422_2325_u64;
        for plane in [&self.y, &self.cb, &self.cr] {
            for s in plane {
                h = hash::fnv1a64_continue(h, &s.to_le_bytes());
            }
        }
        h
    }

    /// Hash of raw `yuv422p10le` bytes, for comparing a decoded frame.
    #[allow(dead_code, reason = "used by tests and by card M1-05's verifier")]
    pub fn fnv1a64_of_bytes(bytes: &[u8]) -> u64 {
        hash::fnv1a64(bytes)
    }
}

/// Converts a rendered R'G'B' frame to a `Planar` frame. Chroma for site
/// `k` (co-sited with luma `2k`) is the `[1 2 1] / 4` filter of the
/// per-pixel chroma at `2k - 1`, `2k`, `2k + 1` (edges clamped). With
/// `noise`, Gaussian code noise keyed on `(seed, frame, plane, sample)` is
/// added before rounding (D4.8).
pub fn to_planar(
    rgb: &[[f64; 3]],
    width: u32,
    height: u32,
    noise: Option<(u64, u32, &NoiseSpec)>,
) -> Planar {
    let w = width as usize;
    let h = height as usize;
    let cw = w / 2;
    let mut y = vec![0u16; w * h];
    let mut cb = vec![0u16; cw * h];
    let mut cr = vec![0u16; cw * h];
    // Rows are independent (the noise is keyed on the absolute sample
    // index), so split them over threads in fixed bands; the result does
    // not depend on the band count.
    let threads = std::thread::available_parallelism()
        .map_or(1, |n| n.get())
        .clamp(1, 64);
    let rows_per_band = h.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        let bands = y
            .chunks_mut(rows_per_band * w)
            .zip(cb.chunks_mut(rows_per_band * cw))
            .zip(cr.chunks_mut(rows_per_band * cw))
            .enumerate();
        for (b, ((yb, cbb), crb)) in bands {
            s.spawn(move || {
                convert_rows(rgb, w, b * rows_per_band, yb, cbb, crb, noise);
            });
        }
    });
    Planar {
        width,
        height,
        y,
        cb,
        cr,
    }
}

/// Converts rows `row0..` of `rgb` into the given plane slices.
fn convert_rows(
    rgb: &[[f64; 3]],
    w: usize,
    row0: usize,
    y: &mut [u16],
    cb: &mut [u16],
    cr: &mut [u16],
    noise: Option<(u64, u32, &NoiseSpec)>,
) {
    let cw = w / 2;
    let rows = y.len() / w;
    let mut row_cb = vec![0.0; w];
    let mut row_cr = vec![0.0; w];
    let gauss = |stream: Stream, sample: usize, sigma: f64| -> f64 {
        match noise {
            Some((seed, frame, _)) if sigma > 0.0 => {
                let s = sample as i64;
                let g = hash::gaussian(
                    hash::hash(seed, stream as u64, &[i64::from(frame), s, 0]),
                    hash::hash(seed, stream as u64, &[i64::from(frame), s, 1]),
                );
                sigma * g
            }
            _ => 0.0,
        }
    };
    let (sig_y, sig_c) = noise.map_or((0.0, 0.0), |(_, _, n)| (n.sigma_y_codes, n.sigma_c_codes));
    for jj in 0..rows {
        let j = row0 + jj;
        for i in 0..w {
            let c = ycbcr_codes(rgb[j * w + i]);
            let idx = j * w + i;
            y[jj * w + i] = quantise(c[0] + gauss(Stream::NoiseY, idx, sig_y));
            row_cb[i] = c[1];
            row_cr[i] = c[2];
        }
        for k in 0..cw {
            let i = 2 * k;
            let l = i.saturating_sub(1);
            let r = (i + 1).min(w - 1);
            let fcb = 0.25 * (row_cb[l] + 2.0 * row_cb[i] + row_cb[r]);
            let fcr = 0.25 * (row_cr[l] + 2.0 * row_cr[i] + row_cr[r]);
            let idx = j * cw + k;
            cb[jj * cw + k] = quantise(fcb + gauss(Stream::NoiseCb, idx, sig_c));
            cr[jj * cw + k] = quantise(fcr + gauss(Stream::NoiseCr, idx, sig_c));
        }
    }
}

/// Bytes of one v210 row for `width` pixels (SPEC §6.3): rows are padded
/// to whole 48-pixel, 128-byte blocks.
pub fn v210_row_bytes(width: u32) -> usize {
    width.div_ceil(48) as usize * 128
}

/// Packs a `Planar` frame as v210 (SPEC §6.3, D3): per 6 pixels four
/// little-endian `u32` words `Cb0 | Y0 << 10 | Cr0 << 20`,
/// `Y1 | Cb1 << 10 | Y2 << 20`, `Cr1 | Y3 << 10 | Cb2 << 20`,
/// `Y4 | Cr2 << 10 | Y5 << 20`. Chroma `k` of a row belongs to luma `2k`.
pub fn pack_v210(p: &Planar, out: &mut Vec<u8>) {
    let w = p.width as usize;
    let cw = w / 2;
    let row_bytes = v210_row_bytes(p.width);
    out.clear();
    out.reserve(row_bytes * p.height as usize);
    let word = |out: &mut Vec<u8>, a: u16, b: u16, c: u16| {
        let v = u32::from(a) | (u32::from(b) << 10) | (u32::from(c) << 20);
        out.extend_from_slice(&v.to_le_bytes());
    };
    for j in 0..p.height as usize {
        let start = out.len();
        let ys = &p.y[j * w..(j + 1) * w];
        let cbs = &p.cb[j * cw..(j + 1) * cw];
        let crs = &p.cr[j * cw..(j + 1) * cw];
        let groups = w / 6;
        for g in 0..groups {
            let y = &ys[g * 6..g * 6 + 6];
            let cb = &cbs[g * 3..g * 3 + 3];
            let cr = &crs[g * 3..g * 3 + 3];
            word(out, cb[0], y[0], cr[0]);
            word(out, y[1], cb[1], y[2]);
            word(out, cr[1], y[3], cb[2]);
            word(out, y[4], cr[2], y[5]);
        }
        // Partial group and block padding (none at 1920).
        let rem = w - groups * 6;
        if rem > 0 {
            let get = |s: &[u16], k: usize| s.get(k).copied().unwrap_or(0);
            let y = |k: usize| get(ys, groups * 6 + k);
            let cb = |k: usize| get(cbs, groups * 3 + k);
            let cr = |k: usize| get(crs, groups * 3 + k);
            word(out, cb(0), y(0), cr(0));
            word(out, y(1), cb(1), y(2));
            word(out, cr(1), y(3), cb(2));
            word(out, y(4), cr(2), y(5));
        }
        while out.len() - start < row_bytes {
            out.push(0);
        }
    }
}

/// Unpacks v210 bytes back to a `Planar` frame (tests and the decode
/// cross-check).
#[allow(dead_code, reason = "used by tests and by card M1-05's verifier")]
pub fn unpack_v210(bytes: &[u8], width: u32, height: u32) -> Option<Planar> {
    let w = width as usize;
    let cw = w / 2;
    let row_bytes = v210_row_bytes(width);
    if bytes.len() < row_bytes * height as usize {
        return None;
    }
    let mut y = Vec::with_capacity(w * height as usize);
    let mut cb = Vec::with_capacity(cw * height as usize);
    let mut cr = Vec::with_capacity(cw * height as usize);
    for j in 0..height as usize {
        let row = &bytes[j * row_bytes..(j + 1) * row_bytes];
        let words: Vec<u32> = row
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| u32::from_le_bytes(*c))
            .collect();
        let mut ys = Vec::with_capacity(w + 6);
        let mut cbs = Vec::with_capacity(cw + 3);
        let mut crs = Vec::with_capacity(cw + 3);
        for g in words.as_chunks::<4>().0 {
            let f = |v: u32, s: u32| ((v >> s) & 0x3FF) as u16;
            cbs.push(f(g[0], 0));
            ys.push(f(g[0], 10));
            crs.push(f(g[0], 20));
            ys.push(f(g[1], 0));
            cbs.push(f(g[1], 10));
            ys.push(f(g[1], 20));
            crs.push(f(g[2], 0));
            ys.push(f(g[2], 10));
            cbs.push(f(g[2], 20));
            ys.push(f(g[3], 0));
            crs.push(f(g[3], 10));
            ys.push(f(g[3], 20));
        }
        y.extend_from_slice(ys.get(..w)?);
        cb.extend_from_slice(cbs.get(..cw)?);
        cr.extend_from_slice(crs.get(..cw)?);
    }
    Some(Planar {
        width,
        height,
        y,
        cb,
        cr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reference_colours_land_on_the_known_codes() {
        // Black, white and the clean-pass grey (D7).
        let k = ycbcr_codes([0.0; 3]);
        assert!(
            (k[0] - 64.0).abs() < 1e-9
                && (k[1] - 512.0).abs() < 1e-9
                && (k[2] - 512.0).abs() < 1e-9
        );
        let w = ycbcr_codes([1.0; 3]);
        assert!(
            (w[0] - 940.0).abs() < 1e-9
                && (w[1] - 512.0).abs() < 1e-9
                && (w[2] - 512.0).abs() < 1e-9
        );
        let g = ycbcr_codes(super::super::raster::CLEAN_TURF_RGB);
        assert_eq!(quantise(g[0]), 152);
        assert!((g[0] - 152.0).abs() < 1e-9, "{}", g[0]);
        // Pure red: Y' = 0.2126 -> 250.24, Cr at its maximum 960.
        let r = ycbcr_codes([1.0, 0.0, 0.0]);
        assert!((r[0] - (64.0 + 876.0 * 0.2126)).abs() < 1e-9);
        assert!((r[2] - 960.0).abs() < 1e-9, "{}", r[2]);
        // Pure blue: Cb at its maximum 960.
        let b = ycbcr_codes([0.0, 0.0, 1.0]);
        assert!((b[1] - 960.0).abs() < 1e-9);
        // Inverse round-trips.
        for rgb in [[0.2, 0.5, 0.7], [0.9, 0.1, 0.3], [0.0, 1.0, 0.0]] {
            let c = ycbcr_codes(rgb);
            let back = display_rgb(c[0], c[1], c[2]);
            for i in 0..3 {
                assert!((back[i] - rgb[i]).abs() < 1e-9, "{rgb:?} {back:?}");
            }
        }
    }

    #[test]
    fn quantise_rounds_and_clamps_to_legal_codes() {
        assert_eq!(quantise(151.4), 151);
        assert_eq!(quantise(151.5), 152);
        assert_eq!(quantise(-30.0), 4);
        assert_eq!(quantise(3.9), 4);
        assert_eq!(quantise(1019.4), 1019);
        assert_eq!(quantise(2000.0), 1019);
        assert_eq!(quantise(f64::NAN), 4);
    }

    #[test]
    fn chroma_is_filtered_onto_even_sites() {
        // A 6 x 1 frame: red, red, blue, blue, green, green.
        let rgb = [
            [1.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [0.0, 1.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let p = to_planar(&rgb, 6, 1, None);
        assert_eq!(p.y.len(), 6);
        assert_eq!(p.cb.len(), 3);
        // Site 0 at luma 0: neighbours (clamped) are red, red, red -> Cb of red.
        let red = ycbcr_codes([1.0, 0.0, 0.0]);
        assert_eq!(p.cb[0], quantise(red[1]));
        // Site 1 at luma 2: red, blue, blue -> (red + 2 blue + blue) / 4.
        let blue = ycbcr_codes([0.0, 0.0, 1.0]);
        assert_eq!(p.cb[1], quantise(0.25 * (red[1] + 3.0 * blue[1])));
        assert_eq!(p.cr[1], quantise(0.25 * (red[2] + 3.0 * blue[2])));
        let bytes = p.to_bytes();
        assert_eq!(bytes.len(), Planar::byte_len(6, 1));
        assert_eq!(p.fnv1a64(), Planar::fnv1a64_of_bytes(&bytes));
    }

    #[test]
    fn noise_is_deterministic_and_zero_sigma_is_exact() {
        let rgb = vec![[0.3, 0.5, 0.2]; 64];
        let spec = NoiseSpec {
            sigma_y_codes: 3.0,
            sigma_c_codes: 2.0,
        };
        let a = to_planar(&rgb, 8, 8, Some((7, 3, &spec)));
        let b = to_planar(&rgb, 8, 8, Some((7, 3, &spec)));
        assert_eq!(a, b);
        let c = to_planar(&rgb, 8, 8, Some((7, 4, &spec)));
        assert_ne!(a, c);
        let clean = to_planar(&rgb, 8, 8, None);
        let zero = NoiseSpec {
            sigma_y_codes: 0.0,
            sigma_c_codes: 0.0,
        };
        assert_eq!(clean, to_planar(&rgb, 8, 8, Some((7, 3, &zero))));
        assert!(clean.y.iter().all(|&v| v == clean.y[0]));
        assert!(a.y.iter().any(|&v| v != clean.y[0]));
    }

    #[test]
    fn v210_packs_six_pixels_in_four_words_and_round_trips() {
        let w = 1920;
        let mut p = Planar {
            width: w,
            height: 2,
            y: Vec::new(),
            cb: Vec::new(),
            cr: Vec::new(),
        };
        for i in 0..(w * 2) {
            p.y.push(((i * 7) % 1016 + 4) as u16);
        }
        for i in 0..(w / 2 * 2) {
            p.cb.push(((i * 11) % 1016 + 4) as u16);
            p.cr.push(((i * 13) % 1016 + 4) as u16);
        }
        let mut out = Vec::new();
        pack_v210(&p, &mut out);
        assert_eq!(v210_row_bytes(1920), 5120);
        assert_eq!(out.len(), 5120 * 2);
        // First group, by hand.
        let word = |k: usize| {
            u32::from_le_bytes([out[4 * k], out[4 * k + 1], out[4 * k + 2], out[4 * k + 3]])
        };
        let (y, cb, cr) = (&p.y, &p.cb, &p.cr);
        assert_eq!(
            word(0),
            u32::from(cb[0]) | u32::from(y[0]) << 10 | u32::from(cr[0]) << 20
        );
        assert_eq!(
            word(1),
            u32::from(y[1]) | u32::from(cb[1]) << 10 | u32::from(y[2]) << 20
        );
        assert_eq!(
            word(2),
            u32::from(cr[1]) | u32::from(y[3]) << 10 | u32::from(cb[2]) << 20
        );
        assert_eq!(
            word(3),
            u32::from(y[4]) | u32::from(cr[2]) << 10 | u32::from(y[5]) << 20
        );
        assert_eq!(unpack_v210(&out, w, 2).unwrap(), p);
        // A width that is not a multiple of 48 pads the row.
        assert_eq!(v210_row_bytes(1280), 27 * 128);
    }
}
