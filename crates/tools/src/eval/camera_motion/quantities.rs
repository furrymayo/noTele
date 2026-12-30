//! The measured quantities of the camera-motion report (card MB-06a;
//! docs/ACCEPTANCE.md §11.4), from the registered trajectory, the
//! segmentation and the patch residuals. Pure functions.
//!
//! **Holds.** A hold's frames are expressed against its first frame: the
//! aim offset `(x, y)` (px, x right, y down) and `ln` of the scale. Per
//! axis the hold is fitted with `c + D m((t - t0) / T) + a cos(w t) + b
//! sin(w t)`, `m` the raised cosine clamped to [0, 1], `(t0, T)` shared by
//! both axes and found by grid search (t0 from 0.25 s before the hold to its
//! end, T from 0.25 s to the hold plus 0.5 s, at least 3/4 of the move
//! inside the hold), plus sinusoids spread over the shake band (below).
//! The move is kept only if it lowers the residual by at least
//! [`MOVE_SIGNIFICANCE`] residual variances (else the drift is 0). The
//! correction is the move: drift `|D|`, peak rate `pi |D| / (2 T)`. The scale is fitted with a ramp clamped to [0, 1] between two
//! searched times (up to 0.2 s outside the hold): the creep is the ramp's
//! whole width change. The shake
//! is what the move leaves: `x - c - D m`, its RMS over the hold frames and
//! its spectrum (a least-squares periodogram pooled over holds and axes:
//! per frequency, the variance a sinusoid plus a constant explains). The
//! shake band is the contiguous run about the periodogram's peak (above
//! 0.5 Hz) where the power is at least half the peak; the dominant
//! frequency is the band's power-weighted centroid. The band is found once
//! without and then twice with the band's sinusoids in the fit.
//!
//! **Framings.** A framing group's pose is its first hold's fitted start
//! (shake removed); widths and offsets between framings are measured
//! between those poses, in px of the first and in ft at the plate when a
//! scale is known. **Returns** compare a return's landing (the next hold's
//! fitted start) with the hold before it (its fitted end, creep included).
//!
//! **Shimmer** ([`shimmer_fit`]): see its documentation. **Lighting drift**
//! ([`ncc_share`]): the share of patches whose NCC at their matched place
//! is below 0.5.

use crate::synth::motion::similarity::Similarity;
use std::f64::consts::PI;

/// One hold's samples: times (s), aim offsets (px) and ln scale against the
/// hold's first frame.
#[derive(Clone, Debug, PartialEq)]
pub struct HoldSeries {
    pub t: Vec<f64>,
    pub x: Vec<f64>,
    pub y: Vec<f64>,
    pub ls: Vec<f64>,
}

impl HoldSeries {
    /// From poses (component base -> frame) of the hold's frames.
    pub fn from_poses(t: &[f64], poses: &[Similarity]) -> Option<HoldSeries> {
        let first = poses.first()?.inverse()?;
        let mut s = HoldSeries {
            t: Vec::new(),
            x: Vec::new(),
            y: Vec::new(),
            ls: Vec::new(),
        };
        for (ti, p) in t.iter().zip(poses) {
            let r = p.after(&first);
            let (x, y) = r.aim_offset()?;
            s.t.push(*ti);
            s.x.push(x);
            s.y.push(y);
            s.ls.push(r.scale().ln());
        }
        Some(s)
    }
}

/// A hold's fitted correction and shake.
#[derive(Clone, Debug, PartialEq)]
pub struct HoldFit {
    pub t0: f64,
    pub move_s: f64,
    /// Constants and move vector, px.
    pub c: (f64, f64),
    pub d: (f64, f64),
    pub drift_px: f64,
    pub peak_px_s: f64,
    /// Width change over the hold, a fraction (signed).
    pub creep: f64,
    /// ln-scale ramp: constant, change and its two times.
    pub ls_fit: (f64, f64, f64, f64),
    /// Per frame `x - c - D m` and `y - ...`, px.
    pub shake: Vec<(f64, f64)>,
}

/// The shortest correction move the hold fit considers, s: shorter moves
/// would fit shake wiggles.
pub const MIN_MOVE_S: f64 = 0.25;
/// A move is kept only if it lowers the residual sum of squares by at
/// least this many residual variances (else the drift is 0).
pub const MOVE_SIGNIFICANCE: f64 = 25.0;

