//! The contact sheet (card M1-04, D10): a 2 x 3 grid of evenly spaced
//! frames, each box-filtered to 480 x 270 and converted to R'G'B' for
//! display, with a ground-truth overlay drawn from the truth, not from the
//! pixels: projected centre lines of every stripe and arc marking (cyan), outlines
//! of glyph boxes and dressing regions (yellow), and the matte tinted at
//! 50 % (magenta). Written as a binary PPM; the card converts it to PNG
//! with `ffmpeg` and commits only the PNG.

use super::colour::{Planar, display_rgb};
use super::raster::Scene;
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{MarkingGeometry, Surface};
use notele_core::geometry::SurfacePoint;
use std::io::Write;
use std::path::Path;

pub const TILE_W: usize = 480;
pub const TILE_H: usize = 270;
pub const COLS: usize = 3;
pub const ROWS: usize = 2;
pub const TILES: usize = COLS * ROWS;

const STRIPE_RGB: [u8; 3] = [0, 255, 255];
/// Spacing of the samples along an arc's centre line on the overlay, pixels
/// of the full raster.
const ARC_STEP_PX: f64 = 2.0;
const OUTLINE_RGB: [u8; 3] = [255, 230, 0];
const MATTE_RGB: [u8; 3] = [255, 0, 200];

/// The six frame indices shown for a clip of `frames` frames.
pub fn select_frames(frames: u32) -> Vec<u32> {
    (0..TILES)
        .map(|k| {
            let f = ((k as f64 + 0.5) * f64::from(frames) / TILES as f64).floor();
            (f as u32).min(frames.saturating_sub(1))
        })
        .collect()
}

/// One finished tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub rgb: Vec<[u8; 3]>,
}

fn to_u8(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn put(tile: &mut [[u8; 3]], x: i64, y: i64, c: [u8; 3]) {
    if x >= 0 && y >= 0 && (x as usize) < TILE_W && (y as usize) < TILE_H {
        tile[y as usize * TILE_W + x as usize] = c;
    }
}

fn line(tile: &mut [[u8; 3]], a: (f64, f64), b: (f64, f64), c: [u8; 3]) {
    let n = ((b.0 - a.0).abs().max((b.1 - a.1).abs()).ceil() as usize).max(1);
    for k in 0..=n {
        let t = k as f64 / n as f64;
        put(
            tile,
            (a.0 + t * (b.0 - a.0)).floor() as i64,
            (a.1 + t * (b.1 - a.1)).floor() as i64,
            c,
        );
    }
}

/// Builds a tile from a full-raster frame and its matte, with the overlay
/// from the scene and the frame's camera.
pub fn make_tile(planar: &Planar, matte: &[f64], scene: &Scene<'_>, cam: &CameraModel) -> Tile {
    let w = planar.width as usize;
    let h = planar.height as usize;
    let sx = w / TILE_W;
    let sy = h / TILE_H;
    let mut tile = vec![[0u8; 3]; TILE_W * TILE_H];
    let inv = 1.0 / (sx * sy) as f64;
    for ty in 0..TILE_H {
        for tx in 0..TILE_W {
            let mut acc = [0.0; 3];
            let mut m = 0.0;
            for dy in 0..sy {
                for dx in 0..sx {
                    let x = tx * sx + dx;
                    let y = ty * sy + dy;
                    let yv = f64::from(planar.y[y * w + x]);
                    let cb = f64::from(planar.cb[y * (w / 2) + x / 2]);
                    let cr = f64::from(planar.cr[y * (w / 2) + x / 2]);
                    let rgb = display_rgb(yv, cb, cr);
                    acc[0] += rgb[0];
                    acc[1] += rgb[1];
                    acc[2] += rgb[2];
                    m += matte.get(y * w + x).copied().unwrap_or(0.0);
                }
            }
            let m = m * inv * 0.5;
            let px = [
                to_u8(acc[0] * inv * (1.0 - m) + f64::from(MATTE_RGB[0]) / 255.0 * m),
                to_u8(acc[1] * inv * (1.0 - m) + f64::from(MATTE_RGB[1]) / 255.0 * m),
                to_u8(acc[2] * inv * (1.0 - m) + f64::from(MATTE_RGB[2]) / 255.0 * m),
            ];
            tile[ty * TILE_W + tx] = px;
        }
    }
    let scale = (1.0 / sx as f64, 1.0 / sy as f64);
    let surface = &scene.spec.surface;
    let project = |p: SurfacePoint| {
        cam.project(surface.point(p))
            .map(|q| (q.u * scale.0, q.v * scale.1))
    };
    let draw_poly = |tile: &mut [[u8; 3]], pts: &[SurfacePoint], closed: bool, c: [u8; 3]| {
        let n = pts.len();
        let edges = if closed { n } else { n.saturating_sub(1) };
        for i in 0..edges {
            // Subdivide each edge so curvature (distortion, perspective) shows.
            let a = pts[i];
            let b = pts[(i + 1) % n];
            let steps = 16;
            let mut prev: Option<(f64, f64)> = None;
            for s in 0..=steps {
                let t = f64::from(s) / f64::from(steps);
                let p = SurfacePoint::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y));
                let q = project(p);
                if let (Some(p0), Some(p1)) = (prev, q) {
                    line(tile, p0, p1, c);
                }
                prev = q;
            }
        }
    };
    // An arc's centre line, sampled about every ARC_STEP_PX of the full
    // raster along its image (card M2-08).
    let draw_arc = |tile: &mut [[u8; 3]], band: &notele_core::field::ArcBand, c: [u8; 3]| {
        const COARSE: usize = 128;
        let image_point = |theta: f64| cam.project(surface.point(band.centre_point(theta)));
        let mut len = 0.0;
        let mut prev = image_point(band.start_rad);
        for s in 1..=COARSE {
            let p = image_point(band.start_rad + band.sweep_rad * s as f64 / COARSE as f64);
            if let (Some(p0), Some(p1)) = (prev, p) {
                len += p0.distance(p1);
            }
            prev = p;
        }
        let n = ((len / ARC_STEP_PX).ceil() as usize).clamp(COARSE, 1 << 16);
        let mut prev: Option<(f64, f64)> = None;
        for s in 0..=n {
            let theta = band.start_rad + band.sweep_rad * s as f64 / n as f64;
            let q = project(band.centre_point(theta));
            if let (Some(p0), Some(p1)) = (prev, q) {
                line(tile, p0, p1, c);
            }
            prev = q;
        }
    };
    for m in &scene.field.markings {
        match &m.geometry {
            MarkingGeometry::Stripe { a, b, .. } => {
                draw_poly(&mut tile, &[*a, *b], false, STRIPE_RGB)
            }
            MarkingGeometry::Polygon { vertices } => {
                draw_poly(&mut tile, vertices, true, OUTLINE_RGB)
            }
            MarkingGeometry::Arc { .. } => {
                if let Some(Ok(band)) = m.geometry.arc_band() {
                    draw_arc(&mut tile, &band, STRIPE_RGB);
                }
            }
        }
    }
    for p in scene
        .paints
        .iter()
        .filter(|p| p.source == super::coverage::PaintSource::Dressing)
    {
        for part in &p.parts {
            let pts: Vec<SurfacePoint> = part
                .vertices
                .iter()
                .map(|v| SurfacePoint::new(v.x, v.y))
                .collect();
            draw_poly(&mut tile, &pts, true, OUTLINE_RGB);
        }
    }
    Tile { rgb: tile }
}

