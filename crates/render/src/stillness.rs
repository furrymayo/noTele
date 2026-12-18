//! Stillness check for a fixed pose (SPEC §7.6, card M3-07).
//!
//! The image displacement of the floor between the calibrated view and the
//! frame being aired, measured at up to 64 textured floor patches chosen at
//! calibration (`calibrate venue` picks them with [`choose_patches`] and
//! stores the reference crops in the venue file). Each patch is used only on
//! frames where the matte keys all of it paintable. Its displacement is the
//! zero-mean normalised cross-correlation peak against the reference crop,
//! refined to about 0.1 px; the frame's value is the median over usable
//! patches. A usable patch whose reference is not found (no bracketed peak
//! within the search window, or a peak below [`MIN_MATCH_NCC`]) counts as
//! infinitely displaced: a camera that moved too far to measure reads as
//! moved, never as "no reading".
//!
//! It is a gate input only (`notele_core::gate::StillnessReading`): it never
//! moves the pose, and the reference crops are never updated from live
//! frames (SPEC §18).

use notele_core::gate::{STILL_MIN_PATCHES, StillnessReading};
use notele_core::venue::file::StillnessPatch;

/// Minimum mean smaller tensor eigenvalue, codes²/pixel²: an RMS gradient
/// of 5 codes/pixel in both directions. Above the central-difference noise
/// energy of synth's 3-code noise (4.5), rejects flat and aperture patches.
pub const MIN_TEXTURE: f64 = 25.0;

/// Search window, pixels each way. A displacement beyond it is not found
/// and so reads as infinite (a cut), which is the safe side.
pub const SEARCH_RADIUS: i32 = 4;

/// Below this correlation the best match is not the reference texture
/// (another texture, a scaled view after a zoom or extender change).
pub const MIN_MATCH_NCC: f64 = 0.5;

/// The matte value at or above which a pixel is paintable (16-bit matte,
/// SPEC §10: 65535 is field, 0 is something in front of it).
pub const PAINTABLE_MIN: u16 = 32768;

/// A reference crop: centre `(u, v)` in pixels (SPEC §4.4), even `size`,
/// row-major 10-bit luma.
#[derive(Clone, Debug, PartialEq)]
pub struct PatchPick {
    pub u: f64,
    pub v: f64,
    pub size: u32,
    pub texture: f64,
    pub luma: Vec<u16>,
}

/// A 16-bit matte of the frame being aired, the interface any keyer (the
/// M2-04 colour keyer, the M2-15 hardwood keyer, or suite truth for
/// evaluation) plugs into.
#[derive(Clone, Copy, Debug)]
pub struct MatteView<'a> {
    pub data: &'a [u16],
    pub width: u32,
    pub height: u32,
}

impl MatteView<'_> {
    /// Whether the pixel containing `(u, v)` is keyed paintable. Outside the
    /// raster, or with a malformed matte: not paintable.
    pub fn paintable(&self, u: f64, v: f64) -> bool {
        if !raster_valid(self.data, self.width, self.height)
            || !(u >= 0.0 && v >= 0.0 && u < f64::from(self.width) && v < f64::from(self.height))
        {
            return false;
        }
        self.data[v as usize * self.width as usize + u as usize] >= PAINTABLE_MIN
    }
}

pub fn raster_valid<T>(luma: &[T], width: u32, height: u32) -> bool {
    width > 0 && height > 0 && (width as usize).checked_mul(height as usize) == Some(luma.len())
}

