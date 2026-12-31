//! The measured quantities of the camera-motion report (card MB-06a;
//! docs/ACCEPTANCE.md §11.4), from the registered trajectory, the
//! segmentation and the patch residuals. Pure functions.
//!
//! **Holds.** A hold's frames are expressed against its first frame: the
//! aim offset `(x, y)` (px, x right, y down) and `ln` of the scale. A
//! clip's holds are fitted together ([`fit_holds`], D-076 l): per hold a
//! constant and a raised-cosine move `D m((t - t0) / T)` (`m` clamped to
//! [0, 1], `(t0, T)` shared by both axes, t0 from 0.25 s before the hold to
//! its end, T from 0.25 s to the hold plus 0.5 s, at least 3/4 of the move
//! inside the hold, then refined about the best), and the shake as lines:
//! sinusoids of one phase over the whole clip shared by every hold, their
//! frequencies found on the clip's coherent periodogram and refined. The
//! move is kept only if it lowers the residual by at least
//! [`MOVE_SIGNIFICANCE`] residual variances (else the drift is 0), a line
//! by [`LINE_SIGNIFICANCE`]. The correction is the move: drift `|D|`, peak
//! rate `pi |D| / (2 T)`. The creep is the fitted width change across the
//! hold, from a line of ln scale over the hold (or a hinge from a searched
//! time inside it, when that is significant: a creep that starts after the
//! hold, as after the lead-in). The shake is what the move leaves
//! (`x - c - D m`), its RMS over the hold frames; its frequency is the
//! power-weighted centroid of the lines.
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
    /// The hold's sample times (its registered hold frames), s.
    pub t: Vec<f64>,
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

/// The best raised-cosine move of a hold's aim offsets `(x, y)` at times
/// `t` (both axes share `t0` and `T`, found by grid search), and whether it
/// earns its place: `(t0, T, kept)`.
fn search_move(t: &[f64], x: &[f64], y: &[f64]) -> Option<(f64, f64, bool)> {
    let n = t.len();
    let (ta, tb) = (t[0], t[n - 1]);
    let dur = tb - ta;
    let dt = dur / (n - 1) as f64;
    let ones = vec![1.0; n];
    let mut best: Option<(f64, f64, f64)> = None;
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
            let m: Vec<f64> = t.iter().map(|tk| raised((tk - t0) / big_t)).collect();
            let cols = [ones.clone(), m];
            let (_, rx) = lsq(&cols, x)?;
            let (_, ry) = lsq(&cols, y)?;
            let rss = rx + ry;
            if best.is_none_or(|b| rss < b.0) {
                best = Some((rss, t0, big_t));
            }
        }
    }
    let (rss_move, t0, big_t) = best?;
    // The move must earn its place: the residual drop against no move at
    // least MOVE_SIGNIFICANCE times the residual variance per sample.
    let (_, rnx) = lsq(std::slice::from_ref(&ones), x)?;
    let (_, rny) = lsq(std::slice::from_ref(&ones), y)?;
    let dof = (2 * n).saturating_sub(4).max(1) as f64;
    let var = rss_move / dof;
    let kept = rnx + rny - rss_move >= MOVE_SIGNIFICANCE * var;
    Some((t0, if kept { big_t } else { dur.max(MIN_MOVE_S) }, kept))
}

