//! The hold-mean reference patches of `calibrate venue --recording` (card
//! MB-04r, D-083 review round 2): the arithmetic, kept free of decoding so
//! it is unit-testable.
//!
//! A reference's patch locations are chosen on its reference frame as
//! before; each stored patch is then the **mean over the frames of the
//! reference's hold**, each frame resampled (bilinear, SPEC §4.4 pixel
//! centres, the sampler of the patch extraction) at the patch's footprint
//! mapped through that frame's registration to the reference frame, rounded
//! to the stored 10-bit code. Heat shimmer displaces every frame's patch by
//! its own amount; the mean keeps only the mean displacement over the hold.
//!
//! What the mean leaves is measured from the recording alone (truth is
//! never read in `calibrate`): the displacement of each frame's patch
//! against the mean patch after the frame's registration ([`displacement`]),
//! the variance of its mean by batch means ([`variance_of_mean`]), pooled
//! over the patches ([`patch_sigma_px`]); and a conservative bound on the
//! common-mode part, the covariance of the hold's registrations in
//! [`ReferenceMotion`] parameters ([`motion_of`], [`sample_covariance`]).
//!
//! **Static side of US 8,599,317 (SPEC §18):** all of it runs offline inside
//! `calibrate venue` on the calibration recording; the result is written in
//! the venue file and the render loads it read-only. Nothing on the live
//! path averages, refines, re-weights or replaces a patch.

use crate::synth::motion::similarity::Similarity;
use notele_core::camera::CameraModel;
use notele_core::geometry::ImagePoint;
use notele_core::pose::registered::{self as reg, Correspondence, ReferenceMotion};
use notele_render::stillness::bilinear;

/// A reference keeps its single-frame patches (and is written without the
/// hold-mean record, so its registered e95 is infinite) below this many
/// averaged frames.
pub const HOLD_MEAN_MIN_FRAMES: usize = 24;
/// A frame is dropped from the mean when its registration residual exceeds
/// the hold's median by this many robust sigmas (`1.4826 x MAD`).
pub const OUTLIER_SIGMAS: f64 = 3.0;
/// MAD to sigma for a normal distribution.
pub const MAD_TO_SIGMA: f64 = 1.4826;
/// Batch means: contiguous batches of `max(MIN_BATCH, ceil(N / BATCHES))`
/// frames.
pub const MIN_BATCH: usize = 8;
pub const BATCHES: usize = 6;
/// A patch whose template information's smaller eigenvalue is below this
/// share of its larger is an edge: only its across-edge displacement is
/// measured (the render's `register::EDGE_ANISOTROPY`).
pub const EDGE_ANISOTROPY: f64 = 0.1;
/// The displacement search: whole pixels each way, then Gauss-Newton; the
/// interior margin the template is sampled inside.
const SEARCH_PX: i32 = 2;
const MARGIN: usize = 4;
const ITERATIONS: usize = 12;

/// One patch footprint in the reference frame: top-left corner (SPEC §4.4
/// pixel edges, so pixel `(i, j)` has its centre at `(x0 + i + 0.5,
/// y0 + j + 0.5)`) and side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Footprint {
    pub x0: f64,
    pub y0: f64,
    pub size: usize,
}

impl Footprint {
    /// The footprint of a patch centred at `(u, v)`.
    pub fn centred(u: f64, v: f64, size: usize) -> Footprint {
        let h = size as f64 / 2.0;
        Footprint {
            x0: u - h,
            y0: v - h,
            size,
        }
    }
}

/// `sim` (a `camera_motion` registration: reference pixels to frame pixels,
/// 1080p-equivalent, pixel centres at whole coordinates) at a SPEC §4.4
/// position of a raster `width` wide.
pub fn map_spec(sim: &Similarity, width: u32, u: f64, v: f64) -> (f64, f64) {
    let k = 1920.0 / f64::from(width);
    let (x, y) = sim.apply((u - 0.5) * k, (v - 0.5) * k);
    (x / k + 0.5, y / k + 0.5)
}

/// A footprint sample at most this far outside the raster (px) reads the
/// nearest edge pixel (the sampler's own rim rule, extended): a patch on the
/// image border moves off it by the hold's shake (*choice, D-083 round 2*).
pub const EDGE_CLAMP_PX: f64 = 4.0;

