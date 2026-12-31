//! Registration of a frame against a fixed reference frame (card MB-06a;
//! SPEC §21.4's measurement, offline): textured patches across the
//! reference, a coarse-to-fine NCC search, sub-pixel Lucas-Kanade
//! refinement with a gain and an offset per patch, and a robust (Huber,
//! IRLS) 4-parameter similarity fit, plus an 8-parameter projective fit as
//! a diagnostic.
//!
//! Positions are reference pixels (`x0`, `delta`) or frame pixels (`m`),
//! in raster pixels; the similarity is in 1080p-equivalent pixels (see
//! [`Similarity`]), converted at the edges with `k = 1920 / width`.
//!
//! Matching is done in the reference's coordinates: the frame is sampled at
//! `S(x0 + u + delta)` for the patch offsets `u` (bilinear), so a zoom or a
//! roll between the two never distorts the comparison; the search finds the
//! integer `delta`, Lucas-Kanade the fractional one. A patch's information
//! matrix (from the Gauss-Newton normal equations with the patch's gain and
//! offset marginalised, [`displacement_information`], mapped into frame
//! pixels) carries the aperture problem: a patch on a straight line only
//! constrains across it, and a ramp constrains nothing. A model-error
//! variance, estimated per frame so the residuals along each patch's strong
//! direction behave as the information predicts ([`model_sigma`]), floors
//! every patch by its strong direction ([`floored`]): sharp edges do not dominate, and a weak
//! direction does not carry the warp's leak from the strong one, when the
//! residuals are not matching noise (shimmer; D-076 s).

use crate::synth::motion::similarity::{Similarity, solve_n};

/// Least model-error sigma in the fit, 1080p-equivalent px ([`model_sigma`]).
pub const FLOOR_PX: f64 = 0.005;
/// The isotropic prior of [`regular`], px: only for a fit the patches'
/// information leaves singular ([`fit_weighted`]).
pub const PRIOR_PX: f64 = 4.0;
/// Huber threshold, in units of a patch's sigma.
pub const HUBER_K: f64 = 2.0;
/// An inlier: NCC at least this and a normalised residual within
/// [`INLIER_SIGMAS`] ([`floored_isotropic`]).
pub const MIN_NCC: f64 = 0.5;
pub const INLIER_SIGMAS: f64 = 3.0;
/// A frame registers with at least this many inliers in at least
/// [`MIN_QUADRANTS`] quadrants and an inlier residual RMS within
/// [`MAX_RESIDUAL_PX`] (1080p-equivalent px). The report's thresholds, not
/// the live gate's (SPEC §21.4 refuses above 0.5 px; this report must
/// measure shimmer up to 1.5 px RMS and beyond).
pub const MIN_INLIERS: usize = 16;
pub const MIN_QUADRANTS: usize = 3;
pub const MAX_RESIDUAL_PX: f64 = 4.0;

/// A luma image, row-major `f32`.
#[derive(Clone, Debug, PartialEq)]
pub struct Img {
    pub w: usize,
    pub h: usize,
    pub px: Vec<f32>,
}

impl Img {
    pub fn new(w: usize, h: usize, px: Vec<f32>) -> Img {
        Img { w, h, px }
    }

    #[inline]
    pub fn at(&self, x: usize, y: usize) -> f32 {
        self.px[y * self.w + x]
    }

    /// Bicubic sample (Keys, a = -0.5); `None` where the 4 x 4 support
    /// leaves the image (`[1, w - 3] x [1, h - 3]`). Bilinear sampling of
    /// smoothed edges is biased by up to a tenth of a pixel at fractional
    /// offsets, and that bias follows the local offset (so it would read
    /// as shimmer); the cubic's is an order smaller.
    #[inline]
    pub fn sample(&self, x: f64, y: f64) -> Option<f64> {
        if !(x >= 1.0 && y >= 1.0 && x <= (self.w as f64 - 3.0) && y <= (self.h as f64 - 3.0)) {
            return None;
        }
        let (xi, yi) = (x.floor() as usize, y.floor() as usize);
        let (fx, fy) = (x - xi as f64, y - yi as f64);
        let wx = keys(fx);
        let wy = keys(fy);
        let mut acc = 0.0;
        for (j, wyj) in wy.iter().enumerate() {
            let row = (yi + j - 1) * self.w + xi - 1;
            let p = &self.px[row..row + 4];
            acc += wyj
                * (wx[0] * f64::from(p[0])
                    + wx[1] * f64::from(p[1])
                    + wx[2] * f64::from(p[2])
                    + wx[3] * f64::from(p[3]));
        }
        Some(acc)
    }

    /// 2 x 2 box average.
    pub fn half(&self) -> Img {
        let (w, h) = (self.w / 2, self.h / 2);
        let mut px = Vec::with_capacity(w * h);
        for y in 0..h {
            for x in 0..w {
                let s = self.at(2 * x, 2 * y)
                    + self.at(2 * x + 1, 2 * y)
                    + self.at(2 * x, 2 * y + 1)
                    + self.at(2 * x + 1, 2 * y + 1);
                px.push(0.25 * s);
            }
        }
        Img { w, h, px }
    }

    /// Central-difference gradients (zero on the border).
    pub fn gradients(&self) -> (Img, Img) {
        let (w, h) = (self.w, self.h);
        let mut gx = vec![0.0f32; w * h];
        let mut gy = vec![0.0f32; w * h];
        for y in 1..h.saturating_sub(1) {
            for x in 1..w.saturating_sub(1) {
                let i = y * w + x;
                gx[i] = 0.5 * (self.px[i + 1] - self.px[i - 1]);
                gy[i] = 0.5 * (self.px[i + w] - self.px[i - w]);
            }
        }
        (Img::new(w, h, gx), Img::new(w, h, gy))
    }