/// The creep of a hold (D-076 m): the change of ln scale across the hold,
/// from a least-squares line over the hold, or a hinge (constant, then a
/// line from a searched time inside the hold: a creep that starts after
/// the hold does, as after the lead-in) when the hinge lowers the residual
/// by at least [`MOVE_SIGNIFICANCE`] residual variances. The creep is the
/// fitted width change from the hold's first frame to its last; its knots
/// lie inside the hold, so nothing is extrapolated past the frames.
fn creep_fit(s: &HoldSeries) -> Option<(f64, (f64, f64, f64, f64))> {
    let n = s.t.len();
    let (ta, tb) = (s.t[0], s.t[n - 1]);
    let ones = vec![1.0; n];
    let ramp = |t1: f64| -> Vec<f64> {
        s.t.iter()
            .map(|t| ((t - t1) / (tb - t1)).clamp(0.0, 1.0))
            .collect()
    };
    let (b, rss_line) = lsq(&[ones.clone(), ramp(ta)], &s.ls)?;
    let mut best = (rss_line, b[0], b[1], ta);
    // Knots at every frame but the last three.
    for &t1 in s.t.iter().take(n.saturating_sub(3)).skip(1) {
        let (b, rss) = lsq(&[ones.clone(), ramp(t1)], &s.ls)?;
        if rss < best.0 {
            best = (rss, b[0], b[1], t1);
        }
    }
    let dof = n.saturating_sub(3).max(1) as f64;
    if rss_line - best.0 < MOVE_SIGNIFICANCE * best.0 / dof {
        best = (rss_line, b[0], b[1], ta);
    }
    let (_, l0, dl, t1) = best;
    // Width ratio = 1 / scale ratio.
    Some(((-dl).exp() - 1.0, (l0, dl, t1, tb)))
}

