//! Contact-sheet tiles for the matte tools (D-027 items 9 and 10): 480 px
//! wide tiles, one row per sampled frame, written as binary PPM (the card
//! converts the sheet to PNG with `ffmpeg` and commits only the PNG).
//!
//! Columns: the picture; the keyer matte (white paintable, black
//! foreground, grey unsure); a magenta test stripe composited under the
//! matte (alpha = 0.8 x key x stripe coverage, over the picture's R'G'B':
//! a preview, not the SPEC §11.3 mix); and, when truth exists, the error
//! map (red = occluder painted `m k`, blue = field hole `(1 - m)(1 - k)`,
//! else the dimmed picture).

use crate::matte::footprint::Footprint;
use crate::synth::colour::{Planar, display_rgb};
use std::io::Write;
use std::path::Path;

pub const TILE_W: usize = 480;
pub const TILE_H: usize = 270;

const MAGENTA: [f64; 3] = [1.0, 0.0, 0.85];
const PAINTED_RGB: [f64; 3] = [1.0, 0.08, 0.08];
const HOLE_RGB: [f64; 3] = [0.1, 0.35, 1.0];
/// Picture gain under the error map where there is no error.
const DIM: f64 = 0.35;
/// Stripe alpha gain of the preview.
pub const STRIPE_GAIN: f64 = 0.8;

/// One finished tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub rgb: Vec<[u8; 3]>,
}

