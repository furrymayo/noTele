//! The CPU reference keyer (D-027 items 3 and 4): the whole chain the GPU
//! keyer in `notele-render` implements, on the CPU, so the two can be
//! compared pixel by pixel.
//!
//! 1. Per pixel, the colour by the chroma rule ([`crate::frame`]).
//! 2. Raw key: trilinear lookup in the baked [`Lut`].
//! 3. Clean-up: the 3 x 3 median of the raw key, clamp-to-edge at the
//!    borders. It removes isolated single-pixel errors; it also removes
//!    features thinner than 2 px (SPEC §10.2).
//! 4. Output: one `u16` per pixel, `round(key * 65535)`.
//!
//! [`MatteStats`] are recounted from the finished matte on the integer
//! values ([`PAINTABLE_MIN`], [`UNCERTAIN_MIN`], [`UNCERTAIN_MAX`]), the same
//! comparisons the GPU makes, so the two agree exactly.

use crate::MatteStats;
use crate::frame::FrameView;
use crate::lut::Lut;

/// Full scale of the 16-bit matte.
pub const MATTE_FULL_SCALE: f32 = 65535.0;
/// Smallest matte value counted as paintable (`key >= 0.9`).
pub const PAINTABLE_MIN: u16 = 58982;
/// Smallest matte value counted as uncertain (`key > 0.1`).
pub const UNCERTAIN_MIN: u16 = 6554;
/// Largest matte value counted as uncertain (`key < 0.9`).
pub const UNCERTAIN_MAX: u16 = 58981;

/// The raw (unfiltered) key of every pixel, row-major.
pub fn raw_key(frame: &FrameView<'_>, lut: &Lut) -> Vec<f32> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let mut out = Vec::with_capacity(w * h);
    for row in 0..h {
        for x in 0..w {
            out.push(lut.lookup(frame.colour(x, row)));
        }
    }
    out
}

/// The median of nine values.
fn median9(mut v: [f32; 9]) -> f32 {
    // Partial insertion sort is enough for nine values.
    for i in 1..9 {
        let mut j = i;
        while j > 0 && v[j - 1] > v[j] {
            v.swap(j - 1, j);
            j -= 1;
        }
    }
    v[4]
}

/// The 3 x 3 median of `raw` (`width` x `height`), clamp-to-edge.
pub fn median3x3(raw: &[f32], width: usize, height: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(width * height);
    let at = |x: isize, y: isize| -> f32 {
        let xc = x.clamp(0, width as isize - 1) as usize;
        let yc = y.clamp(0, height as isize - 1) as usize;
        raw.get(yc * width + xc).copied().unwrap_or(0.0)
    };
    for y in 0..height as isize {
        for x in 0..width as isize {
            let v = [
                at(x - 1, y - 1),
                at(x, y - 1),
                at(x + 1, y - 1),
                at(x - 1, y),
                at(x, y),
                at(x + 1, y),
                at(x - 1, y + 1),
                at(x, y + 1),
                at(x + 1, y + 1),
            ];
            out.push(median9(v));
        }
    }
    out
}

/// `round(key * 65535)` as `u16`, the matte's output quantisation, written
/// as `floor(k * 65535 + 0.5)`: the same expression as the shader, whose
/// `round()` would be round-half-to-even.
pub fn quantise(key: f32) -> u16 {
    (key.clamp(0.0, 1.0) * MATTE_FULL_SCALE + 0.5).floor() as u16
}

/// The whole chain: the filtered 16-bit matte of `frame` under `lut`.
pub fn key_frame(frame: &FrameView<'_>, lut: &Lut) -> Vec<u16> {
    let (w, h) = (frame.width() as usize, frame.height() as usize);
    let raw = raw_key(frame, lut);
    median3x3(&raw, w, h).into_iter().map(quantise).collect()
}

/// Exact counts behind [`MatteStats`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counts {
    /// Footprint pixels (all pixels without a footprint).
    pub footprint: u64,
    /// Footprint pixels with matte `>= PAINTABLE_MIN`.
    pub paintable: u64,
    /// Footprint pixels with `UNCERTAIN_MIN <= matte <= UNCERTAIN_MAX`.
    pub uncertain: u64,
}

impl Counts {
    /// The fractions (zeros for an empty footprint).
    pub fn stats(&self) -> MatteStats {
        if self.footprint == 0 {
            return MatteStats::default();
        }
        let f = self.footprint as f64;
        MatteStats {
            paintable_in_graphics: (self.paintable as f64 / f) as f32,
            uncertain_in_graphics: (self.uncertain as f64 / f) as f32,
        }
    }
}