    /// Robust noise sigma: MAD of the 3 x 3 Laplacian-like residual.
    pub fn noise_sigma(&self) -> f64 {
        let mut v = Vec::new();
        let step = ((self.w * self.h) / 20000).max(1);
        let mut k = 0usize;
        for y in 1..self.h.saturating_sub(1) {
            for x in 1..self.w.saturating_sub(1) {
                k += 1;
                if !k.is_multiple_of(step) {
                    continue;
                }
                let c = f64::from(self.at(x, y));
                let n = 0.25
                    * f64::from(
                        self.at(x - 1, y)
                            + self.at(x + 1, y)
                            + self.at(x, y - 1)
                            + self.at(x, y + 1),
                    );
                v.push((c - n).abs());
            }
        }
        if v.is_empty() {
            return 0.0;
        }
        v.sort_by(f64::total_cmp);
        // c - mean of 4 neighbours has variance 1.25 sigma^2.
        1.4826 * v[v.len() / 2] / 1.25f64.sqrt()
    }
}

/// The pre-smoothing of every image: a Gaussian of this sigma (px), radius
/// 3 sigma. Bilinear sampling of the rendered frames' sharp, area-sampled
/// edges is biased by up to tenths of a pixel at fractional offsets; the
/// smoothed image is close enough to band-limited for it.
pub const SMOOTH_SIGMA: f64 = 1.5;

fn smooth_kernel() -> Vec<f64> {
    let r = (3.0 * SMOOTH_SIGMA).ceil() as isize;
    let k: Vec<f64> = (-r..=r)
        .map(|i| (-(i * i) as f64 / (2.0 * SMOOTH_SIGMA * SMOOTH_SIGMA)).exp())
        .collect();
    let s: f64 = k.iter().sum();
    k.into_iter().map(|v| v / s).collect()
}

impl Img {
    /// Separable smoothing with [`smooth_kernel`] (edges clamped).
    pub fn smoothed(&self) -> Img {
        let k = smooth_kernel();
        let r = (k.len() / 2) as isize;
        let (w, h) = (self.w as isize, self.h as isize);
        let mut tmp = vec![0.0f32; self.px.len()];
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0f64;
                for (j, kv) in k.iter().enumerate() {
                    let xx = (x + j as isize - r).clamp(0, w - 1);
                    acc += kv * f64::from(self.px[(y * w + xx) as usize]);
                }
                tmp[(y * w + x) as usize] = acc as f32;
            }
        }
        let mut out = vec![0.0f32; self.px.len()];
        for y in 0..h {
            for x in 0..w {
                let mut acc = 0.0f64;
                for (j, kv) in k.iter().enumerate() {
                    let yy = (y + j as isize - r).clamp(0, h - 1);
                    acc += kv * f64::from(tmp[(yy * w + x) as usize]);
                }
                out[(y * w + x) as usize] = acc as f32;
            }
        }
        Img::new(self.w, self.h, out)
    }
}

/// Keys cubic convolution weights (a = -0.5) for taps at -1, 0, 1, 2 about
/// a fractional offset `t` in [0, 1).
#[inline]
fn keys(t: f64) -> [f64; 4] {
    let a = -0.5;
    let w = |x: f64| {
        let x = x.abs();
        if x <= 1.0 {
            (a + 2.0) * x * x * x - (a + 3.0) * x * x + 1.0
        } else if x < 2.0 {
            a * x * x * x - 5.0 * a * x * x + 8.0 * a * x - 4.0 * a
        } else {
            0.0
        }
    };
    [w(1.0 + t), w(t), w(1.0 - t), w(2.0 - t)]
}

/// An image pyramid of the smoothed image, with level-0 gradients and the
/// noise figures the information matrices need.
#[derive(Clone, Debug)]
pub struct Pyramid {
    pub levels: Vec<Img>,
    pub gx: Img,
    pub gy: Img,
    /// Robust noise sigma of the raw image (codes).
    pub noise: f64,
    /// Per-pixel variance of one gradient component's noise after the
    /// smoothing (codes^2).
    pub grad_var: f64,
    /// Information divisor for the smoothed noise's correlation between
    /// pixels (`1 / sum K^2` of the 2D kernel).
    pub corr: f64,
}

impl Pyramid {
    pub fn new(raw: Img, max_levels: usize) -> Pyramid {
        let noise = raw.noise_sigma();
        let k = smooth_kernel();
        let sum_k2: f64 = k.iter().map(|v| v * v).sum();
        let n = k.len();
        let mut d2 = 0.0;
        for i in 0..n {
            let a = if i + 1 < n { k[i + 1] } else { 0.0 };
            let b = if i >= 1 { k[i - 1] } else { 0.0 };
            d2 += (0.5 * (a - b)).powi(2);
        }
        let grad_var = noise * noise * d2 * sum_k2;
        let corr = 1.0 / (sum_k2 * sum_k2);
        let img = raw.smoothed();
        let (gx, gy) = img.gradients();
        let mut levels = vec![img];
        while levels.len() < max_levels {
            let Some(last) = levels.last() else { break };
            if last.w < 64 || last.h < 36 {
                break;
            }
            let next = last.half();
            levels.push(next);
        }
        Pyramid {
            levels,
            gx,
            gy,
            noise,
            grad_var,
            corr,
        }
    }

    pub fn base(&self) -> &Img {
        &self.levels[0]
    }
}

/// One reference patch: centre (raster px, integer) and half size.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Patch {
    pub x: usize,
    pub y: usize,
    /// Largest structure-tensor eigenvalue (texture strength).
    pub strength: f64,
    /// Smallest eigenvalue.
    pub weakest: f64,
}

/// The patch half size for a raster width: `round(width / 96)`, at least 4
/// (9 px patches on a 192-wide raster, 21 px at 960, 41 px at 1920).
pub fn patch_half(width: usize) -> usize {
    ((width as f64 / 96.0).round() as usize).max(4)
}

fn structure(img: &Img, gx: &Img, gy: &Img, cx: usize, cy: usize, h: usize) -> (f64, f64) {
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for y in cy - h..=cy + h {
        for x in cx - h..=cx + h {
            let (a, b) = (f64::from(gx.at(x, y)), f64::from(gy.at(x, y)));
            sxx += a * a;
            sxy += a * b;
            syy += b * b;
        }
    }
    let _ = img;
    let tr = sxx + syy;
    let det = sxx * syy - sxy * sxy;
    let disc = (0.25 * tr * tr - det).max(0.0).sqrt();
    (0.5 * tr + disc, 0.5 * tr - disc)
}