fn to_u8(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

/// Box-filters a `w x h` picture given by `at(x, y)` (R'G'B' 0..=1) to a
/// tile: tile pixel `(tx, ty)` averages the source box
/// `[tx w / W, (tx + 1) w / W) x [ty h / H, (ty + 1) h / H)` (at least one
/// source pixel).
pub fn downscale(w: usize, h: usize, at: &dyn Fn(usize, usize) -> [f64; 3]) -> Tile {
    let mut rgb = vec![[0u8; 3]; TILE_W * TILE_H];
    if w == 0 || h == 0 {
        return Tile { rgb };
    }
    for ty in 0..TILE_H {
        let y0 = ty * h / TILE_H;
        let y1 = ((ty + 1) * h / TILE_H).max(y0 + 1).min(h);
        for tx in 0..TILE_W {
            let x0 = tx * w / TILE_W;
            let x1 = ((tx + 1) * w / TILE_W).max(x0 + 1).min(w);
            let mut acc = [0.0; 3];
            let mut n = 0.0;
            for y in y0..y1 {
                for x in x0..x1 {
                    let c = at(x, y);
                    for k in 0..3 {
                        acc[k] += c[k];
                    }
                    n += 1.0;
                }
            }
            rgb[ty * TILE_W + tx] = [to_u8(acc[0] / n), to_u8(acc[1] / n), to_u8(acc[2] / n)];
        }
    }
    Tile { rgb }
}

/// The picture's R'G'B' at a pixel (display conversion).
pub fn picture_rgb(p: &Planar, x: usize, y: usize) -> [f64; 3] {
    let w = p.width as usize;
    let cw = w / 2;
    display_rgb(
        f64::from(p.y[y * w + x]),
        f64::from(p.cb[y * cw + x / 2]),
        f64::from(p.cr[y * cw + x / 2]),
    )
}

pub fn picture_tile(p: &Planar) -> Tile {
    downscale(p.width as usize, p.height as usize, &|x, y| {
        picture_rgb(p, x, y)
    })
}

/// The matte as grey: white paintable, black foreground, grey unsure.
pub fn matte_tile(matte: &[u16], w: usize, h: usize) -> Tile {
    downscale(w, h, &|x, y| {
        let k = f64::from(matte[y * w + x]) / 65535.0;
        [k, k, k]
    })
}

/// The magenta test stripe under the matte: alpha = 0.8 x key x stripe
/// coverage over the picture.
pub fn stripe_tile(p: &Planar, matte: &[u16], stripe: &[f32]) -> Tile {
    let w = p.width as usize;
    downscale(w, p.height as usize, &|x, y| {
        let i = y * w + x;
        let a = STRIPE_GAIN * f64::from(matte[i]) / 65535.0 * f64::from(stripe[i]);
        let c = picture_rgb(p, x, y);
        [
            c[0] * (1.0 - a) + MAGENTA[0] * a,
            c[1] * (1.0 - a) + MAGENTA[1] * a,
            c[2] * (1.0 - a) + MAGENTA[2] * a,
        ]
    })
}

/// The error map against the truth matte `truth` (occluder weight, 16-bit)
/// inside the footprint; outside it only the dimmed picture.
pub fn error_tile(p: &Planar, matte: &[u16], truth: &[u16], footprint: &[u8]) -> Tile {
    let w = p.width as usize;
    downscale(w, p.height as usize, &|x, y| {
        let i = y * w + x;
        let inside = footprint.get(i).copied().unwrap_or(0) != 0;
        let m = f64::from(truth[i]) / 65535.0;
        let k = f64::from(matte[i]) / 65535.0;
        let painted = if inside { m * k } else { 0.0 };
        let hole = if inside { (1.0 - m) * (1.0 - k) } else { 0.0 };
        let base = 1.0 - painted - hole;
        let c = picture_rgb(p, x, y);
        [
            DIM * c[0] * base + PAINTED_RGB[0] * painted + HOLE_RGB[0] * hole,
            DIM * c[1] * base + PAINTED_RGB[1] * painted + HOLE_RGB[1] * hole,
            DIM * c[2] * base + PAINTED_RGB[2] * painted + HOLE_RGB[2] * hole,
        ]
    })
}

/// Stripe coverage from a footprint: a field stripe across the field at
/// `x0_m`, `half_width_m` to each side, 1 inside, 0 elsewhere (hard edge:
/// a preview).
pub fn field_stripe(fp: &Footprint, x0_m: f64, half_width_m: f64) -> Vec<f32> {
    fp.field_xy
        .iter()
        .zip(&fp.mask)
        .map(|(xy, m)| {
            let x = f64::from(xy[0]);
            u8::from(*m != 0 && x.is_finite() && (x - x0_m).abs() <= half_width_m) as f32
        })
        .collect()
}

/// The field `x` of the pixel nearest the picture centre that is inside the
/// footprint, or the mean footprint `x` when the centre is outside it.
pub fn stripe_position(fp: &Footprint) -> Option<f64> {
    let (w, h) = (fp.width as usize, fp.height as usize);
    let centre = (h / 2) * w + w / 2;
    if fp.mask.get(centre).copied().unwrap_or(0) != 0 {
        let x = fp.field_xy[centre][0];
        if x.is_finite() {
            return Some(f64::from(x));
        }
    }
    let mut sum = 0.0;
    let mut n = 0.0;
    for (xy, m) in fp.field_xy.iter().zip(&fp.mask) {
        if *m != 0 && xy[0].is_finite() {
            sum += f64::from(xy[0]);
            n += 1.0;
        }
    }
    (n > 0.0).then(|| sum / n)
}

/// Stripe coverage without a camera (real footage before a solve): a
/// horizontal image band one tenth of the height, centred at 70 % of the
/// height.
pub fn image_band(w: usize, h: usize) -> Vec<f32> {
    let (y0, y1) = (h * 65 / 100, h * 75 / 100);
    (0..w * h)
        .map(|i| u8::from((y0..y1).contains(&(i / w))) as f32)
        .collect()
}

/// Writes rows of tiles as a binary PPM; a missing tile is black.
pub fn write_ppm(path: &Path, rows: &[Vec<Tile>], cols: usize) -> std::io::Result<()> {
    let w = TILE_W * cols;
    let h = TILE_H * rows.len();
    let mut out = Vec::with_capacity(w * h * 3 + 32);
    out.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
    for (r, row) in rows.iter().enumerate() {
        for y in 0..TILE_H {
            for c in 0..cols {
                match row.get(c) {
                    Some(t) => {
                        for px in &t.rgb[y * TILE_W..(y + 1) * TILE_W] {
                            out.extend_from_slice(px);
                        }
                    }
                    None => out.extend(std::iter::repeat_n(0u8, TILE_W * 3)),
                }
            }
        }
        debug_assert!(r < rows.len());
    }
    let mut f = std::fs::File::create(path)?;
    f.write_all(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_and_ppm() {
        let (w, h) = (960u32, 540u32);
        let n = (w * h) as usize;
        let p = Planar {
            width: w,
            height: h,
            y: vec![500; n],
            cb: vec![512; n / 2],
            cr: vec![512; n / 2],
        };
        let matte: Vec<u16> = (0..n).map(|i| if i % 2 == 0 { 65535 } else { 0 }).collect();
        let pic = picture_tile(&p);
        assert_eq!(pic.rgb.len(), TILE_W * TILE_H);
        let grey = to_u8((500.0 - 64.0) / 876.0);
        assert_eq!(pic.rgb[0], [grey; 3]);
        let mt = matte_tile(&matte, w as usize, h as usize);
        // Every 2 x 2 box averages to half.
        assert_eq!(mt.rgb[1000], [128; 3]);
        let stripe = image_band(w as usize, h as usize);
        let st = stripe_tile(&p, &matte, &stripe);
        assert_eq!(st.rgb[0], pic.rgb[0]);
        let in_band = TILE_H * 70 / 100 * TILE_W + 10;
        assert_ne!(st.rgb[in_band], pic.rgb[in_band]);
        let truth: Vec<u16> = (0..n).map(|i| if i < n / 2 { 65535 } else { 0 }).collect();
        let fp_all = vec![1u8; n];
        let et = error_tile(&p, &matte, &truth, &fp_all);
        // Top half: occluder half painted -> reddish; bottom: field with
        // half holes -> bluish.
        let top = et.rgb[TILE_W * 10 + 10];
        let bottom = et.rgb[TILE_W * 260 + 10];
        assert!(top[0] > top[2], "{top:?}");
        assert!(bottom[2] > bottom[0], "{bottom:?}");
        // Outside the footprint there is no error colour, only the dimmed picture.
        let none = error_tile(&p, &matte, &truth, &vec![0u8; n]);
        let o = none.rgb[TILE_W * 10 + 10];
        assert!(
            o[0] == o[1] && o[1] == o[2] && o[0] < pic.rgb[0][0],
            "{o:?}"
        );
        let dir = std::env::temp_dir().join(format!("notele-matte-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("s.ppm");
        write_ppm(&path, &[vec![pic.clone(), mt], vec![pic]], 3).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let header = format!("P6\n{} {}\n255\n", 3 * TILE_W, 2 * TILE_H);
        assert!(bytes.starts_with(header.as_bytes()));
        assert_eq!(bytes.len(), header.len() + 3 * TILE_W * 2 * TILE_H * 3);
        // The missing third tile of row 0 is black.
        let off = header.len() + 2 * TILE_W * 3;
        assert_eq!(&bytes[off..off + 3], &[0, 0, 0]);
        let _ = std::fs::remove_dir_all(&dir);
        // A small picture upscales by nearest box.
        let small = Planar {
            width: 8,
            height: 4,
            y: vec![200; 32],
            cb: vec![600; 16],
            cr: vec![400; 16],
        };
        let t = picture_tile(&small);
        assert_eq!(t.rgb.len(), TILE_W * TILE_H);
        assert_eq!(t.rgb[0], t.rgb[TILE_W * TILE_H - 1]);
    }
}