/// Recounts the stats of a finished matte. `footprint` is one byte per
/// pixel (non-zero = inside); `None` means the whole frame.
pub fn recount(matte: &[u16], footprint: Option<&[u8]>) -> Counts {
    let mut c = Counts::default();
    for (i, &q) in matte.iter().enumerate() {
        if let Some(fp) = footprint
            && fp.get(i).copied().unwrap_or(0) == 0
        {
            continue;
        }
        c.footprint += 1;
        if q >= PAINTABLE_MIN {
            c.paintable += 1;
        } else if q >= UNCERTAIN_MIN {
            c.uncertain += 1;
        }
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::PlanarFrame;
    use crate::{KeyerPreset, PaletteEntry, YCbCr10};

    fn lut() -> Lut {
        Lut::bake(&KeyerPreset {
            name: "t".into(),
            revision: 1,
            camera: "c".into(),
            lighting: "day".into(),
            include: vec![PaletteEntry {
                label: "a".into(),
                group: String::new(),
                centre: YCbCr10 {
                    y: 300,
                    cb: 480,
                    cr: 496,
                },
                inner: [30.0; 3],
                outer: [60.0; 3],
            }],
            exclude: vec![],
            blend: Vec::new(),
            difference: None,
        })
    }

    #[test]
    fn thresholds_match_the_fractions() {
        assert_eq!(quantise(0.9), 58982);
        assert_eq!(quantise(0.1), 6554);
        assert_eq!(quantise(1.0), 65535);
        assert_eq!(quantise(-1.0), 0);
        assert!(f32::from(PAINTABLE_MIN) / MATTE_FULL_SCALE >= 0.9);
        assert!(f32::from(PAINTABLE_MIN - 1) / MATTE_FULL_SCALE < 0.9);
        assert!(f32::from(UNCERTAIN_MIN) / MATTE_FULL_SCALE > 0.1);
        assert!(f32::from(UNCERTAIN_MIN - 1) / MATTE_FULL_SCALE <= 0.1);
        assert_eq!(UNCERTAIN_MAX + 1, PAINTABLE_MIN);
    }

    #[test]
    fn median_removes_a_single_pixel_and_clamps_at_edges() {
        let (w, h) = (5, 4);
        let mut raw = vec![1.0f32; w * h];
        raw[2 * w + 2] = 0.0;
        let m = median3x3(&raw, w, h);
        assert!(m.iter().all(|v| *v == 1.0));
        // A 2 px wide vertical bar survives, a 1 px bar does not.
        let mut raw = vec![0.0f32; 8 * 6];
        for y in 0..6 {
            raw[y * 8 + 3] = 1.0;
            raw[y * 8 + 4] = 1.0;
        }
        let m = median3x3(&raw, 8, 6);
        assert_eq!(m[2 * 8 + 3], 1.0);
        let mut raw = vec![0.0f32; 8 * 6];
        for y in 0..6 {
            raw[y * 8 + 3] = 1.0;
        }
        let m = median3x3(&raw, 8, 6);
        assert_eq!(m[2 * 8 + 3], 0.0);
        // Edge: a corner pixel's window clamps, so a uniform frame stays.
        assert_eq!(median9([5.0, 1.0, 9.0, 3.0, 7.0, 2.0, 8.0, 4.0, 6.0]), 5.0);
    }

    #[test]
    fn chain_and_recount() {
        let (w, h) = (6u32, 3u32);
        let n = (w * h) as usize;
        // Rows: inside the include, far outside, at the taper midpoint.
        let mut y = vec![300u16; n];
        for x in 0..w as usize {
            y[w as usize + x] = 900;
            y[2 * w as usize + x] = 345;
        }
        let cb = vec![480u16; n / 2];
        let cr = vec![496u16; n / 2];
        let f = FrameView::Planar16(PlanarFrame {
            width: w,
            height: h,
            y: &y,
            cb: &cb,
            cr: &cr,
        });
        let lut = lut();
        let raw = raw_key(&f, &lut);
        assert_eq!(raw[0], 1.0);
        assert_eq!(raw[w as usize], 0.0);
        assert!((raw[2 * w as usize] - 0.5).abs() < 1e-6);
        let m = key_frame(&f, &lut);
        assert_eq!(m.len(), n);
        // Row 0's window reaches rows 0 and 1 (clamped): five 1s and four
        // 0s in the interior -> median 1; row 1 sees 1, 0, 0.5 -> 0.5.
        assert_eq!(m[2], 65535);
        assert_eq!(m[w as usize + 2], 32768);
        let c = recount(&m, None);
        assert_eq!(c.footprint, n as u64);
        assert_eq!(c.paintable, 6);
        let s = c.stats();
        assert!((s.paintable_in_graphics - 6.0 / 18.0).abs() < 1e-6);
        let fp: Vec<u8> = (0..n).map(|i| u8::from(i < w as usize)).collect();
        let c = recount(&m, Some(&fp));
        assert_eq!((c.footprint, c.paintable, c.uncertain), (6, 6, 0));
        assert_eq!(
            recount(&m, Some(&vec![0u8; n])).stats(),
            MatteStats::default()
        );
    }
}