/// The dense patch set of a reference: patch centres on a grid of pitch
/// `2h + 1` inside a margin, kept where the texture's strongest eigenvalue
/// is at least `min_strength_factor` times the noise level of a patch
/// (`(2h + 1)^2` times the gradient noise variance).
pub fn select_patches(p: &Pyramid, margin: usize, min_strength_factor: f64) -> Vec<Patch> {
    let img = p.base();
    let h = patch_half(img.w);
    let pitch = 2 * h + 1;
    let noise = (pitch * pitch) as f64 * p.grad_var.max(1e-9);
    let m = margin.max(h + 2);
    let mut out = Vec::new();
    let mut y = m;
    while y + m < img.h {
        let mut x = m;
        while x + m < img.w {
            let (s, w) = structure(img, &p.gx, &p.gy, x, y, h);
            if s >= min_strength_factor * noise {
                out.push(Patch {
                    x,
                    y,
                    strength: s,
                    weakest: w,
                });
            }
            x += pitch;
        }
        y += pitch;
    }
    out
}

/// The anchors: per cell of an `nx` x `ny` grid, the patch with the largest
/// weakest eigenvalue (corner-like), for the integer search.
pub fn anchors(patches: &[Patch], w: usize, h: usize, nx: usize, ny: usize) -> Vec<usize> {
    let mut best: Vec<Option<usize>> = vec![None; nx * ny];
    for (i, p) in patches.iter().enumerate() {
        let cx = (p.x * nx / w).min(nx - 1);
        let cy = (p.y * ny / h).min(ny - 1);
        let c = cy * nx + cx;
        let better = match best[c] {
            None => true,
            Some(j) => {
                let q = &patches[j];
                (p.weakest, p.strength) > (q.weakest, q.strength)
            }
        };
        if better {
            best[c] = Some(i);
        }
    }
    best.into_iter().flatten().collect()
}

/// A similarity applied in raster pixels: `k = 1920 / width`.
#[inline]
pub fn apply_px(s: &Similarity, k: f64, x: f64, y: f64) -> (f64, f64) {
    let (u, v) = s.apply(x * k, y * k);
    (u / k, v / k)
}

/// The result of matching one patch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    pub patch: usize,
    /// Reference position (raster px).
    pub x0: (f64, f64),
    /// Where it is in the frame (raster px).
    pub m: (f64, f64),
    /// Information matrix in frame px: `[xx, xy, yy]` (1 / px^2).
    pub info: [f64; 3],
    pub ncc: f64,
}

/// Samples `F(S(x0 + u + d))` over a `(2h + 1 + 2r)^2` window of reference
/// offsets around `x0` at a pyramid level (`lvl_scale = 2^level`).
fn resample(
    frame: &Img,
    s: &Similarity,
    k: f64,
    lvl_scale: f64,
    x0: (f64, f64),
    half: isize,
) -> Option<Vec<f64>> {
    let n = (2 * half + 1) as usize;
    let mut out = Vec::with_capacity(n * n);
    for j in -half..=half {
        for i in -half..=half {
            let (xr, yr) = (x0.0 + i as f64 * lvl_scale, x0.1 + j as f64 * lvl_scale);
            let (xf, yf) = apply_px(s, k, xr, yr);
            out.push(frame.sample(xf / lvl_scale, yf / lvl_scale)?);
        }
    }
    Some(out)
}

fn ncc(a: &[f64], b: &[f64]) -> f64 {
    let n = a.len() as f64;
    let (ma, mb) = (a.iter().sum::<f64>() / n, b.iter().sum::<f64>() / n);
    let (mut sab, mut saa, mut sbb) = (0.0, 0.0, 0.0);
    for (x, y) in a.iter().zip(b) {
        let (p, q) = (x - ma, y - mb);
        sab += p * q;
        saa += p * p;
        sbb += q * q;
    }
    if saa <= 0.0 || sbb <= 0.0 {
        return 0.0;
    }
    sab / (saa * sbb).sqrt()
}

/// The reference patch's pixels at a level: `(2h + 1)^2` samples of the
/// reference at `x0 + u * 2^level`.
fn template(reference: &Img, x0: (f64, f64), half: isize, lvl_scale: f64) -> Option<Vec<f64>> {
    let mut out = Vec::new();
    for j in -half..=half {
        for i in -half..=half {
            out.push(reference.sample(
                (x0.0 + i as f64 * lvl_scale) / lvl_scale,
                (x0.1 + j as f64 * lvl_scale) / lvl_scale,
            )?);
        }
    }
    Some(out)
}

/// Integer NCC search of one patch: the reference offset `d` (raster px at
/// level 0) within `radius` steps of `2^level` px that maximises NCC, and
/// that NCC.
#[allow(clippy::too_many_arguments)]
pub fn search(
    reference: &Pyramid,
    frame: &Pyramid,
    s: &Similarity,
    k: f64,
    x0: (f64, f64),
    level: usize,
    radius: isize,
    start: (f64, f64),
) -> Option<((f64, f64), f64)> {
    let level = level
        .min(reference.levels.len() - 1)
        .min(frame.levels.len() - 1);
    let ls = (1u32 << level) as f64;
    let half = patch_half(reference.base().w) as isize;
    let t = template(&reference.levels[level], x0, half, ls)?;
    let centre = (x0.0 + start.0, x0.1 + start.1);
    let win = resample(&frame.levels[level], s, k, ls, centre, half + radius)?;
    let n = (2 * (half + radius) + 1) as usize;
    let p = (2 * half + 1) as usize;
    let mut best = (f64::NEG_INFINITY, 0isize, 0isize);
    let mut buf = vec![0.0; p * p];
    for dy in -radius..=radius {
        for dx in -radius..=radius {
            for j in 0..p {
                let row = (j as isize + dy + radius) as usize * n;
                for i in 0..p {
                    buf[j * p + i] = win[row + (i as isize + dx + radius) as usize];
                }
            }
            let c = ncc(&t, &buf);
            if c > best.0 {
                best = (c, dx, dy);
            }
        }
    }
    Some((
        (start.0 + best.1 as f64 * ls, start.1 + best.2 as f64 * ls),
        best.0,
    ))
}