fn raised(s: f64) -> f64 {
    0.5 * (1.0 - (PI * s.clamp(0.0, 1.0)).cos())
}

/// Least squares of `v ~ X beta` (columns of X), returning beta and the
/// residual sum of squares.
fn lsq(cols: &[Vec<f64>], v: &[f64]) -> Option<(Vec<f64>, f64)> {
    let p = cols.len();
    let mut a = vec![vec![0.0; p]; p];
    let mut b = vec![0.0; p];
    for i in 0..p {
        for j in 0..p {
            a[i][j] = cols[i].iter().zip(&cols[j]).map(|(x, y)| x * y).sum();
        }
        b[i] = cols[i].iter().zip(v).map(|(x, y)| x * y).sum();
    }
    // Small ridge so a degenerate column (a move outside the hold) does not
    // make the system singular.
    for (i, row) in a.iter_mut().enumerate() {
        row[i] += 1e-9 * (1.0 + row[i]);
    }
    let beta = crate::synth::motion::similarity::solve_n(&mut a, &mut b)?;
    let rss = v
        .iter()
        .enumerate()
        .map(|(k, vk)| {
            let f: f64 = (0..p).map(|i| beta[i] * cols[i][k]).sum();
            (vk - f).powi(2)
        })
        .sum();
    Some((beta, rss))
}

impl HoldFit {
    /// Fits one hold; `band` (Hz) adds the shake: sinusoids spread over the
    /// band at about one per `1 / duration` (at most 7).
    pub fn fit(s: &HoldSeries, band: Option<(f64, f64)>) -> Option<HoldFit> {
        let n = s.t.len();
        if n < 8 {
            return None;
        }
        let (ta, tb) = (s.t[0], s.t[n - 1]);
        let dur = tb - ta;
        let dt = dur / (n - 1) as f64;
        let ones = vec![1.0; n];
        let trig: Vec<Vec<f64>> = match band {
            None => Vec::new(),
            Some((lo, hi)) => {
                let nf = (((hi - lo) * dur).ceil() as usize + 1).clamp(1, 7);
                let mut cols = Vec::new();
                for i in 0..nf {
                    let f = if nf == 1 {
                        0.5 * (lo + hi)
                    } else {
                        lo + (hi - lo) * i as f64 / (nf - 1) as f64
                    };
                    let w = 2.0 * PI * f;
                    cols.push(s.t.iter().map(|t| (w * t).cos()).collect());
                    cols.push(s.t.iter().map(|t| (w * t).sin()).collect());
                }
                cols
            }
        };
        type Best = (f64, f64, f64, Vec<f64>, Vec<f64>);
        let mut best: Option<Best> = None;
        let t0_steps = ((dur + 0.25) / dt).ceil() as usize + 1;
        let t_steps = 40usize;
        for i in 0..t0_steps {
            let t0 = ta - 0.25 + i as f64 * dt;
            for j in 0..t_steps {
                let big_t =
                    MIN_MOVE_S * ((dur + 0.5) / MIN_MOVE_S).powf(j as f64 / (t_steps - 1) as f64);
                // At least 3/4 of the move lies in the hold (no moves fitted
                // to the window's edge).
                if t0 < ta - 0.25 * big_t || t0 + big_t > tb + 0.25 * big_t {
                    continue;
                }
                let m: Vec<f64> = s.t.iter().map(|t| raised((t - t0) / big_t)).collect();
                let mut cols = vec![ones.clone(), m];
                cols.extend(trig.iter().cloned());
                let (bx, rx) = lsq(&cols, &s.x)?;
                let (by, ry) = lsq(&cols, &s.y)?;
                let rss = rx + ry;
                if best.as_ref().is_none_or(|b| rss < b.0) {
                    best = Some((rss, t0, big_t, bx, by));
                }
            }
        }
        let (rss_move, t0, mut big_t, mut bx, mut by) = best?;
        // The move must earn its place: the residual drop against no move
        // at least MOVE_SIGNIFICANCE times the residual variance per sample.
        let mut null_cols = vec![ones.clone()];
        null_cols.extend(trig.iter().cloned());
        let (nx, rnx) = lsq(&null_cols, &s.x)?;
        let (ny, rny) = lsq(&null_cols, &s.y)?;
        let dof = (2 * n).saturating_sub(2 * (2 + trig.len())).max(1) as f64;
        let var = rss_move / dof;
        if rnx + rny - rss_move < MOVE_SIGNIFICANCE * var {
            big_t = dur.max(MIN_MOVE_S);
            bx = vec![nx[0], 0.0];
            by = vec![ny[0], 0.0];
        }
        let d = (bx[1], by[1]);
        let drift = d.0.hypot(d.1);
        let shake = (0..n)
            .map(|k| {
                let m = raised((s.t[k] - t0) / big_t);
                (s.x[k] - bx[0] - bx[1] * m, s.y[k] - by[0] - by[1] * m)
            })
            .collect();
        // Creep: a clamped ramp of ln scale between two searched times.
        let mut best_ls: Option<(f64, f64, f64, f64, f64)> = None;
        let steps = 16usize;
        for i in 0..=steps {
            let t1 = ta - 0.2 + (dur + 0.2) * i as f64 / steps as f64;
            for j in i + 1..=steps + 2 {
                let t2 = ta - 0.2 + (dur + 0.4) * j as f64 / (steps + 2) as f64;
                if t2 <= t1 + 1e-6 {
                    continue;
                }
                let r: Vec<f64> =
                    s.t.iter()
                        .map(|t| ((t - t1) / (t2 - t1)).clamp(0.0, 1.0))
                        .collect();
                let (b, rss) = lsq(&[ones.clone(), r], &s.ls)?;
                if best_ls.as_ref().is_none_or(|x| rss < x.0) {
                    best_ls = Some((rss, b[0], b[1], t1, t2));
                }
            }
        }
        let (_, l0, dl, t1, t2) = best_ls?;
        // The fitted ramp's whole change (its ends may lie up to 0.2 s
        // outside the hold, which the segmentation trims): width ratio = 1 /
        // scale ratio.
        let creep = (-dl).exp() - 1.0;
        Some(HoldFit {
            t0,
            move_s: big_t,
            c: (bx[0], by[0]),
            d,
            drift_px: drift,
            peak_px_s: if big_t > 0.0 {
                PI * drift / (2.0 * big_t)
            } else {
                0.0
            },
            creep,
            ls_fit: (l0, dl, t1, t2),
            shake,
        })
    }

