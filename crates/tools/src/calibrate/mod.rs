#![allow(dead_code)]
// Removed when calibrate venue is wired (M2-03 integration).
//! Offline calibration evidence helpers (SPEC §7.6, §8.3).

pub mod contrast;
pub mod observe;
pub mod patches;

fn raster_valid(luma: &[u16], width: u32, height: u32) -> bool {
    width > 0 && height > 0 && (width as usize).checked_mul(height as usize) == Some(luma.len())
}

/// Bilinear luma at SPEC §4.4 pixel centres. The half-pixel rim inside
/// the raster extends the nearest sample; positions outside are invalid.
fn bilinear(luma: &[u16], width: u32, height: u32, u: f64, v: f64) -> Option<f64> {
    if !raster_valid(luma, width, height)
        || !u.is_finite()
        || !v.is_finite()
        || u < 0.0
        || v < 0.0
        || u >= f64::from(width)
        || v >= f64::from(height)
    {
        return None;
    }
    let x = (u - 0.5).clamp(0.0, f64::from(width - 1));
    let y = (v - 0.5).clamp(0.0, f64::from(height - 1));
    let (i, j) = (x.floor() as usize, y.floor() as usize);
    let (ii, jj) = (
        (i + 1).min(width as usize - 1),
        (j + 1).min(height as usize - 1),
    );
    let (a, b) = (x - i as f64, y - j as f64);
    let at = |i, j| f64::from(luma[j * width as usize + i]);
    Some(
        (1.0 - b) * ((1.0 - a) * at(i, j) + a * at(ii, j))
            + b * ((1.0 - a) * at(i, jj) + a * at(ii, jj)),
    )
}