/// Lucas-Kanade refinement of one patch at level 0 from reference offset
/// `d0`: the offset `d`, the information matrix in reference px and the
/// final NCC.
pub fn refine(
    reference: &Pyramid,
    frame: &Pyramid,
    s: &Similarity,
    k: f64,
    x0: (f64, f64),
    d0: (f64, f64),
) -> Option<((f64, f64), [f64; 3], f64)> {
    let half = patch_half(reference.base().w) as isize;
    let r = reference.base();
    let f = frame.base();
    let (a, b) = (s.a, s.b);
    let mut tpl = Vec::new();
    for j in -half..=half {
        for i in -half..=half {
            let (x, y) = (x0.0 as isize + i, x0.1 as isize + j);
            if x < 0 || y < 0 || x as usize >= r.w || y as usize >= r.h {
                return None;
            }
            tpl.push(f64::from(r.at(x as usize, y as usize)));
        }
    }
    let n = tpl.len();
    let tmean = tpl.iter().sum::<f64>() / n as f64;
    let mut d = d0;
    let (mut alpha, mut beta) = (1.0f64, 0.0f64);
    let mut fs = vec![0.0; n];
    let mut gs = vec![(0.0, 0.0); n];
    let mut first = true;
    for _ in 0..10 {
        let mut idx = 0;
        for j in -half..=half {
            for i in -half..=half {
                let (xr, yr) = (x0.0 + i as f64 + d.0, x0.1 + j as f64 + d.1);
                let (xf, yf) = apply_px(s, k, xr, yr);
                fs[idx] = f.sample(xf, yf)?;
                let (gx, gy) = (frame.gx.sample(xf, yf)?, frame.gy.sample(xf, yf)?);
                // d/d(delta) of F(S(x)) = A^T grad F, A = [a -b; b a].
                gs[idx] = (a * gx + b * gy, -b * gx + a * gy);
                idx += 1;
            }
        }
        if first {
            let fmean = fs.iter().sum::<f64>() / n as f64;
            beta = fmean - tmean;
            first = false;
        }
        let mut nm = vec![vec![0.0; 4]; 4];
        let mut rhs = vec![0.0; 4];
        for q in 0..n {
            let res = fs[q] - (alpha * tpl[q] + beta);
            let jrow = [gs[q].0, gs[q].1, -tpl[q], -1.0];
            for u in 0..4 {
                for v in 0..4 {
                    nm[u][v] += jrow[u] * jrow[v];
                }
                rhs[u] -= jrow[u] * res;
            }
        }
        let step = solve_n(&mut nm, &mut rhs)?;
        d = (d.0 + step[0], d.1 + step[1]);
        alpha += step[2];
        beta += step[3];
        if (d.0 - d0.0).abs() > 4.0 || (d.1 - d0.1).abs() > 4.0 {
            return None;
        }
        if step[0].abs() < 1e-3 && step[1].abs() < 1e-3 {
            break;
        }
    }
    // Final samples at the converged offset.
    let mut idx = 0;
    for j in -half..=half {
        for i in -half..=half {
            let (xr, yr) = (x0.0 + i as f64 + d.0, x0.1 + j as f64 + d.1);
            let (xf, yf) = apply_px(s, k, xr, yr);
            fs[idx] = f.sample(xf, yf)?;
            let (gx, gy) = (frame.gx.sample(xf, yf)?, frame.gy.sample(xf, yf)?);
            gs[idx] = (a * gx + b * gy, -b * gx + a * gy);
            idx += 1;
        }
    }
    let mut ss = 0.0;
    let mut nm = [[0.0f64; 4]; 4];
    for q in 0..n {
        let res = fs[q] - (alpha * tpl[q] + beta);
        ss += res * res;
        let jrow = [gs[q].0, gs[q].1, -tpl[q], -1.0];
        for u in 0..4 {
            for v in 0..4 {
                nm[u][v] += jrow[u] * jrow[v];
            }
        }
    }
    let [hxx, hxy, hyy] = displacement_information(&nm);
    let var = (ss / (n as f64 - 4.0)).max(1e-9);
    // The structure tensor of noisy gradients holds the noise's energy too
    // (the smoothed gradient's noise variance per axis per pixel, times the
    // similarity's scale squared): subtract it and clamp the eigenvalues
    // at zero, so a direction without texture carries no information. The
    // smoothed noise is correlated between pixels: divide by `corr`.
    let s2 = a * a + b * b;
    let nu = n as f64 * s2 * frame.grad_var;
    let h = clamp_psd([hxx - nu, hxy, hyy - nu]);
    let v = var * frame.corr;
    Some((d, [h[0] / v, h[1] / v, h[2] / v], ncc(&tpl, &fs)))
}

/// The displacement block of Lucas-Kanade's normal matrix with the gain
/// and the offset marginalised (the Schur complement `A - B C^-1 B'` of
/// `[A B; B' C]`, unknowns `(dx, dy, gain, offset)`): the information the
/// patch has about its displacement when its gain and offset are fitted
/// with it. A gradient the template's intensity or a constant explains (a
/// ramp) moves the match no more than a change of offset does, so it
/// carries none; the raw gradient energy counts it.
pub fn displacement_information(nm: &[[f64; 4]; 4]) -> [f64; 3] {
    let (c00, c01, c11) = (nm[2][2], nm[2][3], nm[3][3]);
    let det = c00 * c11 - c01 * c01;
    // `C^-1`; a flat template (no gain information) marginalises the
    // offset alone.
    let ci = if det > 1e-12 * c00.abs().max(1.0) * c11.abs().max(1.0) {
        [c11 / det, -c01 / det, c00 / det]
    } else if c11 > 0.0 {
        [0.0, 0.0, 1.0 / c11]
    } else {
        [0.0, 0.0, 0.0]
    };
    let mut h = [0.0; 3];
    for (k, (u, v)) in [(0, 0), (0, 1), (1, 1)].into_iter().enumerate() {
        let (bu, bv) = ([nm[u][2], nm[u][3]], [nm[v][2], nm[v][3]]);
        let q = bu[0] * (ci[0] * bv[0] + ci[1] * bv[1]) + bu[1] * (ci[1] * bv[0] + ci[2] * bv[1]);
        h[k] = nm[u][v] - q;
    }
    h
}

