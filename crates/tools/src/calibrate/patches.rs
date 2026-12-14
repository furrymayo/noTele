//! Stillness reference crops and NCC self-check (SPEC §7.6). No live
//! refresh or pose correction: live use belongs to M3-07.

use super::{bilinear, raster_valid};

/// Minimum mean smaller tensor eigenvalue, codes²/pixel²: an RMS gradient
/// of 5 codes/pixel in both directions. Above the central-difference noise
/// energy of synth's 3-code noise (4.5), rejects flat and aperture patches.
pub const MIN_TEXTURE: f64 = 25.0;
const SEARCH_RADIUS: i32 = 4;

#[derive(Clone, Debug, PartialEq)]
pub struct PatchPick {
    pub u: f64,
    pub v: f64,
    pub size: u32,
    pub texture: f64,
    pub luma: Vec<u16>,
}

/// Score the entire size/2 grid, then deterministic best-first Euclidean
/// suppression at one patch size. Every crop pixel centre must be allowed.
pub fn choose_patches(
    luma: &[u16],
    width: u32,
    height: u32,
    allowed: &dyn Fn(f64, f64) -> bool,
    max: usize,
    size: u32,
) -> Vec<PatchPick> {
    if max == 0 || size < 3 || size > width || size > height || !raster_valid(luma, width, height) {
        return Vec::new();
    }
    let mut candidates = Vec::new();
    for y in (0..=height - size).step_by((size / 2) as usize) {
        for x in (0..=width - size).step_by((size / 2) as usize) {
            if !(0..size)
                .all(|j| (0..size).all(|i| allowed(f64::from(x + i) + 0.5, f64::from(y + j) + 0.5)))
            {
                continue;
            }
            let at = |i: u32, j: u32| f64::from(luma[j as usize * width as usize + i as usize]);
            let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
            for j in y + 1..y + size - 1 {
                for i in x + 1..x + size - 1 {
                    let gx = (at(i + 1, j) - at(i - 1, j)) * 0.5;
                    let gy = (at(i, j + 1) - at(i, j - 1)) * 0.5;
                    xx += gx * gx;
                    xy += gx * gy;
                    yy += gy * gy;
                }
            }
            let score = 0.5 * (xx + yy - (xx - yy).hypot(2.0 * xy)) / f64::from(size - 2).powi(2);
            if score > MIN_TEXTURE {
                candidates.push((score, x, y));
            }
        }
    }
    candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.2.cmp(&b.2)).then(a.1.cmp(&b.1)));
    let mut picks: Vec<PatchPick> = Vec::new();
    for (texture, x, y) in candidates {
        let (u, v) = (
            f64::from(x) + f64::from(size) / 2.0,
            f64::from(y) + f64::from(size) / 2.0,
        );
        if picks
            .iter()
            .any(|p| (p.u - u).hypot(p.v - v) < f64::from(size))
        {
            continue;
        }
        let crop = (y..y + size)
            .flat_map(|j| {
                let start = j as usize * width as usize + x as usize;
                luma[start..start + size as usize].iter().copied()
            })
            .collect();
        picks.push(PatchPick {
            u,
            v,
            size,
            texture,
            luma: crop,
        });
        if picks.len() == max {
            break;
        }
    }
    picks
}