/// The frame `luma` (`width x height`, 10-bit) resampled at the footprint
/// mapped through `sim`, row-major, and how many samples fell outside the
/// raster by at most [`EDGE_CLAMP_PX`] and read the nearest edge pixel;
/// `None` when any sample is further out.
pub fn resample(
    luma: &[u16],
    width: u32,
    height: u32,
    sim: &Similarity,
    f: Footprint,
) -> Option<(Vec<f64>, usize)> {
    let (w, h) = (f64::from(width), f64::from(height));
    let mut out = Vec::with_capacity(f.size * f.size);
    let mut clamped = 0;
    for j in 0..f.size {
        for i in 0..f.size {
            let (u, v) = map_spec(sim, width, f.x0 + i as f64 + 0.5, f.y0 + j as f64 + 0.5);
            let inside = u >= -EDGE_CLAMP_PX
                && v >= -EDGE_CLAMP_PX
                && u < w + EDGE_CLAMP_PX
                && v < h + EDGE_CLAMP_PX;
            if !inside {
                return None;
            }
            let (cu, cv) = (u.clamp(0.0, w - 0.5), v.clamp(0.0, h - 0.5));
            clamped += usize::from(cu != u || cv != v);
            out.push(bilinear(luma, width, height, cu, cv)?);
        }
    }
    Some((out, clamped))
}

/// The stored patch: the mean of the frames' resampled patches, rounded to
/// the nearest 10-bit code; `None` without frames or with unequal sizes.
pub fn mean_patch(frames: &[Vec<f64>]) -> Option<Vec<u16>> {
    let n = frames.first()?.len();
    if frames.iter().any(|f| f.len() != n) {
        return None;
    }
    let k = frames.len() as f64;
    Some(
        (0..n)
            .map(|i| {
                let m = frames.iter().map(|f| f[i]).sum::<f64>() / k;
                m.round().clamp(0.0, 1023.0) as u16
            })
            .collect(),
    )
}

/// The stored patches of a hold: per patch, the [`mean_patch`] of the
/// frames' [`resample`]d samples (`samples[patch][frame]`, `None` where that
/// frame's footprint left its raster, skipped). `Err((patch, frames))` when
/// a patch keeps fewer than `min_frames` frames (the caller then keeps the
/// reference frame's patches).
pub fn stored_patches(
    samples: &[Vec<Option<Vec<f64>>>],
    min_frames: usize,
) -> Result<Vec<Vec<u16>>, (usize, usize)> {
    samples
        .iter()
        .enumerate()
        .map(|(k, s)| {
            let valid: Vec<Vec<f64>> = s.iter().flatten().cloned().collect();
            if valid.len() < min_frames.max(1) {
                return Err((k, valid.len()));
            }
            mean_patch(&valid).ok_or((k, valid.len()))
        })
        .collect()
}

/// The frames kept by the robust residual test: a residual above the
/// median plus [`OUTLIER_SIGMAS`] x [`MAD_TO_SIGMA`] x MAD is dropped (no
/// absolute bound). Non-finite residuals are dropped.
pub fn keep_by_residual(residuals: &[f64]) -> Vec<bool> {
    let finite: Vec<f64> = residuals
        .iter()
        .copied()
        .filter(|r| r.is_finite())
        .collect();
    if finite.is_empty() {
        return vec![false; residuals.len()];
    }
    let med = median(finite.clone());
    let mad = median(finite.iter().map(|r| (r - med).abs()).collect());
    let cut = med + OUTLIER_SIGMAS * MAD_TO_SIGMA * mad;
    residuals
        .iter()
        .map(|r| r.is_finite() && *r <= cut)
        .collect()
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => f64::NAN,
        n if n % 2 == 1 => v[n / 2],
        n => 0.5 * (v[n / 2 - 1] + v[n / 2]),
    }
}

/// A unit direction in the footprint (x, y).
pub type Direction = (f64, f64);