/// A symmetric 2 x 2 matrix with its negative eigenvalues set to zero.
pub fn clamp_psd(h: [f64; 3]) -> [f64; 3] {
    let (l1, l2, (ux, uy)) = eigen2(h);
    let (g1, g2) = (l1.max(0.0), l2.max(0.0));
    [
        g1 * ux * ux + g2 * uy * uy,
        (g1 - g2) * ux * uy,
        g1 * uy * uy + g2 * ux * ux,
    ]
}

/// Maps a reference-px information matrix into frame px (`A^-T H A^-1` for
/// the similarity's linear part, scale in raster px).
fn info_to_frame(h: [f64; 3], s: &Similarity) -> [f64; 3] {
    // A = [a -b; b a]; A^-1 = [a b; -b a] / (a^2 + b^2).
    let n = s.a * s.a + s.b * s.b;
    let (p, q) = (s.a / n, s.b / n);
    let inv = [[p, q], [-q, p]];
    let hm = [[h[0], h[1]], [h[1], h[2]]];
    let mut t = [[0.0; 2]; 2];
    for i in 0..2 {
        for j in 0..2 {
            for u in 0..2 {
                for v in 0..2 {
                    t[i][j] += inv[u][i] * hm[u][v] * inv[v][j];
                }
            }
        }
    }
    [t[0][0], 0.5 * (t[0][1] + t[1][0]), t[1][1]]
}

/// The robust similarity fit: IRLS with Huber weights on each match's
/// normalised residual, information matrices floored by the model-error
/// sigma ([`model_sigma`], [`floored`]). Returns the fit, that sigma (1080p
/// px), per-match normalised residuals for the inlier test (against the
/// information and the isotropic floor, [`floored_isotropic`]) and the final
/// weights (1080p px).
pub fn robust_fit(matches: &[Match], k: f64) -> Option<RobustFit> {
    if matches.len() < 3 {
        return None;
    }
    let src: Vec<(f64, f64)> = matches.iter().map(|m| (m.x0.0 * k, m.x0.1 * k)).collect();
    let dst: Vec<(f64, f64)> = matches.iter().map(|m| (m.m.0 * k, m.m.1 * k)).collect();
    // Information in 1080p px: H_1080 = H_px / k^2.
    let info: Vec<[f64; 3]> = matches
        .iter()
        .map(|m| {
            [
                m.info[0] / (k * k),
                m.info[1] / (k * k),
                m.info[2] / (k * k),
            ]
        })
        .collect();
    // Start from the information-weighted fit: an unweighted start is pulled
    // by the many weakly textured patches, and the precise ones would then
    // look like outliers to the Huber weights.
    let start: Vec<[f64; 3]> = info.iter().map(|h| floored(*h, FLOOR_PX)).collect();
    let mut s = fit_weighted(&src, &dst, &start).or_else(|| Similarity::fit_plain(&src, &dst))?;
    let mut floor = FLOOR_PX;
    let mut norm = vec![0.0; matches.len()];
    let mut weights = Vec::new();
    for _ in 0..8 {
        let res: Vec<(f64, f64)> = src
            .iter()
            .zip(&dst)
            .map(|(p, q)| {
                let (x, y) = s.apply(p.0, p.1);
                (q.0 - x, q.1 - y)
            })
            .collect();
        floor = model_sigma(&info, &res);
        let mut w = Vec::with_capacity(matches.len());
        for (i, (h, r)) in info.iter().zip(&res).enumerate() {
            let he = floored(*h, floor);
            let q = normalised(&he, *r);
            // The inlier test leaves out the leak: a weak direction that
            // disagrees by its leak is weighted down, not believed (D-076 s).
            norm[i] = normalised(&floored_isotropic(*h, floor), *r);
            let hw = if q <= HUBER_K { 1.0 } else { HUBER_K / q };
            w.push([he[0] * hw, he[1] * hw, he[2] * hw]);
        }
        let next = fit_weighted(&src, &dst, &w)?;
        let change = (next.tx - s.tx).abs() + (next.ty - s.ty).abs() + 1e3 * (next.a - s.a).abs();
        s = next;
        weights = w;
        if change < 1e-6 {
            break;
        }
    }
    Some(RobustFit {
        sim: s,
        sigma: floor,
        norm,
        weights,
    })
}

/// The robust fit's result.
#[derive(Clone, Debug, PartialEq)]
pub struct RobustFit {
    pub sim: Similarity,
    /// The model-error sigma, 1080p px.
    pub sigma: f64,
    /// Per match, the normalised residual of the inlier test (information
    /// and the isotropic floor, without the leak).
    pub norm: Vec<f64>,
    /// Per match, the final weight (information, 1080p px).
    pub weights: Vec<[f64; 3]>,
}

