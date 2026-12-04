//! The CPU reference of the layer build (docs/SPEC.md §11.2, §11.3; card
//! M2-05): from the drawn layer, the matte and the video frame to a
//! [`TileLayer`], in `f64`, one pixel at a time. The GPU packing pass
//! (`compositor.wgsl`) computes the same quantities in `f32`; the two agree
//! to the rounding of `alpha` (1 in 65535) and of the fill codes (1/16 of a
//! code), checked in `compositor::tests`.
//!
//! Per pixel, with the drawn layer's premultiplied `rgba` and `aux =
//! [tau x alpha, under x alpha]`:
//!
//! - `alpha = rgba.a`; `tau = aux[0] / alpha`; `under = aux[1] / alpha`;
//! - the matte `m` (0 to 1) applies to the under-foreground share:
//!   `A = alpha * (under * m + (1 - under)) * gain` (SPEC §11.2: matte x
//!   gate x fade; `gain` is the frame's gate x fade);
//! - fill colour: `rgb = rgba.rgb / alpha` to limited-range Y'CbCr codes
//!   (§6.2, BT.709), then texture-through `Y'_g = Y'_fill + tau * (Y'_v -
//!   mean15(Y'_v))` with `mean15` the mean of the 15 x 15 window of the
//!   video luma clamped to the frame; `Y'_g` clamped to 64 to 940, `C_g` to
//!   64 to 960;
//! - `alpha_q = floor(A * 65535 + 0.5)`, fill codes `floor(c * 16 + 0.5)`,
//!   then the integer products and the `[1 2 1]` chroma filter of
//!   [`super::layer`].

use super::layer::{
    ALPHA_FULL, CHROMA_EXCURSION, FILL_SCALE, LayerError, TILE_H, TILE_W, TileLayer, tile_grid,
};
use crate::draw::Layer;
use notele_matte::frame::FrameView;

/// Half the texture-through window (15 x 15, SPEC §11.2).
pub const TEXTURE_WINDOW_HALF: i32 = 7;

/// BT.709 luma weights (SPEC §6.2).
pub const KR: f64 = 0.2126;
pub const KG: f64 = 0.7152;
pub const KB: f64 = 0.0722;

/// Gamma-encoded BT.709 R'G'B' (0 to 1) to limited-range 10-bit codes
/// `[Y', Cb, Cr]` as real numbers (SPEC §6.2; the same expression as
/// `notele-tools`' `ycbcr_codes`).
pub fn ycbcr_codes(rgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = rgb;
    let y = KR * r + KG * g + KB * b;
    let cb = (b - y) / (2.0 * (1.0 - KB));
    let cr = (r - y) / (2.0 * (1.0 - KR));
    [64.0 + 876.0 * y, 512.0 + 896.0 * cb, 512.0 + 896.0 * cr]
}

/// `floor(x + 0.5)`: the quantiser both sides use (WGSL `round` is half to
/// even).
#[inline]
fn q(x: f64) -> f64 {
    (x + 0.5).floor()
}

/// Everything the layer build reads.
pub struct LayerInputs<'a> {
    /// The drawn layer (`FieldGraphicsRenderer::draw`).
    pub layer: &'a Layer,
    /// The occlusion matte, one `u16` per pixel (65535 = field, paint);
    /// `None` = no matte, every under-foreground graphic shows in full.
    pub matte: Option<&'a [u16]>,
    /// The video frame the layer is mixed into (texture-through reads it).
    pub frame: &'a FrameView<'a>,
    /// Frame-level gate x fade, 0 to 1.
    pub gain: f32,
}

/// Mean of the video luma over the 15 x 15 window around `(x, y)`, clamped
/// to the frame.
pub fn local_mean(frame: &FrameView<'_>, x: u32, y: u32) -> f64 {
    let (w, h) = (frame.width() as i32, frame.height() as i32);
    let x0 = (x as i32 - TEXTURE_WINDOW_HALF).max(0);
    let x1 = (x as i32 + TEXTURE_WINDOW_HALF).min(w - 1);
    let y0 = (y as i32 - TEXTURE_WINDOW_HALF).max(0);
    let y1 = (y as i32 + TEXTURE_WINDOW_HALF).min(h - 1);
    let mut sum = 0u64;
    for yy in y0..=y1 {
        for xx in x0..=x1 {
            sum += u64::from(frame.luma(xx as usize, yy as usize));
        }
    }
    let n = u64::from((x1 - x0 + 1) as u32) * u64::from((y1 - y0 + 1) as u32);
    sum as f64 / n as f64
}

/// Per-pixel quantities before the chroma filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PixelTerms {
    pub alpha: u32,
    pub py: i32,
    /// `alpha * (Cb_g16 - 512 * 16)`.
    pub pcb: i32,
    /// `alpha * (Cr_g16 - 512 * 16)`.
    pub pcr: i32,
}

