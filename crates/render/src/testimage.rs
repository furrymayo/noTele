//! Licence-clean test images from a seed (`notele-tools testimage`, T-LOGO):
//! a generated pattern the project owns outright, with no text, mark, team,
//! league, venue or sponsor content (D-036 c).
//!
//! The pattern is fixed; the seed picks its colours. It carries everything
//! T-LOGO measures (ACCEPTANCE §10.4):
//! - corner and edge fiducials: 1-texel crosses, 7 texels long, centred on
//!   a texel centre ([`TestImage::fiducials`]);
//! - a 1-texel border line one texel in from the opaque region's edge;
//! - flat patches at the edges of the BT.709 gamut (`[TestImage::patches]`:
//!   black, white, the primaries and their complements);
//! - an alpha ramp (opaque to transparent, linear in alpha, along +x) and
//!   a hard alpha edge between two flat colours;
//! - transparent outer corners, so the alpha channel is exercised.

use crate::image::{DecodedImage, encode_png};
use notele_core::hash;

/// Smallest side the pattern fits.
pub const MIN_SIDE: u32 = 32;

/// A generated test image, straight R'G'B'A 16-bit, plus where its features
/// are (texel coordinates; `+0.5` is a texel centre).
#[derive(Clone, Debug, PartialEq)]
pub struct TestImage {
    pub width: u32,
    pub height: u32,
    pub seed: u64,
    pub rgba: Vec<[u16; 4]>,
    /// Fiducial cross centres, texel coordinates of the centre texel's
    /// centre, with the cross colour.
    pub fiducials: Vec<([f64; 2], [u16; 4])>,
    /// Flat patches `(x0, y0, x1, y1)` in texels (half open) and their
    /// straight colour. Every patch is opaque.
    pub patches: Vec<([u32; 4], [u16; 4])>,
    /// The alpha ramp `(x0, y0, x1, y1)`: alpha falls linearly from 1 at
    /// `x0` to 0 at `x1`.
    pub ramp: [u32; 4],
}

const FULL: u16 = 65535;

/// Gamut-edge patch colours: K, W, R, G, B, C, M, Y.
const PATCH_COLOURS: [[u16; 4]; 8] = [
    [0, 0, 0, FULL],
    [FULL, FULL, FULL, FULL],
    [FULL, 0, 0, FULL],
    [0, FULL, 0, FULL],
    [0, 0, FULL, FULL],
    [0, FULL, FULL, FULL],
    [FULL, 0, FULL, FULL],
    [FULL, FULL, 0, FULL],
];