/// The model-error sigma (px) that makes the median of the residuals along
/// each patch's strong direction, normalised by `1 / l1 + s^2`, that of a
/// chi-square with 1 degree of freedom: near 0 when the residuals are
/// matching noise as the information matrices predict, the shimmer's
/// per-axis RMS when the image warps locally. Along the strong direction
/// only: the weak one carries the warp's leak ([`floored`]), and with it in
/// the statistic the floor of the weak directions pulled the median down,
/// so sigma read below the shimmer and the fit leant on a few strong
/// patches (D-076 s). At least [`FLOOR_PX`], at most 8 px (bisection).
pub fn model_sigma(info: &[[f64; 3]], res: &[(f64, f64)]) -> f64 {
    // The median of a chi-square with 1 degree of freedom.
    const MEDIAN_CHI2_1: f64 = 0.454_936_423_119_573;
    let strong: Vec<(f64, f64)> = info
        .iter()
        .zip(res)
        .filter_map(|(h, r)| {
            let (l1, _, (ux, uy)) = eigen2(*h);
            let r1 = ux * r.0 + uy * r.1;
            (l1 > 0.0).then_some((l1, r1 * r1))
        })
        .collect();
    let median_q2 = |sig: f64| {
        let mut q: Vec<f64> = strong
            .iter()
            .map(|(l1, r2)| r2 / (1.0 / l1 + sig * sig))
            .collect();
        q.sort_by(f64::total_cmp);
        q.get(q.len() / 2).copied().unwrap_or(0.0)
    };
    if median_q2(FLOOR_PX) <= MEDIAN_CHI2_1 {
        return FLOOR_PX;
    }
    let (mut lo, mut hi) = (FLOOR_PX, 8.0);
    if median_q2(hi) > MEDIAN_CHI2_1 {
        return hi;
    }
    for _ in 0..40 {
        let mid = (lo * hi).sqrt();
        if median_q2(mid) > MEDIAN_CHI2_1 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    hi
}

/// The information-weighted similarity fit; only when the patches'
/// information leaves it singular, every patch gets the prior of
/// [`regular`]. Not by default: along a patch's untextured direction its
/// matched position is wherever the search started (the seed's
/// prediction), so a prior there pulls the fit toward the seed (D-076 p).
fn fit_weighted(src: &[(f64, f64)], dst: &[(f64, f64)], w: &[[f64; 3]]) -> Option<Similarity> {
    Similarity::fit(src, dst, w).or_else(|| {
        let r: Vec<[f64; 3]> = w.iter().map(|h| regular(*h)).collect();
        Similarity::fit(src, dst, &r)
    })
}

/// An isotropic prior of sigma [`PRIOR_PX`] (1080p px) on a patch's
/// information: the fallback of [`fit_weighted`] for a singular fit.
pub fn regular(h: [f64; 3]) -> [f64; 3] {
    let p = 1.0 / (PRIOR_PX * PRIOR_PX);
    [h[0] + p, h[1], h[2] + p]
}

/// The eigenvalues and the first unit eigenvector of a symmetric 2 x 2
/// matrix `[xx, xy, yy]`: `(l1, l2, (ux, uy))`, `l1 >= l2`.
pub fn eigen2(h: [f64; 3]) -> (f64, f64, (f64, f64)) {
    let tr = h[0] + h[2];
    let diff = 0.5 * (h[0] - h[2]);
    let r = diff.hypot(h[1]);
    let (l1, l2) = (0.5 * tr + r, 0.5 * tr - r);
    // Angle of the first eigenvector: tan(2 theta) = 2 xy / (xx - yy).
    let theta = 0.5 * h[1].atan2(diff);
    (l1, l2, (theta.cos(), theta.sin()))
}

/// A positive semi-definite 2 x 2 information matrix under a model error of
/// sigma `f` (px): every eigenvalue divided by `1 + f^2 l1`, `l1` the
/// largest, so the strong direction is `(1 / l1 + f^2)^-1` (the floor) and
/// the weak one keeps its share of it (D-076 s). The model error is a warp
/// that differs across the patch (shimmer, a blur unlike the reference's),
/// not white noise: its misfit along the strong direction leaks into the
/// weak one through the texture, so a weak direction's variance is about
/// `(1 + f^2 l1) / l2` px^2, not `1 / l2 + f^2`. On joint-worst's turf
/// (strong across the grass, weak along it) the weak axis's error was flat
/// over the search window wherever the information promised better than
/// about 2 px. Isotropic patches and a vanishing `f` are as before.
pub fn floored(h: [f64; 3], f: f64) -> [f64; 3] {
    let (l1, l2, (ux, uy)) = eigen2(h);
    let c = 1.0 / (1.0 + f * f * l1.max(0.0));
    let (g1, g2) = (l1.max(0.0) * c, l2.max(0.0) * c);
    // u = (ux, uy), v = (-uy, ux).
    [
        g1 * ux * ux + g2 * uy * uy,
        (g1 - g2) * ux * uy,
        g1 * uy * uy + g2 * ux * ux,
    ]
}

/// `(H^-1 + f^2 I)^-1`, per eigenvalue `l / (1 + f^2 l)`: the information
/// with the model error between patches and without the leak of
/// [`floored`], for the inlier test. A match is an inlier when its
/// displacement agrees with the fit as its own information and that error
/// say; a weak direction off by its leak is matching error, which the fit
/// weights down and the shimmer field must not take as shimmer (with the
/// leak in the test the patches the shimmer is measured on gained such
/// patches, and at a 20 px length below the resolution the displacement
/// read 1.04 px for 0.75; D-076 s).
pub fn floored_isotropic(h: [f64; 3], f: f64) -> [f64; 3] {
    let (l1, l2, (ux, uy)) = eigen2(h);
    let g = |l: f64| l.max(0.0) / (1.0 + f * f * l.max(0.0));
    let (g1, g2) = (g(l1), g(l2));
    [
        g1 * ux * ux + g2 * uy * uy,
        (g1 - g2) * ux * uy,
        g1 * uy * uy + g2 * ux * ux,
    ]
}

/// `sqrt(e' H e)` (0 for a negative rounding).
fn normalised(h: &[f64; 3], r: (f64, f64)) -> f64 {
    (r.0 * (h[0] * r.0 + h[1] * r.1) + r.1 * (h[1] * r.0 + h[2] * r.1))
        .max(0.0)
        .sqrt()
}

/// Why a frame did not register.
#[derive(Clone, Debug, PartialEq)]
pub enum Refusal {
    TooFewPatches(usize),
    TooFewInliers(usize),
    TooFewQuadrants(usize),
    Residual(f64),
    NoFit,
}

impl Refusal {
    pub fn reason(&self) -> String {
        match self {
            Refusal::TooFewPatches(n) => format!("{n} patches matched (search failed)"),
            Refusal::TooFewInliers(n) => format!("{n} inliers < {MIN_INLIERS}"),
            Refusal::TooFewQuadrants(n) => format!("inliers in {n} quadrants < {MIN_QUADRANTS}"),
            Refusal::Residual(r) => format!("residual {r:.2} px > {MAX_RESIDUAL_PX} px"),
            Refusal::NoFit => "singular fit".into(),
        }
    }
}

/// A registered frame against one reference.
#[derive(Clone, Debug, PartialEq)]
pub struct Registration {
    pub sim: Similarity,
    pub matches: Vec<Match>,
    /// Per match: inlier or not.
    pub inlier: Vec<bool>,
    pub inliers: usize,
    pub quadrants: usize,
    /// Inlier residual RMS (2D, 1080p px) of the 4-parameter fit, each patch
    /// weighted by its information (`sqrt(sum e'He / sum (tr H / 2))`).
    pub residual_px: f64,
    /// The same inliers' unweighted 4- and 8-parameter residual RMS.
    pub rms4_px: f64,
    pub rms8_px: Option<f64>,
    pub median_ncc: f64,
    /// Patches whose window lay inside the frame in the last round.
    pub attempted: usize,
    /// Per match, the final fit weight (information, 1080p px).
    pub weights: Vec<[f64; 3]>,
    /// The fit's model-error sigma (1080p px).
    pub model_sigma_px: f64,
}

/// A reference frame: its pyramid and patches.
#[derive(Clone, Debug)]
pub struct Reference {
    pub frame: u32,
    pub pyr: Pyramid,
    pub patches: Vec<Patch>,
    pub anchors: Vec<usize>,
}

/// Grid of the anchors (cells across x and y).
pub const ANCHOR_GRID: (usize, usize) = (12, 7);
/// Dense patches need texture at least this many times a patch's noise.
pub const MIN_STRENGTH: f64 = 2.0;

impl Reference {
    pub fn new(frame: u32, pyr: Pyramid) -> Reference {
        let w = pyr.base().w;
        let margin = patch_half(w) + 2;
        let patches = select_patches(&pyr, margin, MIN_STRENGTH);
        let anchors = anchors(&patches, w, pyr.base().h, ANCHOR_GRID.0, ANCHOR_GRID.1);
        Reference {
            frame,
            pyr,
            patches,
            anchors,
        }
    }
}

/// Runs `f(i)` for `i in 0..n` over `threads` threads in fixed chunks; the
/// results are in index order, whatever the thread count.
pub fn par_map<T: Send, F: Fn(usize) -> T + Sync>(n: usize, threads: usize, f: F) -> Vec<T> {
    let threads = threads.clamp(1, 64).min(n.max(1));
    if threads <= 1 {
        return (0..n).map(f).collect();
    }
    let chunk = n.div_ceil(threads);
    let f = &f;
    let mut parts: Vec<Vec<T>> = Vec::new();
    std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|t| {
                s.spawn(move || {
                    (t * chunk..((t + 1) * chunk).min(n))
                        .map(f)
                        .collect::<Vec<T>>()
                })
            })
            .collect();
        for h in handles {
            if let Ok(v) = h.join() {
                parts.push(v);
            }
        }
    });
    parts.into_iter().flatten().collect()
}