impl HoldFit {
    /// A hold's fit from its move and its (shake-free) constants: the shake
    /// is what the move leaves.
    fn assemble(
        s: &HoldSeries,
        t0: f64,
        big_t: f64,
        c: (f64, f64),
        d: (f64, f64),
    ) -> Option<HoldFit> {
        let drift = d.0.hypot(d.1);
        let shake = (0..s.t.len())
            .map(|k| {
                let m = raised((s.t[k] - t0) / big_t);
                (s.x[k] - c.0 - d.0 * m, s.y[k] - c.1 - d.1 * m)
            })
            .collect();
        let (creep, ls_fit) = creep_fit(s)?;
        Some(HoldFit {
            t0,
            move_s: big_t,
            c,
            d,
            drift_px: drift,
            peak_px_s: if big_t > 0.0 {
                PI * drift / (2.0 * big_t)
            } else {
                0.0
            },
            creep,
            ls_fit,
            shake,
            t: s.t.clone(),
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

/// The shake's lines lie within this factor of its strongest line's
/// frequency (the band).
pub const BAND_FACTOR: f64 = 1.25;
/// A shake line is kept when it lowers the clip's residual by at least
/// this many residual variances.
pub const LINE_SIGNIFICANCE: f64 = 25.0;
/// At most this many lines model a clip's shake.
pub const MAX_SHAKE_LINES: usize = 16;
/// The local search of [`fit_holds`] makes at most this many passes.
pub const SHAKE_PASSES: usize = 40;
/// A line's frequency is refined in steps of this, Hz.
pub const LINE_STEP_HZ: f64 = 0.002;
/// Lines stay at least this share of the clip's resolution (1 / span)
/// apart: two lines closer than that are one line split in two, with
/// large opposite amplitudes.
pub const LINE_MIN_SEPARATION: f64 = 0.5;

/// One hold's move and its columns.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Move {
    t0: f64,
    big_t: f64,
    kept: bool,
}

impl Move {
    fn cols(&self, t: &[f64]) -> Vec<Vec<f64>> {
        let mut c = vec![vec![1.0; t.len()]];
        if self.kept {
            c.push(
                t.iter()
                    .map(|tk| raised((tk - self.t0) / self.big_t))
                    .collect(),
            );
        }
        c
    }
}

/// A clip's holds stacked: times, aim offsets and each hold's first row.
struct Stack {
    t: Vec<f64>,
    x: Vec<f64>,
    y: Vec<f64>,
    offsets: Vec<usize>,
}

impl Stack {
    fn new(series: &[&HoldSeries]) -> Stack {
        let mut st = Stack {
            t: Vec::new(),
            x: Vec::new(),
            y: Vec::new(),
            offsets: Vec::new(),
        };
        for s in series {
            st.offsets.push(st.t.len());
            st.t.extend(&s.t);
            st.x.extend(&s.x);
            st.y.extend(&s.y);
        }
        st
    }

    /// Every hold's constant and move columns (hold `skip`'s move left
    /// out), zero outside the hold.
    fn hold_cols(
        &self,
        series: &[&HoldSeries],
        moves: &[Move],
        skip: Option<usize>,
    ) -> Vec<Vec<f64>> {
        let mut cols = Vec::new();
        for (g, (s, m)) in series.iter().zip(moves).enumerate() {
            for (ci, c) in m.cols(&s.t).into_iter().enumerate() {
                if skip == Some(g) && ci == 1 {
                    continue;
                }
                let mut col = vec![0.0; self.t.len()];
                col[self.offsets[g]..self.offsets[g] + s.t.len()].copy_from_slice(&c);
                cols.push(col);
            }
        }
        cols
    }

    fn line_cols(&self, lines: &[f64]) -> Vec<Vec<f64>> {
        let mut cols = Vec::new();
        for &f in lines {
            let w = 2.0 * PI * f;
            cols.push(self.t.iter().map(|t| (w * t).cos()).collect());
            cols.push(self.t.iter().map(|t| (w * t).sin()).collect());
        }
        cols
    }
}

/// The variance (sum of squares over both axes) a clip-wide sinusoid at
/// `f` explains in the residuals `rx`, `ry` of the orthonormal basis `q`.
fn line_gain(q: &[Vec<f64>], rx: &[f64], ry: &[f64], t: &[f64], f: f64) -> f64 {
    let w = 2.0 * PI * f;
    let c = project_off(q, &t.iter().map(|t| (w * t).cos()).collect::<Vec<_>>());
    let s = project_off(q, &t.iter().map(|t| (w * t).sin()).collect::<Vec<_>>());
    let dot = |a: &[f64], b: &[f64]| a.iter().zip(b).map(|(x, y)| x * y).sum::<f64>();
    let a = [[dot(&c, &c), dot(&c, &s)], [dot(&c, &s), dot(&s, &s)]];
    let det = a[0][0] * a[1][1] - a[0][1] * a[1][0];
    if det.abs() <= 1e-12 * (a[0][0] * a[1][1]).abs().max(1e-300) {
        return 0.0;
    }
    let quad = |r: &[f64]| {
        let b = [dot(&c, r), dot(&s, r)];
        (a[1][1] * b[0] * b[0] - 2.0 * a[0][1] * b[0] * b[1] + a[0][0] * b[1] * b[1]) / det
    };
    (quad(rx) + quad(ry)).max(0.0)
}

/// The coherent periodogram of a clip's holds: per frequency, the
/// variance a clip-wide sinusoid explains beyond each hold's constant and
/// move, both axes, per frame.
fn coherent_power(series: &[&HoldSeries], st: &Stack, moves: &[Move], freqs: &[f64]) -> Vec<f64> {
    let q = basis(&st.hold_cols(series, moves, None));
    let (rx, ry) = (project_off(&q, &st.x), project_off(&q, &st.y));
    freqs
        .iter()
        .map(|&f| line_gain(&q, &rx, &ry, &st.t, f) / st.t.len().max(1) as f64)
        .collect()
}

/// The lines' search (D-076 l): the shake as lines, frequencies on `freqs`
/// (at or above 0.5 Hz; after the first, within [`BAND_FACTOR`] of it, at
/// least [`LINE_MIN_SEPARATION`] / span from each other) refined in
/// [`LINE_STEP_HZ`] steps within one grid step.
struct Lines<'a> {
    series: &'a [&'a HoldSeries],
    st: &'a Stack,
    freqs: &'a [f64],
    step: f64,
    sep: f64,
    window: Option<(f64, f64)>,
}

impl Lines<'_> {
    /// The residuals of every hold term and `lines`: basis, x, y and RSS.
    fn residuals(&self, moves: &[Move], lines: &[f64]) -> (Vec<Vec<f64>>, Vec<f64>, Vec<f64>, f64) {
        let mut cols = self.st.hold_cols(self.series, moves, None);
        cols.extend(self.st.line_cols(lines));
        let q = basis(&cols);
        let (rx, ry) = (project_off(&q, &self.st.x), project_off(&q, &self.st.y));
        let rss = rx.iter().chain(&ry).map(|v| v * v).sum();
        (q, rx, ry, rss)
    }