fn splitmix(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn unit(state: &mut u64) -> f64 {
    (splitmix(state) >> 11) as f64 / (1u64 << 53) as f64
}

fn to16(v: f64) -> u16 {
    (v.clamp(0.0, 1.0) * f64::from(FULL) + 0.5) as u16
}

impl TestImage {
    /// Generates the `width x height` pattern for `seed`. Sides below
    /// [`MIN_SIDE`] are raised to it.
    pub fn generate(seed: u64, width: u32, height: u32) -> TestImage {
        let (w, h) = (width.max(MIN_SIDE), height.max(MIN_SIDE));
        let mut rng = seed ^ 0x6e6f_5465_6c65_2d31; // "noTele-1"
        // Two background colours (a diagonal gradient between them) and a
        // contrasting fiducial colour, all mid-gamut so they never clip.
        let pick = |rng: &mut u64| {
            [
                0.15 + 0.6 * unit(rng),
                0.15 + 0.6 * unit(rng),
                0.15 + 0.6 * unit(rng),
            ]
        };
        let bg0 = pick(&mut rng);
        let bg1 = pick(&mut rng);
        let fid = {
            let mean = (bg0[0] + bg0[1] + bg0[2] + bg1[0] + bg1[1] + bg1[2]) / 6.0;
            let v = if mean > 0.45 { 0.02 } else { 0.98 };
            [to16(v), to16(v), to16(v), FULL]
        };
        // The opaque region: the image less a corner cut of `cut` texels
        // (the corners are transparent, alpha 0, so the outline of the
        // drawn fill is the area polygon, not the image).
        let cut = (w.min(h) / 8).max(3);
        let inset = 1u32; // border line position from the opaque edge
        let mut rgba = vec![[0u16; 4]; (w * h) as usize];
        let opaque = |x: u32, y: u32| -> bool {
            let cx = x.min(w - 1 - x);
            let cy = y.min(h - 1 - y);
            cx + cy >= cut
        };
        for y in 0..h {
            for x in 0..w {
                let t = (f64::from(x) / f64::from(w - 1) + f64::from(y) / f64::from(h - 1)) / 2.0;
                let c = [
                    bg0[0] + (bg1[0] - bg0[0]) * t,
                    bg0[1] + (bg1[1] - bg0[1]) * t,
                    bg0[2] + (bg1[2] - bg0[2]) * t,
                ];
                let a = if opaque(x, y) { FULL } else { 0 };
                rgba[(y * w + x) as usize] = [to16(c[0]), to16(c[1]), to16(c[2]), a];
            }
        }
        let put = |rgba: &mut Vec<[u16; 4]>, x: u32, y: u32, c: [u16; 4]| {
            if x < w && y < h {
                rgba[(y * w + x) as usize] = c;
            }
        };
        // Border line: one texel in from the opaque region's straight edges.
        for x in cut..w - cut {
            put(&mut rgba, x, inset, fid);
            put(&mut rgba, x, h - 1 - inset, fid);
        }
        for y in cut..h - cut {
            put(&mut rgba, inset, y, fid);
            put(&mut rgba, w - 1 - inset, y, fid);
        }
        // Fiducials: 1-texel crosses, arm 3, at the four corners of the
        // opaque region's inner square and the four edge midpoints.
        let m = cut + 4;
        let centres = [
            (m, m),
            (w - 1 - m, m),
            (m, h - 1 - m),
            (w - 1 - m, h - 1 - m),
            (w / 2, m),
            (w / 2, h - 1 - m),
            (m, h / 2),
            (w - 1 - m, h / 2),
        ];
        let mut fiducials = Vec::with_capacity(centres.len());
        for (cx, cy) in centres {
            for d in 0..=3u32 {
                put(&mut rgba, cx + d, cy, fid);
                put(&mut rgba, cx - d, cy, fid);
                put(&mut rgba, cx, cy + d, fid);
                put(&mut rgba, cx, cy - d, fid);
            }
            fiducials.push(([f64::from(cx) + 0.5, f64::from(cy) + 0.5], fid));
        }
        // Flat patches: a row of eight across the upper middle.
        let pw = ((w - 2 * (m + 6)) / 8).max(2);
        let ph = (h / 8).max(2);
        let py = m + 6;
        let px0 = (w - 8 * pw) / 2;
        let mut patches = Vec::with_capacity(8);
        for (k, colour) in PATCH_COLOURS.iter().enumerate() {
            let x0 = px0 + k as u32 * pw;
            for y in py..py + ph {
                for x in x0..x0 + pw {
                    put(&mut rgba, x, y, *colour);
                }
            }
            patches.push(([x0, py, x0 + pw, py + ph], *colour));
        }
        // Alpha ramp (left half) and a hard alpha edge between two flat
        // colours (right half), across the lower middle.
        let ry0 = h - m - 6 - ph;
        let ramp = [px0, ry0, px0 + 4 * pw, ry0 + ph];
        for y in ry0..ry0 + ph {
            for x in ramp[0]..ramp[2] {
                let a = 1.0 - f64::from(x - ramp[0]) / f64::from(ramp[2] - ramp[0]);
                let c = PATCH_COLOURS[7];
                put(&mut rgba, x, y, [c[0], c[1], c[2], to16(a)]);
            }
            for x in ramp[2]..px0 + 8 * pw {
                let c = if x < ramp[2] + 2 * pw {
                    PATCH_COLOURS[2]
                } else {
                    [0, 0, FULL, FULL / 2]
                };
                put(&mut rgba, x, y, c);
            }
        }
        TestImage {
            width: w,
            height: h,
            seed,
            rgba,
            fiducials,
            patches,
            ramp,
        }
    }

    /// The image as a decoded PNG would present it (for tests that skip
    /// the file). The hash is of the PNG bytes [`TestImage::png`] writes.
    pub fn decoded(&self) -> DecodedImage {
        DecodedImage {
            width: self.width,
            height: self.height,
            rgba: self.rgba.clone(),
            sha256: hash::sha256(&self.png()),
        }
    }

    /// The image as an sRGB-tagged 16-bit PNG.
    pub fn png(&self) -> Vec<u8> {
        // The encoder only fails on size mismatches, which `generate` rules out.
        encode_png(self.width, self.height, &self.rgba, 16, true).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::image::decode_png_bytes;
    use std::path::Path;

    #[test]
    fn generated_image_round_trips_through_png_and_is_deterministic() {
        let a = TestImage::generate(1, 64, 64);
        let b = TestImage::generate(1, 64, 64);
        assert_eq!(a, b);
        let c = TestImage::generate(2, 64, 64);
        assert_ne!(a.rgba, c.rgba);
        let png = a.png();
        let d = decode_png_bytes(Path::new("t.png"), &png).unwrap();
        assert_eq!(d.rgba, a.rgba);
        assert_eq!(d.sha256, a.decoded().sha256);
        // Corners transparent, centre opaque, fiducial texels the fiducial colour.
        assert_eq!(a.rgba[0][3], 0);
        assert_eq!(a.rgba[(32 * 64 + 32) as usize][3], FULL);
        for (c, col) in &a.fiducials {
            let (x, y) = (c[0] as u32, c[1] as u32);
            assert_eq!(a.rgba[(y * 64 + x) as usize], *col);
        }
        assert_eq!(a.patches.len(), 8);
        for (r, col) in &a.patches {
            assert_eq!(a.rgba[(r[1] * 64 + r[0]) as usize], *col);
        }
        // The ramp's alpha falls monotonically.
        let y = a.ramp[1];
        let row: Vec<u16> = (a.ramp[0]..a.ramp[2])
            .map(|x| a.rgba[(y * 64 + x) as usize][3])
            .collect();
        assert!(row.windows(2).all(|p| p[0] >= p[1]) && row[0] == FULL);
    }

    #[test]
    fn small_sizes_are_raised_to_the_minimum() {
        let a = TestImage::generate(3, 4, 4);
        assert_eq!((a.width, a.height), (MIN_SIDE, MIN_SIDE));
    }
}