    /// The fitted (shake-free) aim offset and ln scale at `t`, against the
    /// hold's first frame.
    pub fn at(&self, t: f64) -> (f64, f64, f64) {
        let m = raised((t - self.t0) / self.move_s);
        let (l0, dl, t1, t2) = self.ls_fit;
        let r = ((t - t1) / (t2 - t1)).clamp(0.0, 1.0);
        (
            self.c.0 + self.d.0 * m,
            self.c.1 + self.d.1 * m,
            l0 + dl * r,
        )
    }

    /// The shake RMS (2D) over the hold, px.
    pub fn shake_rms(&self) -> f64 {
        let n = self.shake.len().max(1) as f64;
        (self.shake.iter().map(|(x, y)| x * x + y * y).sum::<f64>() / n).sqrt()
    }
}

/// The pose (base -> frame) that a fitted aim offset and ln scale against
/// a hold's first pose stand for.
pub fn pose_from_fit(first: &Similarity, x: f64, y: f64, ls: f64) -> Similarity {
    let s = ls.exp();
    let r = Similarity::from_parts(s, 0.0, -s * x, -s * y);
    r.after(first)
}

/// The least-squares periodogram pooled over series: per frequency, the sum
/// over series of the variance explained by `a cos + b sin + c`, divided by
/// the total frames. Series shorter than 8 are skipped.
pub fn periodogram(series: &[(Vec<f64>, Vec<f64>)], freqs: &[f64]) -> Vec<f64> {
    let total: usize = series.iter().map(|s| s.0.len()).sum();
    freqs
        .iter()
        .map(|&f| {
            let w = 2.0 * PI * f;
            let mut ex = 0.0;
            for (t, v) in series {
                if t.len() < 8 {
                    continue;
                }
                let n = t.len() as f64;
                let mean = v.iter().sum::<f64>() / n;
                let tss: f64 = v.iter().map(|x| (x - mean).powi(2)).sum();
                let cols = vec![
                    vec![1.0; t.len()],
                    t.iter().map(|x| (w * x).cos()).collect(),
                    t.iter().map(|x| (w * x).sin()).collect(),
                ];
                if let Some((_, rss)) = lsq(&cols, v) {
                    ex += (tss - rss).max(0.0);
                }
            }
            ex / total.max(1) as f64
        })
        .collect()
}