/// Search ±4 pixels with zero-mean normalised cross-correlation; a local
/// paraboloid on the 3×3 peak neighbourhood refines an interior peak.
/// A boundary peak cannot be bracketed and is refused, not reported as a
/// trustworthy displacement (except an exact integer match).
/// Positive displacement means the reference texture moved right/down.
pub fn measure_shift(
    reference: &PatchPick,
    luma: &[u16],
    width: u32,
    height: u32,
) -> Option<(f64, f64, f64)> {
    if !raster_valid(luma, width, height)
        || reference.size < 3
        || (reference.size as usize).checked_mul(reference.size as usize)
            != Some(reference.luma.len())
        || !reference.u.is_finite()
        || !reference.v.is_finite()
    {
        return None;
    }
    let n = reference.luma.len() as f64;
    let mean = reference.luma.iter().map(|&v| f64::from(v)).sum::<f64>() / n;
    let centred: Vec<f64> = reference
        .luma
        .iter()
        .map(|&v| f64::from(v) - mean)
        .collect();
    let energy = centred.iter().map(|v| v * v).sum::<f64>();
    if energy <= f64::EPSILON {
        return None;
    }
    let x0 = reference.u - f64::from(reference.size) / 2.0;
    let y0 = reference.v - f64::from(reference.size) / 2.0;
    let score = |du: f64, dv: f64| -> Option<f64> {
        let (mut sum, mut squares, mut cross) = (0.0, 0.0, 0.0);
        for j in 0..reference.size {
            for i in 0..reference.size {
                let value = bilinear(
                    luma,
                    width,
                    height,
                    x0 + f64::from(i) + 0.5 + du,
                    y0 + f64::from(j) + 0.5 + dv,
                )?;
                sum += value;
                squares += value * value;
                cross += centred[(j * reference.size + i) as usize] * value;
            }
        }
        let variance = squares - sum * sum / n;
        (variance > f64::EPSILON).then(|| (cross / (energy * variance).sqrt()).clamp(-1.0, 1.0))
    };
    let mut best = None;
    for y in -SEARCH_RADIUS..=SEARCH_RADIUS {
        for x in -SEARCH_RADIUS..=SEARCH_RADIUS {
            if let Some(ncc) = score(f64::from(x), f64::from(y))
                && best.is_none_or(|(_, _, b)| ncc > b)
            {
                best = Some((x, y, ncc));
            }
        }
    }
    let (x, y, ncc) = best?;
    // Exact match needs no noisy subpixel fit (also handles ±4 exactly).
    if ncc >= 1.0 - 1e-12 {
        return Some((f64::from(x), f64::from(y), 1.0));
    }
    if x.abs() == SEARCH_RADIUS || y.abs() == SEARCH_RADIUS {
        return None;
    }
    // Fit the local 2D paraboloid, including the mixed derivative: floor
    // texture is not axis-aligned, so independent 1D peaks bias both axes.
    let (x, y) = (f64::from(x), f64::from(y));
    let (left, right) = (score(x - 1.0, y)?, score(x + 1.0, y)?);
    let (up, down) = (score(x, y - 1.0)?, score(x, y + 1.0)?);
    let (gx, gy) = ((right - left) * 0.5, (down - up) * 0.5);
    let (xx, yy) = (left - 2.0 * ncc + right, up - 2.0 * ncc + down);
    let xy = (score(x + 1.0, y + 1.0)? - score(x + 1.0, y - 1.0)? - score(x - 1.0, y + 1.0)?
        + score(x - 1.0, y - 1.0)?)
        * 0.25;
    let det = xx * yy - xy * xy;
    if xx >= 0.0 || yy >= 0.0 || det <= 1e-12 {
        return None;
    }
    let du = x + ((xy * gy - yy * gx) / det).clamp(-0.5, 0.5);
    let dv = y + ((xy * gx - xx * gy) / det).clamp(-0.5, 0.5);
    Some((du, dv, score(du, dv)?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use notele_core::conformance::SplitMix64;

    fn texture(w: u32, h: u32) -> Vec<u16> {
        let mut rng = SplitMix64::new(71);
        let raw: Vec<f64> = (0..w * h).map(|_| rng.range(100.0, 900.0)).collect();
        // Band-limit deterministic noise, like optically filtered floor texture.
        (0..h)
            .flat_map(|y| {
                let raw = &raw;
                (0..w).map(move |x| {
                    let mut sum = 0.0;
                    let mut weight = 0.0;
                    for dy in -2i32..=2 {
                        for dx in -2i32..=2 {
                            let xx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                            let yy = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                            let a = f64::from((3 - dx.abs()) * (3 - dy.abs()));
                            sum += a * raw[yy * w as usize + xx];
                            weight += a;
                        }
                    }
                    (sum / weight).round() as u16
                })
            })
            .collect()
    }

    #[test]
    fn bilinear_shift_is_measured_within_a_tenth_on_every_selected_patch() {
        let (w, h) = (128, 96);
        let img = texture(w, h);
        let (du, dv) = (0.3, -0.2);
        let shifted: Vec<u16> = (0..h)
            .flat_map(|y| {
                let img = &img;
                (0..w).map(move |x| {
                    bilinear(
                        img,
                        w,
                        h,
                        (f64::from(x) + 0.5 - du).clamp(0.5, f64::from(w) - 0.5),
                        (f64::from(y) + 0.5 - dv).clamp(0.5, f64::from(h) - 0.5),
                    )
                    .unwrap()
                    .round() as u16
                })
            })
            .collect();
        let picks = choose_patches(
            &img,
            w,
            h,
            &|u, v| u > 6.0 && v > 6.0 && u < 122.0 && v < 90.0,
            64,
            16,
        );
        assert!(picks.len() >= 12);
        let mut worst: f64 = 0.0;
        for p in &picks {
            let (x, y, ncc) = measure_shift(p, &shifted, w, h).unwrap();
            worst = worst.max((x - du).abs()).max((y - dv).abs());
            assert!(
                (x - du).abs() < 0.1 && (y - dv).abs() < 0.1,
                "({},{}): {x},{y}, ncc {ncc}",
                p.u,
                p.v
            );
            assert!(ncc > 0.95);
            assert_eq!(measure_shift(p, &img, w, h), Some((0.0, 0.0, 1.0)));
        }
        println!(
            "stillness: {} patches, worst axis error {worst:.6} px",
            picks.len()
        );
    }

    #[test]
    fn flat_and_one_dimensional_texture_are_not_selected() {
        assert!(choose_patches(&vec![512; 64 * 64], 64, 64, &|_, _| true, 64, 16).is_empty());
        let ramp: Vec<u16> = (0..64 * 64).map(|i| (i % 64 * 10) as u16).collect();
        assert!(choose_patches(&ramp, 64, 64, &|_, _| true, 64, 16).is_empty());
    }

    #[test]
    fn every_crop_pixel_is_allowed_and_nms_is_one_patch_size() {
        let img = texture(96, 96);
        let allowed = |u: f64, v: f64| !(30.0..60.0).contains(&u) && !(40.0..44.0).contains(&v);
        let picks = choose_patches(&img, 96, 96, &allowed, 8, 12);
        assert!(!picks.is_empty());
        assert!(picks.len() <= 8);
        for (i, p) in picks.iter().enumerate() {
            assert_eq!(p.luma.len(), 144);
            assert!(p.texture > MIN_TEXTURE);
            for y in 0..p.size {
                for x in 0..p.size {
                    assert!(allowed(
                        p.u - f64::from(p.size) / 2.0 + f64::from(x) + 0.5,
                        p.v - f64::from(p.size) / 2.0 + f64::from(y) + 0.5
                    ));
                }
            }
            for q in &picks[i + 1..] {
                assert!((p.u - q.u).hypot(p.v - q.v) >= 12.0);
                assert!(p.texture >= q.texture);
            }
        }
        assert_eq!(picks, choose_patches(&img, 96, 96, &allowed, 8, 12));
    }

    #[test]
    fn malformed_rasters_crops_and_empty_limits_are_safe() {
        assert!(choose_patches(&[], 0, 0, &|_, _| true, 64, 16).is_empty());
        assert!(choose_patches(&[0; 4], 3, 3, &|_, _| true, 64, 3).is_empty());
        assert!(choose_patches(&[0; 4], 2, 2, &|_, _| true, 64, 0).is_empty());
        assert!(choose_patches(&texture(32, 32), 32, 32, &|_, _| true, 0, 8).is_empty());
        let p = PatchPick {
            u: 8.0,
            v: 8.0,
            size: 16,
            texture: 0.0,
            luma: vec![512; 256],
        };
        assert!(measure_shift(&p, &vec![512; 32 * 32], 32, 32).is_none());
        assert!(measure_shift(&p, &[], 32, 32).is_none());
    }
}