/// The gradient information of a template (gain and offset marginalised,
/// over its interior): `[xx, xy, yy]`; and the unit across-edge direction
/// when it is an edge ([`EDGE_ANISOTROPY`]).
pub fn template_shape(t: &[f64], size: usize) -> Option<([f64; 3], Option<Direction>)> {
    if size < 2 * MARGIN + 3 || t.len() != size * size {
        return None;
    }
    let mut m = [[0.0; 4]; 4];
    for j in MARGIN..size - MARGIN {
        for i in MARGIN..size - MARGIN {
            let at = |x: usize, y: usize| t[y * size + x];
            let gx = 0.5 * (at(i + 1, j) - at(i - 1, j));
            let gy = 0.5 * (at(i, j + 1) - at(i, j - 1));
            let row = [gx, gy, at(i, j), 1.0];
            for a in 0..4 {
                for b in 0..4 {
                    m[a][b] += row[a] * row[b];
                }
            }
        }
    }
    // No texture: nothing to measure. A ridge on the shift block keeps a
    // perfectly straight edge invertible (its along-edge information ~0).
    let energy = m[0][0] + m[1][1];
    if !(energy.is_finite() && energy > 1e-6) {
        return None;
    }
    m[0][0] += 1e-9 * energy;
    m[1][1] += 1e-9 * energy;
    let inv = reg::invert(m)?;
    let (cxx, cxy, cyy) = (inv[0][0], 0.5 * (inv[0][1] + inv[1][0]), inv[1][1]);
    let det = cxx * cyy - cxy * cxy;
    if !(det.is_finite() && det > 0.0) {
        return None;
    }
    let info = [cyy / det, -cxy / det, cxx / det];
    let [a, b, c] = info;
    let tr = a + c;
    let disc = (0.25 * tr * tr - (a * c - b * b)).max(0.0).sqrt();
    let (l1, l2) = (0.5 * tr + disc, 0.5 * tr - disc);
    let across = (l1 > 0.0 && l2 < EDGE_ANISOTROPY * l1).then(|| {
        let (vx, vy) = if b.abs() > 1e-300 {
            (l1 - c, b)
        } else if a >= c {
            (1.0, 0.0)
        } else {
            (0.0, 1.0)
        };
        let n = vx.hypot(vy);
        (vx / n, vy / n)
    });
    Some((info, across))
}

fn sample(t: &[f64], size: usize, x: f64, y: f64) -> Option<f64> {
    if !(x >= 0.0 && y >= 0.0 && x <= (size - 1) as f64 && y <= (size - 1) as f64) {
        return None;
    }
    let (i, j) = (
        (x.floor() as usize).min(size - 2),
        (y.floor() as usize).min(size - 2),
    );
    let (a, b) = (x - i as f64, y - j as f64);
    let at = |i: usize, j: usize| t[j * size + i];
    Some(
        (1.0 - b) * ((1.0 - a) * at(i, j) + a * at(i + 1, j))
            + b * ((1.0 - a) * at(i, j + 1) + a * at(i + 1, j + 1)),
    )
}

fn zncc(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut ab, mut aa, mut bb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        ab += (x - ma) * (y - mb);
        aa += (x - ma) * (x - ma);
        bb += (y - mb) * (y - mb);
    }
    if aa > 0.0 && bb > 0.0 {
        ab / (aa * bb).sqrt()
    } else {
        0.0
    }
}