/// Writes the grid as a binary PPM (`P6`), 1440 x 540; missing tiles are
/// black.
pub fn write_ppm(path: &Path, tiles: &[Option<Tile>]) -> std::io::Result<()> {
    let w = TILE_W * COLS;
    let h = TILE_H * ROWS;
    let mut out = Vec::with_capacity(w * h * 3 + 32);
    out.extend_from_slice(format!("P6\n{w} {h}\n255\n").as_bytes());
    for y in 0..h {
        for x in 0..w {
            let (tc, tr) = (x / TILE_W, y / TILE_H);
            let px = tiles
                .get(tr * COLS + tc)
                .and_then(|t| t.as_ref())
                .map_or([0, 0, 0], |t| t.rgb[(y % TILE_H) * TILE_W + (x % TILE_W)]);
            out.extend_from_slice(&px);
        }
    }
    let mut f = std::fs::File::create(path)?;
    f.write_all(&out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_selection_is_even_and_in_range() {
        assert_eq!(select_frames(120), vec![10, 30, 50, 70, 90, 110]);
        assert_eq!(select_frames(6), vec![0, 1, 2, 3, 4, 5]);
        assert_eq!(select_frames(1), vec![0; 6]);
        assert!(select_frames(0).iter().all(|&f| f == 0));
    }

    #[test]
    fn ppm_header_and_size() {
        let dir = std::env::temp_dir().join(format!("notele-synth-sheet-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("s.ppm");
        let tile = Tile {
            rgb: vec![[1, 2, 3]; TILE_W * TILE_H],
        };
        write_ppm(&p, &[Some(tile), None]).unwrap();
        let bytes = std::fs::read(&p).unwrap();
        let header = b"P6\n1440 540\n255\n";
        assert_eq!(&bytes[..header.len()], header);
        assert_eq!(bytes.len(), header.len() + 1440 * 540 * 3);
        assert_eq!(&bytes[header.len()..header.len() + 3], &[1, 2, 3]);
        // The second tile is black.
        let off = header.len() + (TILE_W * 3);
        assert_eq!(&bytes[off..off + 3], &[0, 0, 0]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