/// Dense rounds of [`register_with`]: at least two, then until the fit moves
/// less than [`SETTLED_PX`] (1080p px, plus 1000 times the scale change), at
/// most this many.
pub const MAX_ROUNDS: usize = 4;
pub const SETTLED_PX: f64 = 0.01;

/// Search settings for one registration: the pyramid level and radius of
/// the anchors' integer search.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SearchPlan {
    pub level: usize,
    pub radius: isize,
}

impl SearchPlan {
    /// A seed good to about `uncertainty_px` raster px.
    pub fn for_uncertainty(uncertainty_px: f64, levels: usize) -> SearchPlan {
        let mut level = 0usize;
        let mut r = uncertainty_px.max(1.0);
        while r > 6.0 && level + 1 < levels {
            level += 1;
            r /= 2.0;
        }
        SearchPlan {
            level,
            radius: (r.ceil() as isize + 1).clamp(2, 12),
        }
    }
}

/// Registers `frame` to `reference` from `seed`: the anchors' coarse-to-
/// fine search, a robust fit, then rounds of every patch refined at the
/// current fit with a small local search and a robust fit, until the fit
/// settles ([`MAX_ROUNDS`]).
pub fn register(
    reference: &Reference,
    frame: &Pyramid,
    seed: &Similarity,
    plan: SearchPlan,
    threads: usize,
) -> Result<Registration, Refusal> {
    register_with(reference, frame, seed, plan, threads, MIN_QUADRANTS)
}