/// Bilinear luma at SPEC §4.4 pixel centres. The half-pixel rim inside
/// the raster extends the nearest sample; positions outside are invalid.
pub fn bilinear(luma: &[u16], width: u32, height: u32, u: f64, v: f64) -> Option<f64> {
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

/// Search ±[`SEARCH_RADIUS`] pixels with zero-mean normalised
/// cross-correlation; a local paraboloid on the 3×3 peak neighbourhood
/// refines an interior peak. A boundary peak cannot be bracketed and is
/// refused, not reported as a trustworthy displacement (except an exact
/// integer match). Positive displacement means the reference texture moved
/// right/down. Returns `(du, dv, ncc)`.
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
    let size = reference.size;
    let x0 = reference.u - f64::from(size) / 2.0;
    let y0 = reference.v - f64::from(size) / 2.0;
    let finish = |sum: f64, squares: f64, cross: f64| {
        let variance = squares - sum * sum / n;
        (variance > f64::EPSILON).then(|| (cross / (energy * variance).sqrt()).clamp(-1.0, 1.0))
    };
    // Whole-pixel offsets of a crop on whole-pixel corners read the samples
    // directly (the same values bilinear returns at pixel centres).
    let whole = x0 == x0.floor() && y0 == y0.floor();
    let score_whole = |dx: i32, dy: i32| -> Option<f64> {
        let (bx, by) = (x0 as i64 + i64::from(dx), y0 as i64 + i64::from(dy));
        if bx < 0
            || by < 0
            || bx + i64::from(size) > i64::from(width)
            || by + i64::from(size) > i64::from(height)
        {
            return None;
        }
        let (mut sum, mut squares, mut cross) = (0.0, 0.0, 0.0);
        for j in 0..size as usize {
            let row = (by as usize + j) * width as usize + bx as usize;
            let line = &luma[row..row + size as usize];
            let c = &centred[j * size as usize..(j + 1) * size as usize];
            for (&value, &r) in line.iter().zip(c) {
                let value = f64::from(value);
                sum += value;
                squares += value * value;
                cross += r * value;
            }
        }
        finish(sum, squares, cross)
    };
    let score = |du: f64, dv: f64| -> Option<f64> {
        if whole && du == du.floor() && dv == dv.floor() {
            return score_whole(du as i32, dv as i32);
        }
        let (mut sum, mut squares, mut cross) = (0.0, 0.0, 0.0);
        for j in 0..size {
            for i in 0..size {
                let value = bilinear(
                    luma,
                    width,
                    height,
                    x0 + f64::from(i) + 0.5 + du,
                    y0 + f64::from(j) + 0.5 + dv,
                )?;
                sum += value;
                squares += value * value;
                cross += centred[(j * size + i) as usize] * value;
            }
        }
        finish(sum, squares, cross)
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

/// One patch on one frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PatchResult {
    /// Not keyed paintable everywhere on this frame: not used.
    Occluded,
    /// Used; displacement in pixels (infinite when not found).
    Displaced(f64),
}

/// The stillness check of one fixed pose: its reference crops.
#[derive(Clone, Debug, PartialEq)]
pub struct StillnessCheck {
    patches: Vec<PatchPick>,
}

impl StillnessCheck {
    pub fn new(patches: Vec<PatchPick>) -> StillnessCheck {
        StillnessCheck { patches }
    }

    /// Decodes the venue file's reference crops (three lowercase hex digits
    /// per 10-bit sample, validated when the file was parsed).
    pub fn from_venue(patches: &[StillnessPatch]) -> Result<StillnessCheck, String> {
        let mut out = Vec::with_capacity(patches.len());
        for (k, p) in patches.iter().enumerate() {
            let luma: Option<Vec<u16>> = p
                .luma
                .as_bytes()
                .chunks(3)
                .map(|c| {
                    std::str::from_utf8(c)
                        .ok()
                        .and_then(|s| u16::from_str_radix(s, 16).ok())
                })
                .collect();
            let luma = luma.ok_or_else(|| format!("stillness patch {k}: bad luma"))?;
            if luma.len() != (p.size_px as usize).pow(2) {
                return Err(format!("stillness patch {k}: luma length"));
            }
            out.push(PatchPick {
                u: p.u,
                v: p.v,
                size: p.size_px,
                texture: p.texture,
                luma,
            });
        }
        Ok(StillnessCheck { patches: out })
    }

    pub fn patches(&self) -> &[PatchPick] {
        &self.patches
    }

    /// Each patch's result on one frame.
    pub fn measure_patches(
        &self,
        luma: &[u16],
        width: u32,
        height: u32,
        matte: &MatteView<'_>,
    ) -> Vec<PatchResult> {
        self.patches
            .iter()
            .map(|p| {
                let half = f64::from(p.size) / 2.0;
                let clear = (0..p.size).all(|j| {
                    (0..p.size).all(|i| {
                        matte.paintable(
                            p.u - half + f64::from(i) + 0.5,
                            p.v - half + f64::from(j) + 0.5,
                        )
                    })
                });
                if !clear {
                    return PatchResult::Occluded;
                }
                match measure_shift(p, luma, width, height) {
                    Some((du, dv, ncc)) if ncc >= MIN_MATCH_NCC => {
                        PatchResult::Displaced(du.hypot(dv))
                    }
                    _ => PatchResult::Displaced(f64::INFINITY),
                }
            })
            .collect()
    }

    /// The frame's reading: the median displacement over usable patches,
    /// `None` with fewer than `STILL_MIN_PATCHES` usable.
    pub fn measure(
        &self,
        luma: &[u16],
        width: u32,
        height: u32,
        matte: &MatteView<'_>,
    ) -> StillnessReading {
        reading(&self.measure_patches(luma, width, height, matte))
    }
}

/// Median over usable patches (upper median for an even count: never the
/// optimistic one).
pub fn reading(results: &[PatchResult]) -> StillnessReading {
    let mut d: Vec<f64> = results
        .iter()
        .filter_map(|r| match r {
            PatchResult::Displaced(x) => Some(*x),
            PatchResult::Occluded => None,
        })
        .collect();
    let usable = d.len() as u32;
    if usable < STILL_MIN_PATCHES {
        return StillnessReading {
            displacement_px: None,
            usable_patches: usable,
        };
    }
    d.sort_by(f64::total_cmp);
    StillnessReading {
        displacement_px: Some(d[d.len() / 2]),
        usable_patches: usable,
    }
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

    fn shifted(img: &[u16], w: u32, h: u32, du: f64, dv: f64) -> Vec<u16> {
        (0..h)
            .flat_map(|y| {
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
            .collect()
    }

    fn clear(w: u32, h: u32) -> Vec<u16> {
        vec![65535; (w * h) as usize]
    }

    #[test]
    fn bilinear_shift_is_measured_within_a_tenth_on_every_selected_patch() {
        let (w, h) = (128, 96);
        let img = texture(w, h);
        let (du, dv) = (0.3, -0.2);
        let moved = shifted(&img, w, h, du, dv);
        let picks = choose_patches(
            &img,
            w,
            h,
            &|u, v| u > 6.0 && v > 6.0 && u < 122.0 && v < 90.0,
            64,
            16,
        );
        assert!(picks.len() >= 12);
        for p in &picks {
            let (x, y, ncc) = measure_shift(p, &moved, w, h).unwrap();
            assert!(
                (x - du).abs() < 0.1 && (y - dv).abs() < 0.1,
                "({},{}): {x},{y}, ncc {ncc}",
                p.u,
                p.v
            );
            assert!(ncc > 0.95);
            assert_eq!(measure_shift(p, &img, w, h), Some((0.0, 0.0, 1.0)));
        }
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

    #[test]
    fn the_frame_reading_is_the_median_and_a_lost_reference_is_infinite() {
        let (w, h) = (160, 120);
        let img = texture(w, h);
        let check = StillnessCheck::new(choose_patches(&img, w, h, &|_, _| true, 64, 16));
        assert!(check.patches().len() >= STILL_MIN_PATCHES as usize);
        let m = clear(w, h);
        let matte = MatteView {
            data: &m,
            width: w,
            height: h,
        };
        let still = check.measure(&img, w, h, &matte);
        assert_eq!(still.displacement_px, Some(0.0));
        let moved = check.measure(&shifted(&img, w, h, 0.8, 0.0), w, h, &matte);
        let d = moved.displacement_px.unwrap();
        assert!((d - 0.8).abs() < 0.1, "{d}");
        // A 12 px move is outside the search window: infinite, not missing.
        let far = check.measure(&shifted(&img, w, h, 12.0, 0.0), w, h, &matte);
        assert_eq!(far.displacement_px, Some(f64::INFINITY));
        assert!(far.usable_patches >= STILL_MIN_PATCHES);
    }

    #[test]
    fn occluded_patches_are_not_used_and_too_few_give_no_reading() {
        let (w, h) = (160, 120);
        let img = texture(w, h);
        let check = StillnessCheck::new(choose_patches(&img, w, h, &|_, _| true, 64, 16));
        let n = check.patches().len();
        // A "player" over everything but the top-left corner.
        let m: Vec<u16> = (0..h)
            .flat_map(|y| (0..w).map(move |x| if x < 40 && y < 40 { 65535 } else { 0 }))
            .collect();
        let matte = MatteView {
            data: &m,
            width: w,
            height: h,
        };
        let r = check.measure_patches(&img, w, h, &matte);
        let used = r.iter().filter(|x| **x != PatchResult::Occluded).count();
        assert!(used < n && used < STILL_MIN_PATCHES as usize);
        let reading = check.measure(&img, w, h, &matte);
        assert_eq!(reading.displacement_px, None);
        assert_eq!(reading.usable_patches as usize, used);
    }

    #[test]
    fn venue_crops_round_trip() {
        let img = texture(64, 64);
        let picks = choose_patches(&img, 64, 64, &|_, _| true, 4, 8);
        let venue: Vec<StillnessPatch> = picks
            .iter()
            .map(|p| StillnessPatch {
                u: p.u,
                v: p.v,
                size_px: p.size,
                texture: p.texture,
                luma: p.luma.iter().map(|x| format!("{x:03x}")).collect(),
            })
            .collect();
        assert_eq!(
            StillnessCheck::from_venue(&venue).unwrap().patches(),
            &picks[..]
        );
    }
}