    fn allowed(&self, f: f64, others: &[f64]) -> bool {
        f >= 0.5
            && self.window.is_none_or(|(a, b)| f >= a && f <= b)
            && others.iter().all(|o| (f - o).abs() >= self.sep)
    }

    /// The best frequency within one grid step of `at`: `(gain, f)`.
    fn refine(
        &self,
        q: &[Vec<f64>],
        rx: &[f64],
        ry: &[f64],
        at: f64,
        others: &[f64],
    ) -> (f64, f64) {
        let k = (self.step / LINE_STEP_HZ).ceil() as i64;
        let mut best = (line_gain(q, rx, ry, &self.st.t, at), at);
        for i in -k..=k {
            let f = at + i as f64 * LINE_STEP_HZ;
            if !self.allowed(f, others) {
                continue;
            }
            let g = line_gain(q, rx, ry, &self.st.t, f);
            if g > best.0 {
                best = (g, f);
            }
        }
        best
    }

    /// The strongest new line and its gain.
    fn best_new(&self, moves: &[Move], lines: &[f64]) -> Option<(f64, f64, f64)> {
        let (q, rx, ry, rss) = self.residuals(moves, lines);
        let (_, f) = self
            .freqs
            .iter()
            .filter(|&&f| self.allowed(f, lines))
            .map(|&f| (line_gain(&q, &rx, &ry, &self.st.t, f), f))
            .max_by(|a, b| a.0.total_cmp(&b.0))?;
        let (gain, f) = self.refine(&q, &rx, &ry, f, lines);
        Some((gain, f, rss))
    }

    /// Each line's frequency refined with the others in the model.
    fn refine_all(&self, moves: &[Move], lines: &mut [f64]) {
        for i in 0..lines.len() {
            let others: Vec<f64> = (0..lines.len())
                .filter(|&j| j != i)
                .map(|j| lines[j])
                .collect();
            let (q, rx, ry, _) = self.residuals(moves, &others);
            lines[i] = self.refine(&q, &rx, &ry, lines[i], &others).1;
        }
    }

    fn dof(&self, moves: &[Move], lines: &[f64]) -> f64 {
        let p: usize =
            moves.iter().map(|m| 1 + usize::from(m.kept)).sum::<usize>() + 2 * lines.len();
        (2 * self.st.t.len()).saturating_sub(2 * p).max(1) as f64
    }
}

/// The joint fit of a clip's holds: each hold's constant and move vector
/// and one set of shake sinusoids shared by every hold, per axis. Returns
/// per hold `(c, D)` and the fitted shake at every hold frame.
type Joint = (
    Vec<((f64, f64), (f64, f64))>,
    Vec<Vec<(f64, f64)>>,
    Vec<f64>,
);

fn joint_fit(series: &[&HoldSeries], moves: &[Move], trig_hz: &[f64]) -> Option<Joint> {
    let total: usize = series.iter().map(|s| s.t.len()).sum();
    let mut cols: Vec<Vec<f64>> = Vec::new();
    let mut slots: Vec<(usize, bool)> = Vec::new();
    let mut offset = 0;
    for (h, (s, m)) in series.iter().zip(moves).enumerate() {
        for (ci, c) in m.cols(&s.t).into_iter().enumerate() {
            let mut col = vec![0.0; total];
            col[offset..offset + s.t.len()].copy_from_slice(&c);
            cols.push(col);
            slots.push((h, ci == 1));
        }
        offset += s.t.len();
    }
    let ts: Vec<f64> = series.iter().flat_map(|s| s.t.iter().copied()).collect();
    let first_trig = cols.len();
    for &f in trig_hz {
        let w = 2.0 * PI * f;
        cols.push(ts.iter().map(|t| (w * t).cos()).collect());
        cols.push(ts.iter().map(|t| (w * t).sin()).collect());
    }
    let xs: Vec<f64> = series.iter().flat_map(|s| s.x.iter().copied()).collect();
    let ys: Vec<f64> = series.iter().flat_map(|s| s.y.iter().copied()).collect();
    let (bx, _) = lsq(&cols, &xs)?;
    let (by, _) = lsq(&cols, &ys)?;
    let mut cd = vec![((0.0, 0.0), (0.0, 0.0)); series.len()];
    for (k, &(h, is_move)) in slots.iter().enumerate() {
        if is_move {
            cd[h].1 = (bx[k], by[k]);
        } else {
            cd[h].0 = (bx[k], by[k]);
        }
    }
    // Each line's power: the squared amplitudes of both axes.
    let amp: Vec<f64> = (0..trig_hz.len())
        .map(|i| {
            let (c, s) = (first_trig + 2 * i, first_trig + 2 * i + 1);
            bx[c] * bx[c] + bx[s] * bx[s] + by[c] * by[c] + by[s] * by[s]
        })
        .collect();
    let mut shake = Vec::with_capacity(series.len());
    let mut row = 0;
    for s in series {
        let mut v = Vec::with_capacity(s.t.len());
        for _ in 0..s.t.len() {
            let (mut gx, mut gy) = (0.0, 0.0);
            for c in first_trig..cols.len() {
                gx += bx[c] * cols[c][row];
                gy += by[c] * cols[c][row];
            }
            v.push((gx, gy));
            row += 1;
        }
        shake.push(v);
    }
    Some((cd, shake, amp))
}