/// The per-pixel terms of pixel `(x, y)`; zeros where nothing is drawn.
pub fn pixel_terms(inputs: &LayerInputs<'_>, x: u32, y: u32) -> PixelTerms {
    let w = inputs.layer.raster.width as usize;
    let p = y as usize * w + x as usize;
    let rgba = inputs.layer.rgba[p];
    let a = f64::from(rgba[3]).clamp(0.0, 1.0);
    if a <= 0.0 {
        return PixelTerms::default();
    }
    let aux = inputs.layer.aux[p];
    let tau = (f64::from(aux[0]) / a).clamp(0.0, 1.0);
    let under = (f64::from(aux[1]) / a).clamp(0.0, 1.0);
    let m = inputs
        .matte
        .map_or(1.0, |mt| f64::from(mt[p]) / f64::from(ALPHA_FULL));
    let gain = f64::from(inputs.gain).clamp(0.0, 1.0);
    let alpha = q(a * (under * m + (1.0 - under)) * gain * f64::from(ALPHA_FULL)) as u32;
    if alpha == 0 {
        return PixelTerms::default();
    }
    let rgb = [
        (f64::from(rgba[0]) / a).clamp(0.0, 1.0),
        (f64::from(rgba[1]) / a).clamp(0.0, 1.0),
        (f64::from(rgba[2]) / a).clamp(0.0, 1.0),
    ];
    let [y_fill, cb, cr] = ycbcr_codes(rgb);
    let mut y_g = y_fill;
    if tau > 0.0 {
        let yv = f64::from(inputs.frame.luma(x as usize, y as usize));
        y_g += tau * (yv - local_mean(inputs.frame, x, y));
    }
    let scale = f64::from(FILL_SCALE);
    let y16 = q(y_g.clamp(64.0, 940.0) * scale) as i32;
    let cb16 = q(cb.clamp(64.0, 960.0) * scale) as i32;
    let cr16 = q(cr.clamp(64.0, 960.0) * scale) as i32;
    let a_i = alpha as i32;
    PixelTerms {
        alpha,
        py: a_i * (y16 - 64 * FILL_SCALE),
        pcb: a_i * (cb16 - 512 * FILL_SCALE),
        pcr: a_i * (cr16 - 512 * FILL_SCALE),
    }
}

/// `[1 2 1]` of `(alpha, pcb, pcr)` at chroma site `k` (pixel `2k`) from the
/// per-pixel terms of a row; the tap at `-1` repeats pixel 0, the tap past
/// the end repeats the last pixel. Returns `(ac, pcb, pcr)`, clamped.
pub fn chroma_terms(row: &[PixelTerms], k: usize) -> (u32, i32, i32) {
    let x = 2 * k;
    let at = |i: isize| &row[i.clamp(0, row.len() as isize - 1) as usize];
    let (l, c, r) = (at(x as isize - 1), at(x as isize), at(x as isize + 1));
    let ac = l.alpha + 2 * c.alpha + r.alpha;
    let lim = i64::from(ac) * i64::from(CHROMA_EXCURSION) * i64::from(FILL_SCALE);
    let f = |a: i32, b: i32, d: i32| {
        (i64::from(a) + 2 * i64::from(b) + i64::from(d)).clamp(-lim, lim) as i32
    };
    (ac, f(l.pcb, c.pcb, r.pcb), f(l.pcr, c.pcr, r.pcr))
}

/// Builds the tile layer on the CPU.
pub fn build_reference(inputs: &LayerInputs<'_>) -> Result<TileLayer, LayerError> {
    let raster = inputs.layer.raster;
    let grid = tile_grid(raster)?;
    let (w, h) = (raster.width, raster.height);
    if (inputs.frame.width(), inputs.frame.height()) != (w, h) {
        return Err(LayerError::Shape(format!(
            "frame {}x{} is not the layer's raster {w}x{h}",
            inputs.frame.width(),
            inputs.frame.height()
        )));
    }
    if inputs.layer.rgba.len() != (w * h) as usize || inputs.layer.aux.len() != (w * h) as usize {
        return Err(LayerError::Shape("drawn layer is not raster-sized".into()));
    }
    if inputs.matte.is_some_and(|m| m.len() != (w * h) as usize) {
        return Err(LayerError::Shape("matte is not raster-sized".into()));
    }
    let mut layer = TileLayer::empty(raster)?;
    let mut row = vec![PixelTerms::default(); w as usize];
    for y in 0..h {
        for x in 0..w {
            row[x as usize] = pixel_terms(inputs, x, y);
        }
        let (trow, ty) = (y / TILE_H, y % TILE_H);
        for col in 0..grid.cols {
            let x0 = col * TILE_W;
            let any_alpha = row[x0 as usize..(x0 + TILE_W) as usize]
                .iter()
                .any(|t| t.alpha != 0);
            // The site at the tile's first pixel reads the pixel to its left.
            let spill = x0 > 0 && row[x0 as usize - 1].alpha != 0;
            if !any_alpha && !spill {
                continue;
            }
            let mut tile = layer.tile_mut(col, trow);
            for tx in 0..TILE_W {
                let t = &row[(x0 + tx) as usize];
                if t.alpha != 0 {
                    tile.set_alpha(tx, ty, t.alpha);
                    tile.set_py(tx, ty, t.py);
                }
            }
            for k in 0..TILE_W / 2 {
                let (ac, pcb, pcr) = chroma_terms(&row, (x0 / 2 + k) as usize);
                if ac != 0 {
                    tile.set_chroma(k, ty, ac, pcb, pcr);
                }
            }
        }
    }
    layer.prune();
    Ok(layer)
}