/// The displacement `d` (pixels of the footprint) of a frame's resampled
/// patch `frame` against the template `t` (both `size x size`, row-major):
/// `frame(x) ≈ α t(x - d) + β` over the interior (a margin of 4 px), by a
/// whole-pixel NCC search over ±2 px and Gauss-Newton with a gain and an
/// offset. An edge template ([`template_shape`]) is moved across its edge
/// only (the returned `d` lies along that direction). `None` when the
/// template has no texture, the search peaks on its border or the
/// refinement leaves the margin.
pub fn displacement(t: &[f64], frame: &[f64], size: usize) -> Option<(f64, f64)> {
    let (_, across) = template_shape(t, size)?;
    if frame.len() != size * size {
        return None;
    }
    let (gx, gy): (Vec<f64>, Vec<f64>) = (0..size * size)
        .map(|k| {
            let (i, j) = (k % size, k / size);
            let at = |x: usize, y: usize| t[y * size + x];
            let gx = if i == 0 || i + 1 == size {
                0.0
            } else {
                0.5 * (at(i + 1, j) - at(i - 1, j))
            };
            let gy = if j == 0 || j + 1 == size {
                0.0
            } else {
                0.5 * (at(i, j + 1) - at(i, j - 1))
            };
            (gx, gy)
        })
        .unzip();
    let interior: Vec<(usize, usize)> = (MARGIN..size - MARGIN)
        .flat_map(|j| (MARGIN..size - MARGIN).map(move |i| (i, j)))
        .collect();
    let obs: Vec<f64> = interior.iter().map(|&(i, j)| frame[j * size + i]).collect();
    // Whole-pixel search.
    let shifted = |dx: f64, dy: f64| -> Option<Vec<f64>> {
        interior
            .iter()
            .map(|&(i, j)| sample(t, size, i as f64 - dx, j as f64 - dy))
            .collect()
    };
    let mut best = (f64::NEG_INFINITY, 0, 0);
    for dy in -SEARCH_PX..=SEARCH_PX {
        for dx in -SEARCH_PX..=SEARCH_PX {
            if let Some(a) = across {
                // An edge moves across its edge only.
                let along = -a.1 * f64::from(dx) + a.0 * f64::from(dy);
                if along.abs() > 0.75 {
                    continue;
                }
            }
            let Some(s) = shifted(f64::from(dx), f64::from(dy)) else {
                continue;
            };
            let c = zncc(&s, &obs);
            if c > best.0 {
                best = (c, dx, dy);
            }
        }
    }
    if !best.0.is_finite() || best.1.abs() == SEARCH_PX || best.2.abs() == SEARCH_PX {
        return None;
    }
    let mut d = (f64::from(best.1), f64::from(best.2));
    if let Some(a) = across {
        let s = d.0 * a.0 + d.1 * a.1;
        d = (s * a.0, s * a.1);
    }
    let (mut alpha, mut beta) = (1.0f64, 0.0f64);
    {
        // Gain and offset at the start.
        let s = shifted(d.0, d.1)?;
        let n = s.len() as f64;
        let (ms, mo) = (s.iter().sum::<f64>() / n, obs.iter().sum::<f64>() / n);
        let (mut so, mut ss) = (0.0, 0.0);
        for (x, y) in s.iter().zip(&obs) {
            so += (x - ms) * (y - mo);
            ss += (x - ms) * (x - ms);
        }
        if ss > 0.0 {
            alpha = so / ss;
            beta = mo - alpha * ms;
        }
    }
    let limit = (MARGIN - 1) as f64;
    for _ in 0..ITERATIONS {
        // Unknowns: the shift (2, or 1 across an edge), gain, offset.
        let mut m = [[0.0; 4]; 4];
        let mut rhs = [0.0; 4];
        for (q, &(i, j)) in interior.iter().enumerate() {
            let (x, y) = (i as f64 - d.0, j as f64 - d.1);
            let tv = sample(t, size, x, y)?;
            let (ggx, ggy) = (sample(&gx, size, x, y)?, sample(&gy, size, x, y)?);
            let r = obs[q] - alpha * tv - beta;
            // d r / d d = α ∇t(x - d); d r / d α = -t; d r / d β = -1.
            let row = match across {
                Some(a) => [alpha * (ggx * a.0 + ggy * a.1), -tv, -1.0, 0.0],
                None => [alpha * ggx, alpha * ggy, -tv, -1.0],
            };
            for u in 0..4 {
                for v in 0..4 {
                    m[u][v] += row[u] * row[v];
                }
                rhs[u] -= row[u] * r;
            }
        }
        if across.is_some() {
            m[3][3] = 1.0;
        }
        let step = reg::solve_dense(m, rhs)?;
        let moved = match across {
            Some(a) => {
                d = (d.0 + step[0] * a.0, d.1 + step[0] * a.1);
                alpha += step[1];
                beta += step[2];
                step[0].abs()
            }
            None => {
                d = (d.0 + step[0], d.1 + step[1]);
                alpha += step[2];
                beta += step[3];
                step[0].abs().max(step[1].abs())
            }
        };
        if d.0.abs() > limit || d.1.abs() > limit {
            return None;
        }
        if moved < 1e-4 {
            break;
        }
    }
    (d.0.is_finite() && d.1.is_finite()).then_some(d)
}

/// The variance of the mean of a series (in time order) by batch means:
/// contiguous batches of `max(MIN_BATCH, ceil(N / BATCHES))` samples, the
/// variance of the batch means over the number of batches; floored at the
/// plain `var / N` and at the initial-positive-sequence estimate
/// `var x τ / N` (Geyer's integrated autocorrelation time, *(choice,
/// D-083 round 2)*: batch means alone under-covers an autocorrelated
/// series). `None` with fewer than two samples.
pub fn variance_of_mean(x: &[f64]) -> Option<f64> {
    let n = x.len();
    if n < 2 || x.iter().any(|v| !v.is_finite()) {
        return None;
    }
    let nf = n as f64;
    let mean = x.iter().sum::<f64>() / nf;
    let var = x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (nf - 1.0);
    let b = MIN_BATCH.max(n.div_ceil(BATCHES));
    let batches = n / b;
    let batch = if batches >= 2 {
        let means: Vec<f64> = (0..batches)
            .map(|k| x[k * b..(k + 1) * b].iter().sum::<f64>() / b as f64)
            .collect();
        let mm = means.iter().sum::<f64>() / batches as f64;
        means.iter().map(|v| (v - mm).powi(2)).sum::<f64>()
            / (batches as f64 - 1.0)
            / batches as f64
    } else {
        0.0
    };
    // Geyer's initial positive sequence.
    let c0 = x.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / nf;
    let ips = if c0 > 0.0 {
        let g = |k: usize| {
            (0..n - k)
                .map(|i| (x[i] - mean) * (x[i + k] - mean))
                .sum::<f64>()
                / nf
                / c0
        };
        let mut tau = -1.0;
        let mut k = 0;
        while 2 * k + 1 < n {
            let s = g(2 * k) + g(2 * k + 1);
            if s <= 0.0 {
                break;
            }
            tau += 2.0 * s;
            k += 1;
        }
        c0 * tau.max(1.0) / nf
    } else {
        0.0
    };
    Some(batch.max(var / nf).max(ips))
}