/// An orthonormal basis of the span of `cols` (modified Gram-Schmidt;
/// columns already in the span are dropped).
fn basis(cols: &[Vec<f64>]) -> Vec<Vec<f64>> {
    let mut q: Vec<Vec<f64>> = Vec::with_capacity(cols.len());
    for c in cols {
        let n0 = c.iter().map(|v| v * v).sum::<f64>().sqrt();
        if n0 <= 0.0 {
            continue;
        }
        let mut v = c.clone();
        for _ in 0..2 {
            for b in &q {
                let d: f64 = b.iter().zip(&v).map(|(a, x)| a * x).sum();
                for (x, a) in v.iter_mut().zip(b) {
                    *x -= d * a;
                }
            }
        }
        let n = v.iter().map(|x| x * x).sum::<f64>().sqrt();
        if n > 1e-9 * n0 {
            for x in &mut v {
                *x /= n;
            }
            q.push(v);
        }
    }
    q
}

/// `v` minus its projection on the orthonormal `q`.
fn project_off(q: &[Vec<f64>], v: &[f64]) -> Vec<f64> {
    let mut r = v.to_vec();
    for b in q {
        let d: f64 = b.iter().zip(&r).map(|(a, x)| a * x).sum();
        for (x, a) in r.iter_mut().zip(b) {
            *x -= d * a;
        }
    }
    r
}