/// The frequency of the periodogram's peak (above `min_hz`), refined by a
/// parabola through the peak and its neighbours.
pub fn peak_frequency(freqs: &[f64], power: &[f64], min_hz: f64) -> Option<f64> {
    let (i, _) = power
        .iter()
        .enumerate()
        .filter(|(i, _)| freqs[*i] >= min_hz)
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    if i == 0 || i + 1 >= power.len() {
        return Some(freqs[i]);
    }
    let (a, b, c) = (power[i - 1], power[i], power[i + 1]);
    let den = a - 2.0 * b + c;
    let off = if den.abs() > 1e-30 {
        (0.5 * (a - c) / den).clamp(-0.5, 0.5)
    } else {
        0.0
    };
    Some(freqs[i] + off * (freqs[i + 1] - freqs[i]))
}

/// The band about the periodogram's peak (above `min_hz`) where the power
/// stays at least half the peak, and its power-weighted centroid:
/// `(lo, hi, centroid)`.
pub fn peak_band(freqs: &[f64], power: &[f64], min_hz: f64) -> Option<(f64, f64, f64)> {
    let (i, &p) = power
        .iter()
        .enumerate()
        .filter(|(i, _)| freqs[*i] >= min_hz)
        .max_by(|a, b| a.1.total_cmp(b.1))?;
    if p <= 0.0 {
        return None;
    }
    let (mut a, mut b) = (i, i);
    while a > 0 && freqs[a - 1] >= min_hz && power[a - 1] >= 0.5 * p {
        a -= 1;
    }
    while b + 1 < power.len() && power[b + 1] >= 0.5 * p {
        b += 1;
    }
    let (sw, sf) = (a..=b).fold((0.0, 0.0), |(sw, sf), k| {
        (sw + power[k], sf + power[k] * freqs[k])
    });
    Some((freqs[a], freqs[b], sf / sw))
}

/// Frequencies from `lo` to `hi` in steps of `step`.
pub fn freq_grid(lo: f64, hi: f64, step: f64) -> Vec<f64> {
    let n = ((hi - lo) / step).floor() as usize + 1;
    (0..n).map(|i| lo + i as f64 * step).collect()
}

// ---------------------------------------------------------------------------
// Shimmer

/// The correlation of a patch-averaged Gaussian field (per axis): a box of
/// side `p` px averaged over both patches, `h(delta) = (1 / p^2) int_{-p}^{p}
/// (p - |s|) exp(-(delta - s)^2 / (2 L^2)) ds` (Simpson, 64 intervals).
pub fn averaged_corr(delta: f64, l: f64, p: f64) -> f64 {
    let n = 64usize;
    let hstep = 2.0 * p / n as f64;
    let f = |s: f64| (p - s.abs()) * (-(delta - s).powi(2) / (2.0 * l * l)).exp();
    let mut sum = f(-p) + f(p);
    for i in 1..n {
        let s = -p + i as f64 * hstep;
        sum += if i % 2 == 1 { 4.0 } else { 2.0 } * f(s);
    }
    sum * hstep / 3.0 / (p * p)
}

/// See [`shimmer_fit`]'s lengths.
pub const MIN_NEIGHBOUR_CORR: f64 = 0.15;

/// The shimmer fit's result.
#[derive(Clone, Debug, PartialEq)]
pub struct ShimmerFit {
    /// Total 2D RMS of the point field, px.
    pub displacement_px: f64,
    pub correlation_px: f64,
    /// Separation bins: centre (px), pairs, empirical and fitted covariance
    /// one frame apart (sum over axes, px^2).
    pub bins: Vec<(f64, usize, f64, f64)>,
    pub patches: usize,
    pub frames: usize,
}