/// The pooled per-axis sigma of the patches' means (1080p px at `k` 1080p
/// px per raster px): per patch, the [`variance_of_mean`] of its
/// displacement series (across its edge for an edge patch, else the mean of
/// the two axes), averaged over the patches with at least two samples,
/// square-rooted. `None` without such a patch.
pub fn patch_sigma_px(
    series: &[Vec<(f64, f64)>],
    across: &[Option<(f64, f64)>],
    k: f64,
) -> Option<f64> {
    let mut vs = Vec::new();
    for (s, a) in series.iter().zip(across) {
        let v = match a {
            Some(e) => {
                let p: Vec<f64> = s.iter().map(|d| d.0 * e.0 + d.1 * e.1).collect();
                variance_of_mean(&p)
            }
            None => {
                let xs: Vec<f64> = s.iter().map(|d| d.0).collect();
                let ys: Vec<f64> = s.iter().map(|d| d.1).collect();
                variance_of_mean(&xs)
                    .zip(variance_of_mean(&ys))
                    .map(|(a, b)| 0.5 * (a + b))
            }
        };
        if let Some(v) = v {
            vs.push(v);
        }
    }
    if vs.is_empty() {
        return None;
    }
    Some((vs.iter().sum::<f64>() / vs.len() as f64).sqrt() * k)
}

/// A frame's registration to the reference frame (`sim`) in the
/// [`ReferenceMotion`] parameters of the reference camera `cam`: the
/// 4-parameter fit (`pose::registered::fit`) of a 9 x 5 grid of the raster
/// mapped through `sim`.
pub fn motion_of(cam: &CameraModel, sim: &Similarity) -> Option<ReferenceMotion> {
    let raster = cam.raster;
    let (w, h) = (f64::from(raster.width), f64::from(raster.height));
    let mut c = Vec::new();
    for j in 0..5 {
        for i in 0..9 {
            let q = ImagePoint::new(
                w * (0.05 + 0.1125 * f64::from(i)),
                h * (0.1 + 0.2 * f64::from(j)),
            );
            let (u, v) = map_spec(sim, raster.width, q.u, q.v);
            c.push(Correspondence {
                reference_px: q,
                frame_px: ImagePoint::new(u, v),
                ncc: 1.0,
                info: reg::ISOTROPIC,
            });
        }
    }
    let k = 1920.0 / w;
    reg::fit(cam, &c, ReferenceMotion::IDENTITY, raster, k).map(|f| f.motion)
}

/// The sample covariance (`N - 1`) of parameter vectors; `None` with fewer
/// than two.
pub fn sample_covariance(p: &[[f64; 4]]) -> Option<[[f64; 4]; 4]> {
    if p.len() < 2 {
        return None;
    }
    let n = p.len() as f64;
    let mean: [f64; 4] = std::array::from_fn(|k| p.iter().map(|x| x[k]).sum::<f64>() / n);
    let mut c = [[0.0; 4]; 4];
    for x in p {
        for i in 0..4 {
            for j in 0..4 {
                c[i][j] += (x[i] - mean[i]) * (x[j] - mean[j]) / (n - 1.0);
            }
        }
    }
    Some(c)
}

/// The image displacement (1080p px) at the raster's top-left corner of a
/// 1-sigma change of each motion parameter of the covariance `c`, for
/// reports.
pub fn corner_sigmas_px(cam: &CameraModel, c: &[[f64; 4]; 4]) -> [f64; 4] {
    let q = ImagePoint::new(0.5, 0.5);
    let k = 1920.0 / f64::from(cam.raster.width);
    std::array::from_fn(|i| {
        let s = c[i][i].max(0.0).sqrt();
        let mut p = [0.0; 4];
        p[i] = s;
        reg::warp(cam, &ReferenceMotion::from_params(p), q).map_or(f64::NAN, |a| a.distance(q) * k)
    })
}

#[cfg(test)]
mod tests;