/// Hold `h`'s best move with everything else of the joint model refitted
/// for each candidate (every hold's constant, the other holds' moves and
/// the shake sinusoids): the exact coordinate step of the joint least
/// squares. Candidates as [`search_move`]; the move is kept when it lowers
/// the clip's residual by at least [`MOVE_SIGNIFICANCE`] residual
/// variances.
fn joint_move(series: &[&HoldSeries], moves: &[Move], trig_hz: &[f64], h: usize) -> Option<Move> {
    let total: usize = series.iter().map(|s| s.t.len()).sum();
    let mut offsets = Vec::with_capacity(series.len());
    let mut off = 0;
    for s in series {
        offsets.push(off);
        off += s.t.len();
    }
    let mut cols: Vec<Vec<f64>> = Vec::new();
    for (g, (s, m)) in series.iter().zip(moves).enumerate() {
        for (ci, c) in m.cols(&s.t).into_iter().enumerate() {
            if g == h && ci >= 1 {
                continue;
            }
            let mut col = vec![0.0; total];
            col[offsets[g]..offsets[g] + s.t.len()].copy_from_slice(&c);
            cols.push(col);
        }
    }
    let ts: Vec<f64> = series.iter().flat_map(|s| s.t.iter().copied()).collect();
    for &f in trig_hz {
        let w = 2.0 * PI * f;
        cols.push(ts.iter().map(|t| (w * t).cos()).collect());
        cols.push(ts.iter().map(|t| (w * t).sin()).collect());
    }
    let q = basis(&cols);
    let xs: Vec<f64> = series.iter().flat_map(|s| s.x.iter().copied()).collect();
    let ys: Vec<f64> = series.iter().flat_map(|s| s.y.iter().copied()).collect();
    let (rx, ry) = (project_off(&q, &xs), project_off(&q, &ys));
    let rss_null: f64 = rx.iter().chain(&ry).map(|v| v * v).sum();
    let s = series[h];
    let (o, n) = (offsets[h], s.t.len());
    let (ta, tb) = (s.t[0], s.t[n - 1]);
    let dur = tb - ta;
    let dt = dur / (n - 1) as f64;
    // Only the basis rows of this hold meet a candidate column.
    let qh: Vec<&[f64]> = q.iter().map(|b| &b[o..o + n]).collect();
    let t_steps = 40usize;
    let ratio = ((dur + 0.5) / MIN_MOVE_S).powf(1.0 / (t_steps - 1) as f64);
    let mut m = vec![0.0; n];
    let mut gain = |t0: f64, big_t: f64| -> Option<f64> {
        // At least 3/4 of the move lies in the hold.
        if big_t < MIN_MOVE_S || t0 < ta - 0.25 * big_t || t0 + big_t > tb + 0.25 * big_t {
            return None;
        }
        for (mk, tk) in m.iter_mut().zip(&s.t) {
            *mk = raised((tk - t0) / big_t);
        }
        let mm: f64 = m.iter().map(|v| v * v).sum();
        let aa: f64 = qh
            .iter()
            .map(|b| {
                let a: f64 = b.iter().zip(&m).map(|(x, y)| x * y).sum();
                a * a
            })
            .sum();
        let den = mm - aa;
        if den <= 1e-9 * mm {
            return None;
        }
        let mr: f64 = m.iter().zip(&rx[o..o + n]).map(|(a, b)| a * b).sum();
        let my: f64 = m.iter().zip(&ry[o..o + n]).map(|(a, b)| a * b).sum();
        Some((mr * mr + my * my) / den)
    };
    // The current move is a candidate, so a pass never raises the RSS.
    let mut best: Option<(f64, f64, f64)> = None;
    if moves[h].kept
        && let Some(red) = gain(moves[h].t0, moves[h].big_t)
    {
        best = Some((red, moves[h].t0, moves[h].big_t));
    }
    let t0_steps = ((dur + 0.25) / dt).ceil() as usize + 1;
    for i in 0..t0_steps {
        let t0 = ta - 0.25 + i as f64 * dt;
        for j in 0..t_steps {
            let big_t = MIN_MOVE_S * ratio.powi(j as i32);
            if let Some(red) = gain(t0, big_t)
                && best.is_none_or(|b| red > b.0)
            {
                best = Some((red, t0, big_t));
            }
        }
    }
    // Refined about the grid's best: a quarter of a step in t0 and in ln T.
    if let Some((_, t0c, tc)) = best {
        for i in -4i32..=4 {
            for j in -4i32..=4 {
                let (t0, big_t) = (
                    t0c + f64::from(i) * dt / 4.0,
                    tc * ratio.powf(f64::from(j) / 4.0),
                );
                if let Some(red) = gain(t0, big_t)
                    && best.is_none_or(|b| red > b.0)
                {
                    best = Some((red, t0, big_t));
                }
            }
        }
    }
    let (red, t0, big_t) = best?;
    let dof = (2 * total).saturating_sub(2 * (q.len() + 1)).max(1) as f64;
    let var = (rss_null - red).max(0.0) / dof;
    let kept = red >= MOVE_SIGNIFICANCE * var;
    Some(Move {
        t0,
        big_t: if kept { big_t } else { dur.max(MIN_MOVE_S) },
        kept,
    })
}

/// A clip's hold fits and its shake band.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipFit {
    /// Per hold (None for a hold under 8 samples or that does not fit).
    pub fits: Vec<Option<HoldFit>>,
    /// The shake band, Hz: its lines' lowest and highest frequency and
    /// their power-weighted centroid (the shake frequency).
    pub band: Option<(f64, f64, f64)>,
    /// The coherent periodogram on `freqs` (the last iteration's), per
    /// frame.
    pub power: Vec<f64>,
    /// The shake's lines, Hz.
    pub lines: Vec<f64>,
}