/// The residual field of one framing: patch centres (1080p px) and, per
/// frame, each patch's residual after an unweighted similarity fit over the
/// patch set, minus the patch's temporal mean over the framing's frames.
#[derive(Clone, Debug, PartialEq)]
pub struct ResidualField {
    pub centres: Vec<(f64, f64)>,
    /// `[row][patch]`, `None` where the patch did not match.
    pub res: Vec<Vec<Option<(f64, f64)>>>,
    /// The frame index of each row (consecutive frames give the lag pairs).
    pub frames: Vec<usize>,
    /// Retained variance of the temporal-mean removal at the field's
    /// frequency (applied to the shimmer term).
    pub kappa: f64,
    /// The shimmer's temporal correlation one frame apart at the field's
    /// frequency ([`lag_correlation`]).
    pub rho1: f64,
}

/// The temporal correlation one frame (`dt`) apart of modes uniform in
/// `[0.9 f, 1.1 f]`: the mean over 11 frequencies of `cos(2 pi f dt)`.
pub fn lag_correlation(f: f64, dt: f64) -> f64 {
    (0..11)
        .map(|k| (2.0 * PI * f * (0.9 + 0.02 * k as f64) * dt).cos())
        .sum::<f64>()
        / 11.0
}

/// The retained shimmer variance after subtracting a per-patch mean over
/// the frame times `t`, for modes uniform in `[0.9 f, 1.1 f]`: the mean
/// over 11 frequencies of `1 - |mean_t exp(i 2 pi f t)|^2`.
pub fn retained_variance(t: &[f64], f: f64) -> f64 {
    if t.is_empty() {
        return 1.0;
    }
    let n = t.len() as f64;
    let mut sum = 0.0;
    for k in 0..11 {
        let fk = f * (0.9 + 0.02 * k as f64);
        let (mut c, mut s) = (0.0, 0.0);
        for ti in t {
            c += (2.0 * PI * fk * ti).cos();
            s += (2.0 * PI * fk * ti).sin();
        }
        sum += 1.0 - (c * c + s * s) / (n * n);
    }
    sum / 11.0
}

/// The hat matrix columns of an unweighted similarity fit over `centres`
/// (stacked x then y): returns `J` (2N x 4) and `(J^T J)^-1`.
type Hat = (Vec<[f64; 4]>, [[f64; 4]; 4]);

fn hat(centres: &[(f64, f64)]) -> Option<Hat> {
    let n = centres.len();
    let mut j = vec![[0.0; 4]; 2 * n];
    for (i, c) in centres.iter().enumerate() {
        let (dx, dy) = (c.0 - 960.0, c.1 - 540.0);
        j[i] = [dx, -dy, 1.0, 0.0];
        j[n + i] = [dy, dx, 0.0, 1.0];
    }
    let mut jtj = [[0.0; 4]; 4];
    for r in &j {
        for a in 0..4 {
            for b in 0..4 {
                jtj[a][b] += r[a] * r[b];
            }
        }
    }
    let mut inv = [[0.0; 4]; 4];
    for col in 0..4 {
        let mut e = [0.0; 4];
        e[col] = 1.0;
        let x = crate::synth::motion::similarity::solve4(jtj, e)?;
        for row in 0..4 {
            inv[row][col] = x[row];
        }
    }
    Some((j, inv))
}