/// [`register`] with a quadrant rule of `min_quadrants` (1 relates two
/// references that overlap only in part).
pub fn register_with(
    reference: &Reference,
    frame: &Pyramid,
    seed: &Similarity,
    plan: SearchPlan,
    threads: usize,
    min_quadrants: usize,
) -> Result<Registration, Refusal> {
    let w = reference.pyr.base().w;
    let k = 1920.0 / w as f64;
    let rp = &reference.pyr;
    // Anchors: coarse-to-fine integer search.
    let found: Vec<Option<Match>> = par_map(reference.anchors.len(), threads, |ai| {
        let pi = reference.anchors[ai];
        let p = reference.patches[pi];
        let x0 = (p.x as f64, p.y as f64);
        let mut level = plan
            .level
            .min(rp.levels.len() - 1)
            .min(frame.levels.len() - 1);
        let mut start = (0.0, 0.0);
        let mut radius = plan.radius;
        let mut score;
        loop {
            let (d, c) = search(rp, frame, seed, k, x0, level, radius, start)?;
            start = d;
            score = c;
            if level == 0 {
                break;
            }
            level -= 1;
            radius = 2;
        }
        if score < MIN_NCC {
            return None;
        }
        let (d, info, c) = refine(rp, frame, seed, k, x0, start)?;
        let (mx, my) = apply_px(seed, k, x0.0 + d.0, x0.1 + d.1);
        Some(Match {
            patch: pi,
            x0,
            m: (mx, my),
            info: info_to_frame(info, seed),
            ncc: c,
        })
    });
    let anchors: Vec<Match> = found.into_iter().flatten().collect();
    if anchors.len() < 6 {
        return Err(Refusal::TooFewPatches(anchors.len()));
    }
    let Some(RobustFit { mut sim, .. }) = robust_fit(&anchors, k) else {
        return Err(Refusal::NoFit);
    };
    let mut matches = Vec::new();
    let mut attempted = 0;
    for round in 0..MAX_ROUNDS {
        let radius = if round == 0 { 2 } else { 1 };
        let s = sim;
        let found: Vec<(bool, Option<Match>)> = par_map(reference.patches.len(), threads, |pi| {
            let p = reference.patches[pi];
            let x0 = (p.x as f64, p.y as f64);
            let Some((d, c)) = search(rp, frame, &s, k, x0, 0, radius, (0.0, 0.0)) else {
                return (false, None);
            };
            if c < 0.2 {
                return (true, None);
            }
            let Some((d, info, c)) = refine(rp, frame, &s, k, x0, d) else {
                return (true, None);
            };
            let (mx, my) = apply_px(&s, k, x0.0 + d.0, x0.1 + d.1);
            (
                true,
                Some(Match {
                    patch: pi,
                    x0,
                    m: (mx, my),
                    info: info_to_frame(info, &s),
                    ncc: c,
                }),
            )
        });
        attempted = found.iter().filter(|f| f.0).count();
        matches = found
            .into_iter()
            .filter_map(|f| f.1)
            .filter(|m| m.ncc >= MIN_NCC)
            .collect();
        if matches.len() < MIN_INLIERS {
            return Err(Refusal::TooFewInliers(matches.len()));
        }
        sim = robust_fit(&matches, k).ok_or(Refusal::NoFit)?.sim;
        // Until the fit settles: the patches' searches start where the
        // previous fit put them.
        let change = (sim.tx - s.tx).abs() + (sim.ty - s.ty).abs() + 1e3 * (sim.a - s.a).abs();
        if round >= 1 && change < SETTLED_PX {
            break;
        }
    }
    let RobustFit {
        sim,
        sigma: model_sigma_px,
        norm,
        weights,
    } = robust_fit(&matches, k).ok_or(Refusal::NoFit)?;
    let inlier: Vec<bool> = norm.iter().map(|q| *q <= INLIER_SIGMAS).collect();
    let inliers = inlier.iter().filter(|b| **b).count();
    let (rh, rw) = (rp.base().h as f64, w as f64);
    let mut quad = [false; 4];
    let (mut num, mut den) = (0.0, 0.0);
    let mut nccs = Vec::new();
    let mut src = Vec::new();
    let mut dst = Vec::new();
    for (m, ok) in matches.iter().zip(&inlier) {
        if !ok {
            continue;
        }
        let q = usize::from(m.x0.0 >= rw / 2.0) + 2 * usize::from(m.x0.1 >= rh / 2.0);
        quad[q] = true;
        let (x, y) = sim.apply(m.x0.0 * k, m.x0.1 * k);
        // Information-weighted: a patch counts along the directions it
        // constrains (a line only across itself).
        let (ex, ey) = (m.m.0 * k - x, m.m.1 * k - y);
        let h = [
            m.info[0] / (k * k),
            m.info[1] / (k * k),
            m.info[2] / (k * k),
        ];
        num += ex * (h[0] * ex + h[1] * ey) + ey * (h[1] * ex + h[2] * ey);
        den += 0.5 * (h[0] + h[2]);
        nccs.push(m.ncc);
        src.push((m.x0.0 * k, m.x0.1 * k));
        dst.push((m.m.0 * k, m.m.1 * k));
    }
    let quadrants = quad.iter().filter(|b| **b).count();
    // 2D RMS: sqrt(sum e'He / sum (tr H / 2)); for isotropic H the plain
    // 2D RMS of the inliers.
    let residual_px = if den > 0.0 {
        (num / den).sqrt()
    } else {
        f64::INFINITY
    };
    nccs.sort_by(f64::total_cmp);
    let median_ncc = nccs.get(nccs.len() / 2).copied().unwrap_or(0.0);
    if inliers < MIN_INLIERS {
        return Err(Refusal::TooFewInliers(inliers));
    }
    if quadrants < min_quadrants {
        return Err(Refusal::TooFewQuadrants(quadrants));
    }
    if residual_px > MAX_RESIDUAL_PX {
        return Err(Refusal::Residual(residual_px));
    }
    let rms4 = Similarity::fit_plain(&src, &dst).map_or(f64::NAN, |s| rms(&s, &src, &dst));
    let rms8 = projective_rms(&src, &dst);
    Ok(Registration {
        sim,
        matches,
        inlier,
        inliers,
        quadrants,
        residual_px,
        rms4_px: rms4,
        rms8_px: rms8,
        median_ncc,
        attempted,
        weights,
        model_sigma_px,
    })
}

fn rms(s: &Similarity, src: &[(f64, f64)], dst: &[(f64, f64)]) -> f64 {
    let n = src.len().max(1) as f64;
    (src.iter()
        .zip(dst)
        .map(|(p, q)| {
            let (x, y) = s.apply(p.0, p.1);
            (q.0 - x).powi(2) + (q.1 - y).powi(2)
        })
        .sum::<f64>()
        / n)
        .sqrt()
}

/// The 8-parameter projective fit (the diagnostic; type names avoid the
/// words `notele-core` owns): linear least squares on `h33 = 1` in
/// coordinates centred on the frame and scaled by 1000, then the RMS of
/// the true reprojection residual.
pub fn projective_rms(src: &[(f64, f64)], dst: &[(f64, f64)]) -> Option<f64> {
    if src.len() < 8 {
        return None;
    }
    let c = (960.0, 540.0);
    let s = 1.0 / 1000.0;
    let mut nm = vec![vec![0.0; 8]; 8];
    let mut rhs = vec![0.0; 8];
    for (p, q) in src.iter().zip(dst) {
        let (x, y) = ((p.0 - c.0) * s, (p.1 - c.1) * s);
        let (u, v) = ((q.0 - c.0) * s, (q.1 - c.1) * s);
        let rows = [
            ([x, y, 1.0, 0.0, 0.0, 0.0, -u * x, -u * y], u),
            ([0.0, 0.0, 0.0, x, y, 1.0, -v * x, -v * y], v),
        ];
        for (r, b) in rows {
            for i in 0..8 {
                for j in 0..8 {
                    nm[i][j] += r[i] * r[j];
                }
                rhs[i] += r[i] * b;
            }
        }
    }
    let h = solve_n(&mut nm, &mut rhs)?;
    let mut sq = 0.0;
    for (p, q) in src.iter().zip(dst) {
        let (x, y) = ((p.0 - c.0) * s, (p.1 - c.1) * s);
        let den = h[6] * x + h[7] * y + 1.0;
        let u = (h[0] * x + h[1] * y + h[2]) / den / s + c.0;
        let v = (h[3] * x + h[4] * y + h[5]) / den / s + c.1;
        sq += (q.0 - u).powi(2) + (q.1 - v).powi(2);
    }
    Some((sq / src.len() as f64).sqrt())
}