/// Fits a clip's holds jointly (D-076 l): each hold's correction move (a
/// raised cosine, its `t0` and `T` by grid search, its constant and vector
/// by least squares) and the shake, modelled as lines (sinusoids of one
/// phase over the whole clip, shared by every hold) found by
/// [`pursue_lines`]. Alternated: the moves alone first; then the lines given
/// the moves, and each hold's move searched again with every other term of
/// the joint least squares refitted for each candidate ([`joint_move`]),
/// until the moves stop changing (at most [`SHAKE_ITERATIONS`]). A hold is
/// shorter than one period of a 1 Hz shake, so inside one hold the shake
/// and the move are nearly the same curve and a per-hold fit gives the
/// shake to the move; across the clip the shake keeps its phase while each
/// hold has its own move, which separates them, provided the shake model
/// is exact: lines at their own frequencies, not a fixed grid over the band
/// (a grid misrepresents three lines 0.1 f apart and the edge holds' moves
/// absorb the misfit).
pub fn fit_holds(series: &[Option<HoldSeries>], freqs: &[f64]) -> ClipFit {
    let idx: Vec<usize> = (0..series.len())
        .filter(|&i| series[i].as_ref().is_some_and(|s| s.t.len() >= 8))
        .collect();
    let ser: Vec<&HoldSeries> = idx.iter().filter_map(|&i| series[i].as_ref()).collect();
    let mut fits: Vec<Option<HoldFit>> = vec![None; series.len()];
    if ser.is_empty() || ser.iter().any(|s| search_move(&s.t, &s.x, &s.y).is_none()) {
        return ClipFit {
            fits,
            band: None,
            power: vec![0.0; freqs.len()],
            lines: vec![],
        };
    }
    let st = Stack::new(&ser);
    let mut moves: Vec<Move> = ser
        .iter()
        .filter_map(|s| search_move(&s.t, &s.x, &s.y))
        .map(|(t0, big_t, kept)| Move { t0, big_t, kept })
        .collect();
    let span = (st.t.iter().copied().fold(f64::NEG_INFINITY, f64::max)
        - st.t.iter().copied().fold(f64::INFINITY, f64::min))
    .max(1e-3);
    let mut ls = Lines {
        series: &ser,
        st: &st,
        freqs,
        step: freqs.get(1).map_or(0.05, |b| b - freqs[0]),
        sep: LINE_MIN_SEPARATION / span,
        window: None,
    };
    let mut lines: Vec<f64> = Vec::new();
    // A monotone local search from the moves fitted alone: each pass
    // searches every hold's move with the rest refitted, refines every
    // line, adds the strongest new line when it explains at least
    // LINE_SIGNIFICANCE residual variances and drops the weakest when it
    // explains less; it stops when a pass changes nothing.
    for _ in 0..SHAKE_PASSES {
        let before = (moves.clone(), lines.clone());
        for h in 0..ser.len() {
            if let Some(mv) = joint_move(&ser, &moves, &lines, h) {
                moves[h] = mv;
            }
        }
        ls.refine_all(&moves, &mut lines);
        if lines.len() < MAX_SHAKE_LINES
            && let Some((gain, f, rss)) = ls.best_new(&moves, &lines)
            && gain >= LINE_SIGNIFICANCE * (rss - gain).max(0.0) / ls.dof(&moves, &lines)
        {
            lines.push(f);
            if ls.window.is_none() {
                ls.window = Some((f / BAND_FACTOR, f * BAND_FACTOR));
            }
        }
        if lines.len() > 1 {
            let (_, _, _, rss) = ls.residuals(&moves, &lines);
            let var = rss / ls.dof(&moves, &lines);
            let weakest = (0..lines.len())
                .map(|i| {
                    let others: Vec<f64> = (0..lines.len())
                        .filter(|&j| j != i)
                        .map(|j| lines[j])
                        .collect();
                    (ls.residuals(&moves, &others).3 - rss, i)
                })
                .min_by(|a, b| a.0.total_cmp(&b.0));
            if let Some((loss, i)) = weakest
                && loss < LINE_SIGNIFICANCE * var
            {
                lines.remove(i);
            }
        }
        if (moves.clone(), lines.clone()) == before {
            break;
        }
    }
    let power = coherent_power(&ser, &st, &moves, freqs);
    let joint = joint_fit(&ser, &moves, &lines);
    if let Some((cd, _, _)) = &joint {
        for (j, &i) in idx.iter().enumerate() {
            let (c, d) = cd[j];
            let m = moves[j];
            let d = if m.kept { d } else { (0.0, 0.0) };
            fits[i] = HoldFit::assemble(ser[j], m.t0, m.big_t, c, d);
        }
    }
    // The band: the lines' span and their power-weighted centroid.
    let band = joint.as_ref().and_then(|(_, _, amp)| {
        let w: f64 = amp.iter().sum();
        (w > 0.0 && !lines.is_empty()).then(|| {
            (
                lines.iter().copied().fold(f64::INFINITY, f64::min),
                lines.iter().copied().fold(f64::NEG_INFINITY, f64::max),
                lines.iter().zip(amp).map(|(f, a)| f * a).sum::<f64>() / w,
            )
        })
    });
    ClipFit {
        fits,
        band,
        power,
        lines,
    }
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
    /// The fitted length (see [`ShimmerFit::length`]: below
    /// `resolution_px` it is not a measurement).
    pub correlation_px: f64,
    /// The report's resolution of the length (D-076 r): the patch side in
    /// 1080p-equivalent px, which is also the separation bins' width. Below
    /// it only the zero-separation bin carries the length (the first bin
    /// past zero holds about exp(-42^2 / (2 20^2)) = 0.11 of the variance
    /// for L = 20 px), so the fit returns about the patch scale.
    pub resolution_px: f64,
    /// Separation bins: centre (px), pairs, empirical and fitted covariance
    /// one frame apart (sum over axes, px^2).
    pub bins: Vec<(f64, usize, f64, f64)>,
    pub patches: usize,
    pub frames: usize,
}