/// `(I - H) M (I - H)^T` for symmetric `M` (2N x 2N, row-major).
fn project(m: &[f64], j: &[[f64; 4]], inv: &[[f64; 4]; 4]) -> Vec<f64> {
    let n2 = j.len();
    // K = (J^T J)^-1 J^T (4 x 2N); H = J K.
    let mut kmat = vec![[0.0; 4]; n2];
    for (c, r) in j.iter().enumerate() {
        for a in 0..4 {
            kmat[c][a] = (0..4).map(|b| inv[a][b] * r[b]).sum();
        }
    }
    // KM (4 x 2N), column c: sum_r K[a][r] M[r][c].
    let mut km = vec![[0.0; 4]; n2];
    for r in 0..n2 {
        let row = &m[r * n2..(r + 1) * n2];
        let k = kmat[r];
        for (c, v) in row.iter().enumerate() {
            if *v != 0.0 {
                for a in 0..4 {
                    km[c][a] += k[a] * v;
                }
            }
        }
    }
    // H M H^T = J (K M K^T) J^T.
    let mut kmk = [[0.0; 4]; 4];
    for c in 0..n2 {
        for a in 0..4 {
            for b in 0..4 {
                kmk[a][b] += km[c][a] * kmat[c][b];
            }
        }
    }
    let jk: Vec<[f64; 4]> = j
        .iter()
        .map(|r| {
            let mut o = [0.0; 4];
            for b in 0..4 {
                o[b] = (0..4).map(|a| r[a] * kmk[a][b]).sum();
            }
            o
        })
        .collect();
    let mut out = m.to_vec();
    for r in 0..n2 {
        for c in 0..n2 {
            let mut v = 0.0;
            for a in 0..4 {
                v += -j[r][a] * km[c][a] - j[c][a] * km[r][a] + jk[r][a] * j[c][a];
            }
            out[r * n2 + c] += v;
        }
    }
    out
}

/// Fits the shimmer to residual fields (D-073). The patch window averages
/// the field, so the model is a patch-averaged Gaussian covariance
/// ([`averaged_corr`], box of side `patch_px`) per axis, `sigma^2 g(r)`,
/// pushed through the same unweighted similarity fit the residuals came
/// from (`(I - H) S (I - H)^T`) and scaled by the temporal-mean removal's
/// retained variance (`kappa`). The empirical covariance is taken between
/// frames one apart (sum over axes, symmetrised, mean over the consecutive
/// pairs where both patches matched): the matching noise is independent
/// from frame to frame, so this covariance holds no nugget, and the model
/// carries the shimmer's own correlation one frame apart (`rho1`). Binned by
/// separation (the r = 0 bin included), `sigma^2` is fitted by non-negative
/// least squares per candidate length `L` and the best `L` wins, over
/// lengths whose correlation one patch apart is at least
/// [`MIN_NEIGHBOUR_CORR`] of its zero-lag value (shorter fields look like
/// noise to these patches). Displacement is the total 2D RMS `sqrt(2)
/// sigma`.
pub fn shimmer_fit(fields: &[ResidualField], patch_px: f64) -> Option<ShimmerFit> {
    let bin_w = patch_px.max(8.0);
    let max_r = 1200.0;
    let nb = (max_r / bin_w).ceil() as usize + 1;
    // Lengths from 8 to 400 px, keeping only those the neighbouring patches
    // can tell from the nugget: the patch-averaged correlation one patch
    // pitch away at least [`MIN_NEIGHBOUR_CORR`] of its value at zero.
    let lengths: Vec<f64> = (0..48)
        .map(|i| 8.0 * (400.0f64 / 8.0).powf(i as f64 / 47.0))
        .filter(|&l| {
            averaged_corr(patch_px, l, patch_px)
                >= MIN_NEIGHBOUR_CORR * averaged_corr(0.0, l, patch_px)
        })
        .collect();
    if lengths.is_empty() {
        return None;
    }
    // Per bin: pairs, empirical sum; per L per bin: model shimmer sum,
    // nugget sum.
    let mut pairs = vec![0usize; nb];
    let mut emp = vec![0.0; nb];
    let mut mod_s = vec![vec![0.0; nb]; lengths.len()];
    let mut patches = 0;
    let mut frames = 0;
    for f in fields {
        let n = f.centres.len();
        if n < 8 || f.res.len() < 4 {
            continue;
        }
        patches += n;
        frames += f.res.len();
        let (j, inv) = hat(&f.centres)?;
        let n2 = 2 * n;
        // Empirical covariance per pair one frame apart (symmetrised): the
        // matching noise is independent between frames, so it has no
        // nugget there.
        let mut cov = vec![0.0; n * n];
        let mut cnt = vec![0usize; n * n];
        for t in 1..f.res.len() {
            if f.frames[t] != f.frames[t - 1] + 1 {
                continue;
            }
            let (p, q) = (&f.res[t - 1], &f.res[t]);
            for a in 0..n {
                for b in a..n {
                    if let (Some(pa), Some(qb), Some(pb), Some(qa)) = (p[a], q[b], p[b], q[a]) {
                        cov[a * n + b] +=
                            0.5 * (pa.0 * qb.0 + pa.1 * qb.1 + pb.0 * qa.0 + pb.1 * qa.1);
                        cnt[a * n + b] += 1;
                    }
                }
            }
        }
        let bin_of = |a: usize, b: usize| {
            let r = (f.centres[a].0 - f.centres[b].0).hypot(f.centres[a].1 - f.centres[b].1);
            if a == b {
                Some(0)
            } else {
                let k = (r / bin_w).floor() as usize + 1;
                (k < nb).then_some(k)
            }
        };
        for a in 0..n {
            for b in a..n {
                let Some(k) = bin_of(a, b) else { continue };
                if cnt[a * n + b] < 3 {
                    continue;
                }
                let w = if a == b { 1.0 } else { 2.0 };
                pairs[k] += 1;
                emp[k] += w * cov[a * n + b] / cnt[a * n + b] as f64;
            }
        }
        for (li, &l) in lengths.iter().enumerate() {
            let mut g = vec![0.0; n2 * n2];
            for a in 0..n {
                for b in 0..n {
                    let (dx, dy) = (
                        f.centres[a].0 - f.centres[b].0,
                        f.centres[a].1 - f.centres[b].1,
                    );
                    let v = averaged_corr(dx, l, patch_px) * averaged_corr(dy, l, patch_px);
                    g[a * n2 + b] = v;
                    g[(n + a) * n2 + n + b] = v;
                }
            }
            let pg = project(&g, &j, &inv);
            for a in 0..n {
                for b in a..n {
                    let Some(k) = bin_of(a, b) else { continue };
                    if cnt[a * n + b] < 3 {
                        continue;
                    }
                    let w = if a == b { 1.0 } else { 2.0 };
                    mod_s[li][k] +=
                        w * f.kappa * f.rho1 * (pg[a * n2 + b] + pg[(n + a) * n2 + n + b]);
                }
            }
        }
    }
    if patches == 0 {
        return None;
    }
    let mut best: Option<(f64, usize, f64)> = None;
    for (li, ms) in mod_s.iter().enumerate() {
        // One non-negative variance over the bins (pair-weighted).
        let (mut ss, mut es) = (0.0, 0.0);
        for k in 0..nb {
            if pairs[k] == 0 {
                continue;
            }
            let w = 1.0 / pairs[k] as f64;
            ss += w * ms[k] * ms[k];
            es += w * emp[k] * ms[k];
        }
        let a = if ss > 1e-30 { (es / ss).max(0.0) } else { 0.0 };
        let mut rss = 0.0;
        for k in 0..nb {
            if pairs[k] == 0 {
                continue;
            }
            rss += (emp[k] - a * ms[k]).powi(2) / pairs[k] as f64;
        }
        if best.is_none_or(|x| rss < x.0) {
            best = Some((rss, li, a));
        }
    }
    let (_, li, a) = best?;
    let bins = (0..nb)
        .filter(|&k| pairs[k] > 0)
        .map(|k| {
            let centre = if k == 0 {
                0.0
            } else {
                (k as f64 - 0.5) * bin_w
            };
            let p = pairs[k] as f64;
            (centre, pairs[k], emp[k] / p, a * mod_s[li][k] / p)
        })
        .collect();
    Some(ShimmerFit {
        displacement_px: (2.0 * a).sqrt(),
        correlation_px: lengths[li],
        bins,
        patches,
        frames,
    })
}

/// Least-squares slope of `y` on `x`.
pub fn slope(x: &[f64], y: &[f64]) -> Option<f64> {
    let n = x.len();
    if n < 2 {
        return None;
    }
    let mx = x.iter().sum::<f64>() / n as f64;
    let my = y.iter().sum::<f64>() / n as f64;
    let sxx: f64 = x.iter().map(|v| (v - mx).powi(2)).sum();
    if sxx <= 0.0 {
        return None;
    }
    Some(
        x.iter()
            .zip(y)
            .map(|(a, b)| (a - mx) * (b - my))
            .sum::<f64>()
            / sxx,
    )
}