impl ShimmerFit {
    /// The length, or `None` when the fit is below the report's resolution
    /// (a length below the patch side is reported as below resolution,
    /// never as a number).
    pub fn length(&self) -> Option<f64> {
        (self.correlation_px >= self.resolution_px).then_some(self.correlation_px)
    }
}

/// The reason a length is not given.
pub const BELOW_RESOLUTION: &str = "below the report's resolution: the patch side";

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

/// Fits the shimmer to residual fields (D-076). The patch window averages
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
/// noise to these patches), refined between the candidates (8.7 % apart) by
/// a parabola through the best one's and its neighbours' residuals in ln L.
/// Displacement is the total 2D RMS `sqrt(2) sigma`.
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
    let mut rss_of = vec![f64::INFINITY; lengths.len()];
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
        rss_of[li] = rss;
        if best.is_none_or(|x| rss < x.0) {
            best = Some((rss, li, a));
        }
    }
    let (_, li, a) = best?;
    // Between the candidates: a parabola through the residuals of the best
    // length and its two neighbours, in ln L (the candidates are 8.7 %
    // apart, coarser than the fit can tell).
    let length = if li > 0 && li + 1 < lengths.len() {
        let (r0, r1, r2) = (rss_of[li - 1], rss_of[li], rss_of[li + 1]);
        let den = r0 - 2.0 * r1 + r2;
        let off = if den > 1e-30 {
            (0.5 * (r0 - r2) / den).clamp(-0.5, 0.5)
        } else {
            0.0
        };
        let (l0, l1, l2) = (lengths[li - 1].ln(), lengths[li].ln(), lengths[li + 1].ln());
        (l1 + off * if off < 0.0 { l1 - l0 } else { l2 - l1 }).exp()
    } else {
        lengths[li]
    };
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
        correlation_px: length,
        resolution_px: bin_w,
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
