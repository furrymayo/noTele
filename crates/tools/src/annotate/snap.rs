//! Snapping a click to the painted marking under it (card M2-02).
//!
//! A person (or an agent working from a screenshot) clicks within a few
//! pixels of a feature; the snap finds the feature in the luma plane to a
//! fraction of a pixel, from the image alone (no camera is known yet when
//! frames are annotated for calibration):
//!
//! - a **line** sample: the stripe's centre line near the click, found by an
//!   angular scan and refined from cross-sections; the click is moved
//!   perpendicularly onto it;
//! - a **crossing**: the two strongest stripe directions near the click,
//!   each refined the same way, intersected;
//! - a **centre**: the bright blob under the click (a short mark), its
//!   contrast-weighted centroid.
//!
//! A stripe's centre in one cross-section is the midpoint of its two
//! half-maximum edges, so a symmetric blur does not move it (the same idea
//! as the edge-midpoint estimator of docs/DECISIONS.md D-024). Paint is
//! assumed brighter than what surrounds it. A snap that is not clean
//! (other paint beside or across the stripe, a width unlike the line's
//! other samples, soft or smeared edges, uneven ground, a click off the
//! paint) is refused with a reason and nothing is placed; nothing is
//! guessed. The thresholds are tuned on SYN-P1; retune them on real paint.
//!
//! Coordinates follow docs/SPEC.md §4.4: the sample of pixel `(i, j)` sits
//! at `(i + 0.5, j + 0.5)`.

/// Minimum paint-over-background contrast, in 10-bit luma codes, for a
/// cross-section, a scan peak or a blob to count.
pub const MIN_CONTRAST: f64 = 24.0;
/// Window radii tried in turn (pixels), so wide stripes in tight shots are
/// found as well as thin ones in wide shots.
const RADII: [f64; 4] = [16.0, 32.0, 64.0, 128.0];
/// Minimum angle between the two lines of a crossing, degrees.
const MIN_CROSSING_DEG: f64 = 20.0;
/// Cross-section sampling step along the profile, pixels.
const PROFILE_STEP: f64 = 0.125;
/// Minimum cross-sections a line fit needs.
const MIN_STATIONS: usize = 4;
/// Largest pixel-phase bias of a half-maximum edge of a sharp,
/// area-sampled stripe read off the bilinear profile: an edge covering a
/// fraction `c` of its pixel is found `1/(2c) + c - 3/2` px off, at most
/// `3/2 - sqrt(2)` (at `c = 1/sqrt(2)`).
#[cfg(test)]
pub const PHASE_BIAS_PX: f64 = 0.0858;
/// Paint skirt beyond a stripe's half-maximum edge that another stripe
/// must clear before a cross-section is unaffected by it, pixels.
const SKIRT_PX: f64 = 1.5;
/// A crossing is only taken when each line's kept cross-sections reach
/// this close to it: the other line's width across this one (width over
/// the sine of the angle) times `MEET_WIDTHS`, plus one section spacing and
/// two pixels. The paint must meet, so an extended line is never
/// intersected with a stripe it does not touch.
const MEET_WIDTHS: f64 = 1.0;
/// Largest RMS scatter of the cross-section centres about a fitted line.
const MAX_FIT_RMS_PX: f64 = 0.1;
/// Fraction of the cross-sections a fit must keep.
const MIN_KEPT_FRACTION: f64 = 0.3;
/// Smallest outlier threshold of the robust refit, pixels.
const MIN_REJECT_PX: f64 = 0.1;
/// Contrast fraction at which a short mark must still stand alone.
const ISOLATION_LEVEL: f64 = 0.2;
/// A parallel stripe nearer the click is preferred over the brightest one
/// when it scores at least this fraction of it.
const NEAR_PEAK_RATIO: f64 = 0.5;
/// Farthest a snap may move the click, pixels, for a stripe of width
/// `w`: `MAX_MOVE_PX`, or the half width plus `EDGE_REACH_PX` for a stripe
/// wide enough that a click on its paint is farther than that from its
/// centre line. The click must be on (or right beside) the paint meant; a
/// snap that would go farther has found some other paint and is refused.
fn reach(w: f64) -> f64 {
    MAX_MOVE_PX.max(w / 2.0 + EDGE_REACH_PX)
}

/// See `reach`.
pub const MAX_MOVE_PX: f64 = 4.0;
/// See `reach`.
const EDGE_REACH_PX: f64 = 1.5;
/// Widest stripe accepted at scan radius `r`, as a fraction of `r`
/// (wider ones are measured at a larger radius, with background to spare).
const MAX_WIDTH_OF_RADIUS: f64 = 0.3;
/// A line click with no direction hint is refused when another direction
/// (at least `MIN_CROSSING_DEG` away) scores this fraction of the best:
/// two stripes are under the click and the wrong one could be taken.
const AMBIGUOUS_RATIO: f64 = 0.3;
/// The same when the other direction does not fit as a clean line of its
/// own (a junction): refused once it scores this fraction of the best and
/// is a separate peak (the scores between the two directions dip to this
/// fraction of it).
const NEAR_EQUAL_RATIO: f64 = 0.9;
const SEPARATE_VALLEY_RATIO: f64 = 0.8;
/// Background sides differing by more than this fraction of the stripe's
/// contrast are treated as a step, see `cross_section`.
const BG_STEP_RATIO: f64 = 0.15;
/// Largest 20-80 % edge rise of the paint a snap measures, pixels. Sharp
/// paint rises in about a pixel; a wider rise means the paint is smeared
/// (motion blur, focus) and its centre cannot be trusted to a fraction of
/// a pixel, so the snap is refused. Tuned on SYN-P1; retune on real paint.
pub const MAX_RISE_PX: f64 = 1.6;
/// The same along a short mark, at its ends (see `MarkShape`).
const MAX_END_RISE_PX: f64 = 3.0;
/// Other paint beside a line counts when its contrast is at least this
/// fraction of the line's (see `paint_beside`).
const BESIDE_RATIO: f64 = 0.3;
/// A line sample's width may differ from the width the line has at its
/// earlier samples by this fraction (or 1 px, whichever is more).
const WIDTH_TOLERANCE: f64 = 0.35;
/// A short mark must have at least this many pixels above half contrast.
const MIN_MARK_PX: usize = 8;
/// A centre click must be within this distance of a pixel of the mark
/// (above half contrast), pixels.
const CENTRE_REACH_PX: f64 = 2.5;
/// Paint of another stripe whose peak is within `SAME_LINE_DEG` degrees
/// and `SAME_LINE_PX` pixels (beyond the half width) of the picked line is
/// the picked line itself (see `rival_stripe`).
const SAME_LINE_DEG: f64 = 2.0;
const SAME_LINE_PX: f64 = 1.0;
/// Scan peaks tried as rival stripes, strongest first.
const MAX_RIVALS: usize = 8;
/// A line sample's stripe must run within this angle of the chord to each
/// earlier sample of the line at least `MIN_CHORD_PX` away. Lens
/// distortion and a crowned surface bend a line in the image by less.
const DIR_TOLERANCE_DEG: f64 = 4.0;
const MIN_CHORD_PX: f64 = 24.0;
/// Largest offset of a cross-section at the click from the fitted line
/// (see `click_section_mismatch`), pixels.
const CLICK_SECTION_PX: f64 = 0.5;
/// `stray_paint`: grid step, and how many grid points of other paint
/// (a quarter of a pixel each) it takes, so one noisy pixel does not count.
const STRAY_STEP_PX: f64 = 0.5;
const STRAY_MIN_POINTS: usize = 4;
/// A centre snap may move the click at most this far, whatever the size
/// of the mark: a click is meant for the centre of the mark, and a
/// centroid farther away is of something else (a mark merged with other
/// paint), pixels.
const MAX_CENTRE_MOVE_PX: f64 = MAX_MOVE_PX;
/// A short mark is one straight bar: its pixels above half contrast fill
/// at least this fraction of the bar its second moments describe
/// (length and width each `sqrt(12 * variance)`). A mark merged with a
/// line or a blob (a cross, a T, a bar with a lump) fills far less.
const MIN_BAR_FILL: f64 = 0.75;
/// The ground around a short mark (a ring 2 to 4 px out) may vary by at
/// most this fraction of the mark's contrast (10th to 90th percentile).
const RING_RATIO: f64 = 0.15;

/// The luma plane of one frame, 10-bit codes as `f32`.
#[derive(Clone, Debug, PartialEq)]
pub struct Luma {
    pub width: usize,
    pub height: usize,
    pub y: Vec<f32>,
}

impl Luma {
    pub fn new(width: usize, height: usize, y: Vec<f32>) -> Luma {
        Luma { width, height, y }
    }

    /// The sample of pixel `(i, j)`.
    fn px(&self, i: usize, j: usize) -> f64 {
        f64::from(self.y[j * self.width + i])
    }

    /// Bilinear interpolation between pixel centres at image point
    /// `(u, v)`; `None` outside the hull of the pixel centres.
    pub fn at(&self, u: f64, v: f64) -> Option<f64> {
        let x = u - 0.5;
        let y = v - 0.5;
        if self.width < 2 || self.height < 2 {
            return None;
        }
        let (xmax, ymax) = ((self.width - 1) as f64, (self.height - 1) as f64);
        if !(x >= 0.0 && y >= 0.0 && x <= xmax && y <= ymax) {
            return None;
        }
        let i = (x.floor() as usize).min(self.width - 2);
        let j = (y.floor() as usize).min(self.height - 2);
        let fx = x - i as f64;
        let fy = y - j as f64;
        let a = self.px(i, j) * (1.0 - fx) + self.px(i + 1, j) * fx;
        let b = self.px(i, j + 1) * (1.0 - fx) + self.px(i + 1, j + 1) * fx;
        Some(a * (1.0 - fy) + b * fy)
    }

    /// Median of the pixel samples in the square of half-side `r` around
    /// `c` (the background level near a click).
    fn median_around(&self, c: (f64, f64), r: f64) -> Option<f64> {
        let step = (r / 16.0).max(1.0);
        let n = (r / step).ceil() as i64;
        let mut vals = Vec::new();
        for a in -n..=n {
            for b in -n..=n {
                if let Some(x) = self.at(c.0 + a as f64 * step, c.1 + b as f64 * step) {
                    vals.push(x);
                }
            }
        }
        median(&mut vals)
    }
}

fn median(v: &mut [f64]) -> Option<f64> {
    if v.is_empty() {
        return None;
    }
    v.sort_by(f64::total_cmp);
    Some(v[v.len() / 2])
}

/// A snapped image position and how it was found.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapped {
    pub u: f64,
    pub v: f64,
    pub detail: String,
}

/// A straight centre line fitted to cross-sections.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineFit {
    /// A point on the line (the centroid of the cross-section centres).
    pub p: (f64, f64),
    /// Unit direction.
    pub d: (f64, f64),
    /// Median stripe width between the half-maximum edges, pixels.
    pub width_px: f64,
    /// Cross-sections used.
    pub stations: usize,
    /// RMS distance of the cross-section centres from the line, pixels.
    pub rms_px: f64,
    /// Extent of the kept cross-sections along the line, measured from `p`.
    pub span: (f64, f64),
    /// Spacing of the cross-sections, pixels.
    pub step: f64,
    /// Median 20-80 % edge rise of the kept cross-sections, pixels.
    pub rise_px: f64,
}

/// Where a line has been sampled before on this frame: the first and last
/// earlier samples. Their direction keeps a nearby crossing line from
/// being picked, and the line's width there is what a new sample's
/// stripe must have.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LineHint {
    pub a: (f64, f64),
    pub b: (f64, f64),
}

impl LineHint {
    fn dir(&self) -> Option<(f64, f64)> {
        let (x, y) = (self.b.0 - self.a.0, self.b.1 - self.a.1);
        let l = x.hypot(y);
        (l >= 1.0).then(|| (x / l, y / l))
    }
}

impl LineFit {
    fn normal(&self) -> (f64, f64) {
        (-self.d.1, self.d.0)
    }

    /// Signed distance of `q` from the line.
    fn distance(&self, q: (f64, f64)) -> f64 {
        let n = self.normal();
        (q.0 - self.p.0) * n.0 + (q.1 - self.p.1) * n.1
    }

    /// The foot of the perpendicular from `q`.
    fn foot(&self, q: (f64, f64)) -> (f64, f64) {
        let t = (q.0 - self.p.0) * self.d.0 + (q.1 - self.p.1) * self.d.1;
        (self.p.0 + t * self.d.0, self.p.1 + t * self.d.1)
    }
}

/// Best score per scan angle: `(score above background, offset)`, and the
/// whole offset profile per angle.
struct AngleScan {
    best: Vec<(f64, f64)>,
    /// Score per angle (whole degrees) and offset `(k - n_off) * off_step`.
    prof: Vec<Vec<f64>>,
    off_step: f64,
    n_off: i64,
}

fn dir_of(deg: f64) -> (f64, f64) {
    let t = deg.to_radians();
    (t.cos(), t.sin())
}

/// Angular scan around `c`: for each whole degree and each offset
/// perpendicular to it, the mean luma along a half-segment of length `r`
/// on either side of the foot (the better half counts, so a line that
/// ends at a junction still scores).
fn scan(img: &Luma, c: (f64, f64), r: f64, bg: f64) -> AngleScan {
    let off_step = (r / 40.0).max(0.5);
    let n_off = (r / 2.0 / off_step).floor() as i64;
    let n_s = r.ceil() as i64;
    let mut best = Vec::with_capacity(180);
    let mut all = Vec::with_capacity(180);
    for deg in 0..180 {
        let d = dir_of(f64::from(deg));
        let n = (-d.1, d.0);
        let mut prof = Vec::with_capacity((2 * n_off + 1) as usize);
        for k in -n_off..=n_off {
            let o = k as f64 * off_step;
            let base = (c.0 + o * n.0, c.1 + o * n.1);
            let mut halves = [(0.0, 0u32), (0.0, 0u32)];
            for s in 1..=n_s {
                for (h, sign) in [(0usize, 1.0), (1, -1.0)] {
                    let t = sign * s as f64;
                    if let Some(x) = img.at(base.0 + t * d.0, base.1 + t * d.1) {
                        halves[h].0 += x;
                        halves[h].1 += 1;
                    }
                }
            }
            let mut m_best = f64::NEG_INFINITY;
            for (sum, cnt) in halves {
                if cnt as i64 * 2 >= n_s {
                    m_best = m_best.max(sum / f64::from(cnt) - bg);
                }
            }
            prof.push((m_best, o));
        }
        best.push(nearest_peak(&prof));
        all.push(prof.iter().map(|p| p.0).collect());
    }
    AngleScan {
        best,
        prof: all,
        off_step,
        n_off,
    }
}

/// Of the offset profile at one angle, the local maximum nearest the
/// click among those scoring at least `NEAR_PEAK_RATIO` of the top one:
/// beside a parallel stripe (a hash mark a yard from a yard line, a tick
/// beside a sideline) the stripe under the click wins, not the brightest.
fn nearest_peak(prof: &[(f64, f64)]) -> (f64, f64) {
    let top = prof.iter().map(|p| p.0).fold(f64::NEG_INFINITY, f64::max);
    if !top.is_finite() || top <= 0.0 {
        return (top, 0.0);
    }
    let mut pick: Option<(f64, f64)> = None;
    for (i, &(s, o)) in prof.iter().enumerate() {
        let left = if i > 0 {
            prof[i - 1].0
        } else {
            f64::NEG_INFINITY
        };
        let right = prof.get(i + 1).map_or(f64::NEG_INFINITY, |p| p.0);
        if s >= NEAR_PEAK_RATIO * top
            && s >= left
            && s >= right
            && pick.is_none_or(|p| o.abs() < p.1.abs())
        {
            pick = Some((s, o));
        }
    }
    pick.unwrap_or((top, 0.0))
}

fn angle_gap(a: usize, b: usize) -> usize {
    let d = a.abs_diff(b) % 180;
    d.min(180 - d)
}

impl AngleScan {
    /// The best angle (optionally within `within` degrees of `hint`) and
    /// not within `away` degrees of `avoid`.
    fn peak(&self, hint: Option<(usize, usize)>, avoid: Option<(usize, usize)>) -> Option<usize> {
        let mut top: Option<usize> = None;
        for (deg, &(score, _)) in self.best.iter().enumerate() {
            if let Some((h, w)) = hint
                && angle_gap(deg, h) > w
            {
                continue;
            }
            if let Some((a, w)) = avoid
                && angle_gap(deg, a) < w
            {
                continue;
            }
            if top.is_none_or(|t| score > self.best[t].0) {
                top = Some(deg);
            }
        }
        top
    }

    /// Lowest score between directions `a` and `b` (the shorter way
    /// round): low when they are two separate peaks, high when both lie on
    /// the broad peak of one wide stripe.
    fn valley(&self, a: usize, b: usize) -> f64 {
        let n = self.best.len();
        let fwd = (b + n - a) % n;
        let (from, len) = if fwd <= n / 2 { (a, fwd) } else { (b, n - fwd) };
        (0..=len)
            .map(|k| self.best[(from + k) % n].0)
            .fold(f64::INFINITY, f64::min)
    }

    /// Every peak of the scan (a local maximum over both angle and offset)
    /// scoring at least `min`: `(degree, offset, score)`, strongest first.
    /// Angle 180 is angle 0 with the offset negated, so the angle wraps.
    fn peaks(&self, min: f64) -> Vec<(usize, f64, f64)> {
        let na = self.prof.len();
        let mut out = Vec::new();
        for (a, row) in self.prof.iter().enumerate() {
            let m = row.len();
            for (k, &s) in row.iter().enumerate() {
                if s.is_nan() || s < min {
                    continue;
                }
                let around = |aa: usize, kk: usize| self.prof[aa].get(kk).copied();
                let (prev, next) = if a == 0 {
                    (around(na - 1, m - 1 - k), around(1, k))
                } else if a + 1 == na {
                    (around(a - 1, k), around(0, m - 1 - k))
                } else {
                    (around(a - 1, k), around(a + 1, k))
                };
                let higher = |x: Option<f64>| x.is_some_and(|x| x > s);
                if higher(k.checked_sub(1).and_then(|kk| row.get(kk).copied()))
                    || higher(row.get(k + 1).copied())
                    || higher(prev)
                    || higher(next)
                {
                    continue;
                }
                out.push((a, (k as f64 - self.n_off as f64) * self.off_step, s));
            }
        }
        out.sort_by(|x, y| y.2.total_cmp(&x.2));
        out
    }
}

/// One cross-section across a stripe.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Section {
    /// Centre offset along the normal, pixels.
    t: f64,
    /// Width between the half-maximum edges, pixels.
    w: f64,
    /// Mean 20-80 % rise of the two edges, pixels.
    rise: f64,
}

/// Fractional index at which `g` first falls below `level`, walking from
/// `from` in direction `dir` (+1 or -1); `None` when it never does.
fn fall(g: &[f64], from: usize, level: f64, dir: isize) -> Option<f64> {
    let mut i = from as isize;
    loop {
        let j = i + dir;
        if j < 0 || j as usize >= g.len() {
            return None;
        }
        let (a, b) = (g[i as usize], g[j as usize]);
        if b < level {
            let f = if a > b { (a - level) / (a - b) } else { 0.0 };
            return Some(i as f64 + dir as f64 * f.clamp(0.0, 1.0));
        }
        i = j;
    }
}

/// One cross-section across a stripe, or `None` when no clean bump is
/// there.
fn cross_section(img: &Luma, q: (f64, f64), n: (f64, f64), half: f64) -> Option<Section> {
    let k = (half / PROFILE_STEP).round() as i64;
    let mut f = Vec::with_capacity((2 * k + 1) as usize);
    for i in -k..=k {
        let t = i as f64 * PROFILE_STEP;
        f.push(img.at(q.0 + t * n.0, q.1 + t * n.1)?);
    }
    let len = f.len();
    let t_of = |idx: f64| (idx - k as f64) * PROFILE_STEP;
    // Background: the median of the outer 30 % on each side. When the two
    // sides differ by more than BG_STEP_RATIO of the stripe's contrast
    // (paint or turf of another shade on one side: an end-zone colour, the
    // surround past a sideline), each edge is measured against its own
    // side; otherwise against their pooled median, which a short mark in
    // one tail cannot move.
    let outer = (len as f64 * 0.3) as usize;
    let bg_l = median(&mut f[..outer].to_vec())?;
    let bg_r = median(&mut f[len - outer..].to_vec())?;
    let pooled = median(
        &mut f[..outer]
            .iter()
            .chain(&f[len - outer..])
            .copied()
            .collect::<Vec<_>>(),
    )?;
    let lo = len / 4;
    let hi = len - len / 4;
    let inner_top = f[lo..hi].iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let step = (bg_l - bg_r).abs() > BG_STEP_RATIO * (inner_top - pooled);
    let (bl, br) = if step { (bg_l, bg_r) } else { (pooled, pooled) };
    // The peak in the inner half, above the background line between the
    // two sides (so a brighter side does not win).
    let (c_l, c_r) = (
        (outer as f64 - 1.0) / 2.0,
        (len - outer) as f64 + (outer as f64 - 1.0) / 2.0,
    );
    let (imax, _) = (lo..hi)
        .map(|i| {
            let b = bl + (br - bl) * ((i as f64 - c_l) / (c_r - c_l));
            (i, f[i] - b)
        })
        .max_by(|a, b| a.1.total_cmp(&b.1))?;
    let (pl, pr) = (f[imax] - bl, f[imax] - br);
    if pl.min(pr) < MIN_CONTRAST {
        return None;
    }
    let gl: Vec<f64> = f.iter().map(|x| x - bl).collect();
    let gr: Vec<f64> = f.iter().map(|x| x - br).collect();
    let left = fall(&gl, imax, 0.5 * pl, -1)?;
    let right = fall(&gr, imax, 0.5 * pr, 1)?;
    let rise_l = fall(&gl, imax, 0.8 * pl, -1)? - fall(&gl, imax, 0.2 * pl, -1)?;
    let rise_r = fall(&gr, imax, 0.2 * pr, 1)? - fall(&gr, imax, 0.8 * pr, 1)?;
    let rise = 0.5 * (rise_l + rise_r) * PROFILE_STEP;
    let w = (right - left) * PROFILE_STEP;
    // The centre: the midpoint of the two half-maximum edges (each against
    // its own side across a step). A symmetric blur does not move it, and
    // a shade difference across the stripe moves it far less than it
    // moves a contrast-weighted centroid: on SYN-P1 the centroid had
    // larger rms and p95 on every clip (up to 0.17 px off on a 1.4 px
    // sideline with 5 % of the contrast more on its field side). Its cost
    // is a pixel-phase bias: a sharp, area-sampled edge read off the
    // bilinear profile at half maximum lands up to PHASE_BIAS_PX off
    // (worst for a stripe along a pixel axis; it averages out along an
    // oblique one).
    Some(Section {
        t: t_of(0.5 * (left + right)),
        w,
        rise,
    })
}

/// Total least squares line through points; `(centroid, unit direction)`.
fn fit_points(pts: &[(f64, f64)]) -> Option<((f64, f64), (f64, f64))> {
    if pts.len() < 2 {
        return None;
    }
    let n = pts.len() as f64;
    let cx = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let cy = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut sxx, mut sxy, mut syy) = (0.0, 0.0, 0.0);
    for p in pts {
        let (x, y) = (p.0 - cx, p.1 - cy);
        sxx += x * x;
        sxy += x * y;
        syy += y * y;
    }
    let theta = 0.5 * (2.0 * sxy).atan2(sxx - syy);
    let d = (theta.cos(), theta.sin());
    d.0.is_finite().then_some(((cx, cy), d))
}

/// Cross-sections along a rough line through `p` with direction `d`,
/// over `[-len, len]`, then a straight-line fit with outliers removed.
/// `skip`: no cross-section within this distance (along the line) of
/// this point.
fn fit_line(
    img: &Luma,
    p: (f64, f64),
    d: (f64, f64),
    len: f64,
    half: f64,
    skip: Option<((f64, f64), f64)>,
) -> Option<LineFit> {
    let n = (-d.1, d.0);
    let step = (len / 12.0).max(1.0);
    let k = (len / step).floor() as i64;
    // (centre point, section)
    let mut sec: Vec<((f64, f64), Section)> = Vec::new();
    let mut tried = 0usize;
    for i in -k..=k {
        let s = i as f64 * step;
        let q = (p.0 + s * d.0, p.1 + s * d.1);
        if let Some((x, rho)) = skip
            && ((q.0 - x.0) * d.0 + (q.1 - x.1) * d.1).abs() < rho
        {
            continue;
        }
        tried += 1;
        if let Some(x) = cross_section(img, q, n, half) {
            sec.push(((q.0 + x.t * n.0, q.1 + x.t * n.1), x));
        }
    }
    // Sections widened by a crossing marking or other paint are dropped.
    let mut widths: Vec<f64> = sec.iter().map(|s| s.1.w).collect();
    let med = median(&mut widths)?;
    sec.retain(|s| (s.1.w - med).abs() <= (WIDTH_TOLERANCE * med).max(1.0));
    let pts_of = |sec: &[((f64, f64), Section)]| sec.iter().map(|s| s.0).collect::<Vec<_>>();
    if sec.len() < MIN_STATIONS {
        return None;
    }
    // Robust refit: stations nudged by nearby paint (a tick beside a
    // sideline, the other line of a crossing) sit off the line by more than
    // the noise does; drop them by a MAD rule and refit.
    let (mut c, mut dd) = fit_points(&pts_of(&sec))?;
    for _ in 0..6 {
        let nn = (-dd.1, dd.0);
        let res = |q: &(f64, f64)| ((q.0 - c.0) * nn.0 + (q.1 - c.1) * nn.1).abs();
        let mut r: Vec<f64> = sec.iter().map(|s| res(&s.0)).collect();
        let sigma = 1.4826 * median(&mut r)?;
        let thr = (3.0 * sigma).max(MIN_REJECT_PX);
        let before = sec.len();
        sec.retain(|s| res(&s.0) <= thr);
        if sec.len() < MIN_STATIONS {
            return None;
        }
        (c, dd) = fit_points(&pts_of(&sec))?;
        if sec.len() == before {
            break;
        }
    }
    let pts = pts_of(&sec);
    let nn = (-dd.1, dd.0);
    let ss: f64 = pts
        .iter()
        .map(|q| ((q.0 - c.0) * nn.0 + (q.1 - c.1) * nn.1).powi(2))
        .sum();
    let rms = (ss / pts.len() as f64).sqrt();
    // Quality gates: a clean stripe fits to a few hundredths of a pixel
    // over most of the window; anything else is refused, not guessed.
    if rms > MAX_FIT_RMS_PX || (pts.len() as f64) < MIN_KEPT_FRACTION * tried as f64 {
        return None;
    }
    let along: Vec<f64> = pts
        .iter()
        .map(|q| (q.0 - c.0) * dd.0 + (q.1 - c.1) * dd.1)
        .collect();
    let span = along
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &t| {
            (a.min(t), b.max(t))
        });
    let rise_px = median(&mut sec.iter().map(|s| s.1.rise).collect::<Vec<_>>())?;
    Some(LineFit {
        p: c,
        d: dd,
        width_px: med,
        stations: pts.len(),
        rms_px: rms,
        span,
        step,
        rise_px,
    })
}

/// A line from a scan peak, fitted twice (the second pass with
/// cross-sections perpendicular to the first fit).
fn line_from_peak(
    img: &Luma,
    c: (f64, f64),
    r: f64,
    scan: &AngleScan,
    deg: usize,
) -> Option<LineFit> {
    let (score, off) = scan.best[deg];
    if score < MIN_CONTRAST {
        return None;
    }
    let d = dir_of(deg as f64);
    let p = (c.0 - off * d.1, c.1 + off * d.0);
    // Cross-sections reach out to 0.75 r on each side: a stripe up to
    // MAX_WIDTH_OF_RADIUS r wide then leaves at least 0.6 r of clean
    // background beyond each edge for the background estimate.
    let first = fit_line(img, p, d, r, 0.75 * r, None)?;
    let second = fit_line(img, first.p, first.d, r, 0.75 * r, None)?;
    // A stripe wider than the window allows is found at a larger radius.
    (second.width_px <= MAX_WIDTH_OF_RADIUS * r).then_some(second)
}

fn deg_of(d: (f64, f64)) -> usize {
    let a = d.1.atan2(d.0).to_degrees().rem_euclid(180.0);
    (a.round() as usize) % 180
}

/// The stripe width of the line through `p` with direction `d`, measured
/// there (`None` when no clean stripe is found).
fn width_at(img: &Luma, p: (f64, f64), d: (f64, f64)) -> Option<f64> {
    RADII[..2].iter().find_map(|&r| {
        fit_line(img, p, d, r, 0.75 * r, None)
            .map(|l| l.width_px)
            .filter(|&w| w <= MAX_WIDTH_OF_RADIUS * r)
    })
}

/// The line's width expected at `q` from its earlier samples: measured at
/// both, then interpolated along the line (perspective makes a line wider
/// where it is nearer).
fn expected_width(img: &Luma, h: &LineHint, d: (f64, f64), q: (f64, f64)) -> Option<f64> {
    let (wa, wb) = (width_at(img, h.a, d), width_at(img, h.b, d));
    let (Some(wa), Some(wb)) = (wa, wb) else {
        return wa.or(wb);
    };
    let ab = (h.b.0 - h.a.0, h.b.1 - h.a.1);
    let l2 = ab.0 * ab.0 + ab.1 * ab.1;
    if l2 < 1.0 {
        return Some(wa);
    }
    let t = (((q.0 - h.a.0) * ab.0 + (q.1 - h.a.1) * ab.1) / l2).clamp(-1.0, 2.0);
    Some((wa + t * (wb - wa)).max(wa.min(wb) * 0.5))
}

/// Other paint beside `line` near the click: a separate bump in a
/// cross-section at the click whose centre is within its own reach of the
/// click, so the click could have been meant for it (a numeral or a
/// region outline next to a yard line, a second line of a double
/// sideline). Returns how far that paint is from the click.
fn paint_beside(img: &Luma, line: &LineFit, click: (f64, f64)) -> Option<f64> {
    let n = line.normal();
    let foot = line.foot(click);
    let tc = line.distance(click);
    let span = 3.0 * reach(line.width_px) + line.width_px;
    let k = (span / PROFILE_STEP).round() as i64;
    let c = k as usize;
    let hw = ((line.width_px / 2.0 + 0.5) / PROFILE_STEP).round() as usize;
    for s in [-2.0, 0.0, 2.0] {
        let q = (foot.0 + s * line.d.0, foot.1 + s * line.d.1);
        let Some(f) = (-k..=k)
            .map(|i| {
                let t = i as f64 * PROFILE_STEP;
                img.at(q.0 + t * n.0, q.1 + t * n.1)
            })
            .collect::<Option<Vec<f64>>>()
        else {
            continue;
        };
        let Some(bg) = median(&mut f.clone()) else {
            continue;
        };
        let g: Vec<f64> = f.iter().map(|x| x - bg).collect();
        let Some((ip, p)) = (c.saturating_sub(hw)..=(c + hw).min(g.len() - 1))
            .map(|i| (i, g[i]))
            .max_by(|a, b| a.1.total_cmp(&b.1))
        else {
            continue;
        };
        if p < MIN_CONTRAST {
            continue;
        }
        let thr = (BESIDE_RATIO * p).max(MIN_CONTRAST);
        for dir in [-1isize, 1] {
            let Some(edge) = fall(&g, ip, 0.5 * p, dir) else {
                continue;
            };
            let mut i = edge.round() as isize;
            let mut low = f64::INFINITY;
            while i + dir >= 0 && ((i + dir) as usize) < g.len() {
                i += dir;
                let gi = g[i as usize];
                low = low.min(gi);
                let prev = g[(i - dir) as usize];
                let next = g
                    .get((i + dir) as usize)
                    .copied()
                    .unwrap_or(f64::NEG_INFINITY);
                if gi < thr || gi < prev || gi < next || low > 0.5 * gi {
                    continue;
                }
                // A separate bump: its own half-maximum edges.
                let iu = i as usize;
                if let (Some(a), Some(b)) = (fall(&g, iu, 0.5 * gi, -1), fall(&g, iu, 0.5 * gi, 1))
                {
                    let tb = (0.5 * (a + b) - c as f64) * PROFILE_STEP;
                    let wb = (b - a) * PROFILE_STEP;
                    let dist = (tb - tc).abs();
                    if dist <= reach(wb) {
                        return Some(dist);
                    }
                }
                low = gi;
            }
        }
    }
    None
}

/// Another stripe within reach of the click: a peak of the scan other
/// than `line` that fits as a clean line of its own (at any angle,
/// parallel included), whose paint runs near the click and whose centre
/// line the click is within that stripe's reach of. The click could have
/// been meant for it, so a snap that has picked one of the two cannot be
/// trusted (a numeral edge or region outline beside a yard line, a
/// painted box side along it, a line crossing at a shallow angle).
/// Returns how far that stripe is from the click.
fn rival_stripe(
    img: &Luma,
    click: (f64, f64),
    r: f64,
    scan: &AngleScan,
    line: &LineFit,
) -> Option<f64> {
    let deg_l = deg_of(line.d);
    let foot = line.foot(click);
    let min = (BESIDE_RATIO * scan.best[deg_l].0).max(MIN_CONTRAST);
    let mut tried = 0;
    for (deg, off, _) in scan.peaks(min) {
        let d = dir_of(deg as f64);
        let p = (click.0 - off * d.1, click.1 + off * d.0);
        // The picked line's own peak and its shoulders.
        if angle_gap(deg, deg_l) <= SAME_LINE_DEG as usize
            && line.distance(p).abs() <= line.width_px / 2.0 + SAME_LINE_PX
        {
            continue;
        }
        tried += 1;
        if tried > MAX_RIVALS {
            break;
        }
        let Some(o) = fit_line(img, p, d, r, 0.75 * r, None)
            .and_then(|f| fit_line(img, f.p, f.d, r, 0.75 * r, None))
            .filter(|o| o.width_px <= MAX_WIDTH_OF_RADIUS * r)
        else {
            continue;
        };
        let cos = (o.d.0 * line.d.0 + o.d.1 * line.d.1).abs();
        if cos >= SAME_LINE_DEG.to_radians().cos() && o.distance(foot).abs() <= SAME_LINE_PX {
            continue; // converged onto the picked line
        }
        let dist = o.distance(click).abs();
        if dist <= reach(o.width_px) && gap(&o, o.foot(click)) <= o.step + EDGE_REACH_PX {
            return Some(dist);
        }
    }
    None
}

/// Paint within reach of the click that is not the picked stripe: points
/// of a disk of radius `reach(width)` around the click, farther from the
/// line than its half width plus its edge ramp, above half the stripe's
/// contrast over `bg`. Another stripe crossing at a shallow angle, an
/// outline merged with the line, a numeral or box touching it: the click
/// could mean either, so the snap is refused. Returns the nearest such
/// paint's distance from the click.
fn stray_paint(img: &Luma, line: &LineFit, click: (f64, f64), bg: f64) -> Option<f64> {
    let foot = line.foot(click);
    let mut on: Vec<f64> = (-4..=4)
        .filter_map(|s| {
            let s = f64::from(s) * 0.5;
            img.at(foot.0 + s * line.d.0, foot.1 + s * line.d.1)
        })
        .collect();
    let contrast = median(&mut on)? - bg;
    if contrast < MIN_CONTRAST {
        return None;
    }
    let reach_px = reach(line.width_px);
    let margin = line.width_px / 2.0 + line.rise_px.max(1.0);
    let k = (reach_px / STRAY_STEP_PX).ceil() as i64;
    let (mut count, mut nearest) = (0usize, f64::INFINITY);
    for a in -k..=k {
        for b in -k..=k {
            let (x, y) = (a as f64 * STRAY_STEP_PX, b as f64 * STRAY_STEP_PX);
            let dist = x.hypot(y);
            let q = (click.0 + x, click.1 + y);
            if dist > reach_px || line.distance(q).abs() <= margin {
                continue;
            }
            if img.at(q.0, q.1).is_some_and(|l| l - bg >= 0.5 * contrast) {
                count += 1;
                nearest = nearest.min(dist);
            }
        }
    }
    (count >= STRAY_MIN_POINTS).then_some(nearest)
}

/// The paint at the click must be the picked stripe's own: cross-sections
/// through the foot of the click (and 2 px either side) must find a clean
/// stripe of the line's width, centred on it. Where the line runs into
/// other paint at the click (a box or numeral touching it), they find the
/// merged paint, and the snap is refused. Returns what was found.
fn click_section_mismatch(img: &Luma, line: &LineFit, click: (f64, f64), r: f64) -> Option<String> {
    let n = line.normal();
    let foot = line.foot(click);
    for s in [-2.0, 0.0, 2.0] {
        let q = (foot.0 + s * line.d.0, foot.1 + s * line.d.1);
        let Some(x) = cross_section(img, q, n, 0.75 * r) else {
            return Some("no clean stripe".into());
        };
        if (x.w - line.width_px).abs() > (WIDTH_TOLERANCE * line.width_px).max(1.0)
            || x.t.abs() > CLICK_SECTION_PX
        {
            return Some(format!(
                "paint {:.1} px wide centred {:.1} px off the line",
                x.w, x.t
            ));
        }
    }
    None
}

/// Snaps a click onto the centre line of the stripe under it. `hint` is
/// where the same line was sampled before on this frame (one sample, or
/// the first and last): its direction keeps a nearby crossing line from
/// being picked, and the line's width and direction there must match.
pub fn snap_line(img: &Luma, click: (f64, f64), hint: Option<LineHint>) -> Result<Snapped, String> {
    let hint_dir = hint.as_ref().and_then(LineHint::dir);
    let hint_deg = hint_dir.map(|d| (deg_of(d), 12usize));
    for r in RADII {
        let Some(bg) = img.median_around(click, r) else {
            break;
        };
        let scan = scan(img, click, r, bg);
        let Some(deg) = scan.peak(hint_deg, None) else {
            continue;
        };
        if let Some(line) = line_from_peak(img, click, r, &scan, deg) {
            let dist = line.distance(click).abs();
            if dist > r {
                continue;
            }
            // With no direction hint, a second stripe through the window
            // at a clearly different angle makes the pick ambiguous:
            // refuse when it fits as a clean line on its own near the
            // click, or when it scores about as high as the picked one
            // (a junction, where neither fits cleanly past the other).
            let other = scan.peak(None, Some((deg, MIN_CROSSING_DEG.round() as usize)));
            if hint_deg.is_none()
                && let Some(other) = other
                && scan.best[other].0 >= AMBIGUOUS_RATIO * scan.best[deg].0
            {
                let near_equal = scan.best[other].0 >= NEAR_EQUAL_RATIO * scan.best[deg].0
                    && scan.valley(deg, other) <= SEPARATE_VALLEY_RATIO * scan.best[other].0;
                let clean = line_from_peak(img, click, r, &scan, other).is_some_and(|o| {
                    (o.d.0 * line.d.0 + o.d.1 * line.d.1).abs()
                        < MIN_CROSSING_DEG.to_radians().cos()
                        && o.distance(click).abs() <= r / 2.0
                });
                if clean || near_equal {
                    return Err("two stripes cross or meet near the click; click on the line farther from other paint".into());
                }
            }
            if dist > reach(line.width_px) {
                return Err(format!(
                    "the nearest stripe is {dist:.1} px from the click; click on the paint (zoom in), or turn snap off"
                ));
            }
            if line.rise_px > MAX_RISE_PX {
                return Err(format!(
                    "the stripe is smeared here (edges rise over {:.1} px; motion blur?), so its centre is not sharp; pick a still frame, or turn snap off",
                    line.rise_px
                ));
            }
            if let Some(h) = hint.as_ref() {
                // The earlier samples must lie along this stripe: the
                // chord from each (far enough to give a direction) runs
                // with it. A stripe at another angle is other paint.
                let q = line.foot(click);
                for e in [h.a, h.b] {
                    let (x, y) = (q.0 - e.0, q.1 - e.1);
                    let l = x.hypot(y);
                    if l >= MIN_CHORD_PX {
                        let c = ((x * line.d.0 + y * line.d.1) / l).abs().min(1.0);
                        let ang = c.acos().to_degrees();
                        if ang > DIR_TOLERANCE_DEG {
                            return Err(format!(
                                "the stripe here runs {ang:.0} deg off the direction to this line's other sample (other paint?); click on the line itself"
                            ));
                        }
                    }
                }
                let d = hint_dir.unwrap_or(line.d);
                if let Some(want) = expected_width(img, h, d, click)
                    && (line.width_px - want).abs() > (WIDTH_TOLERANCE * want).max(1.0)
                {
                    return Err(format!(
                        "the stripe here is {:.1} px wide but this line is {want:.1} px at its other samples (other paint?); click on the line itself",
                        line.width_px
                    ));
                }
            }
            if let Some(o) = paint_beside(img, &line, click) {
                return Err(format!(
                    "other paint runs beside the line {o:.1} px from the click, so the click could mean either; click on the line away from other paint"
                ));
            }
            if let Some(o) = rival_stripe(img, click, r, &scan, &line) {
                return Err(format!(
                    "another stripe runs beside or across the line {o:.1} px from the click, so the click could mean either; click on the line away from other paint"
                ));
            }
            if let Some(what) = click_section_mismatch(img, &line, click, r) {
                return Err(format!(
                    "at the click the line runs into other paint ({what}; the line is {:.1} px wide), so the click could mean either; click on the line away from other paint",
                    line.width_px
                ));
            }
            if let Some(o) = stray_paint(img, &line, click, bg) {
                return Err(format!(
                    "other paint lies {o:.1} px from the click, off the line, so the click could mean either; click on the line away from other paint"
                ));
            }
            let (u, v) = line.foot(click);
            return Ok(Snapped {
                u,
                v,
                detail: format!(
                    "line: moved {dist:.2} px; width {:.1} px; edge rise {:.1} px; {} sections, rms {:.2} px",
                    line.width_px, line.rise_px, line.stations, line.rms_px
                ),
            });
        }
    }
    Err("no stripe found under the click (zoom in and click on the paint, or turn snap off)".into())
}

/// Intersection of two fitted lines.
fn intersect(a: &LineFit, b: &LineFit) -> Option<(f64, f64)> {
    let den = a.d.0 * b.d.1 - a.d.1 * b.d.0;
    if den.abs() < 1e-9 {
        return None;
    }
    let w = (b.p.0 - a.p.0, b.p.1 - a.p.1);
    let t = (w.0 * b.d.1 - w.1 * b.d.0) / den;
    Some((a.p.0 + t * a.d.0, a.p.1 + t * a.d.1))
}

/// How far `x` lies beyond the kept cross-sections of `l`, along it.
fn gap(l: &LineFit, x: (f64, f64)) -> f64 {
    let t = (x.0 - l.p.0) * l.d.0 + (x.1 - l.p.1) * l.d.1;
    (l.span.0 - t).max(t - l.span.1).max(0.0)
}

/// Snaps a click to the crossing of the two stripes under it (their
/// centre lines, extended where paint stops short).
pub fn snap_crossing(img: &Luma, click: (f64, f64)) -> Result<Snapped, String> {
    let mut why = "no two stripes found under the click";
    for r in RADII {
        let Some(bg) = img.median_around(click, r) else {
            break;
        };
        let scan = scan(img, click, r, bg);
        let Some(d1) = scan.peak(None, None) else {
            continue;
        };
        let away = (d1, MIN_CROSSING_DEG.round() as usize);
        let Some(d2) = scan.peak(None, Some(away)) else {
            continue;
        };
        let (Some(a), Some(b)) = (
            line_from_peak(img, click, r, &scan, d1),
            line_from_peak(img, click, r, &scan, d2),
        ) else {
            continue;
        };
        let cos = (a.d.0 * b.d.0 + a.d.1 * b.d.1).abs();
        if cos > MIN_CROSSING_DEG.to_radians().cos() {
            why = "the two stripes found are nearly parallel";
            continue;
        }
        let Some(x) = intersect(&a, &b) else { continue };
        let dist = (x.0 - click.0).hypot(x.1 - click.1);
        if dist > r {
            why = "the stripes found cross too far from the click";
            continue;
        }
        if dist > reach(a.width_px.max(b.width_px)) {
            return Err(format!(
                "the crossing found is {dist:.1} px from the click; click on the crossing itself (zoom in), or turn snap off"
            ));
        }
        let sin = (1.0 - cos * cos).sqrt();
        if gap(&a, x) > MEET_WIDTHS * b.width_px / sin + a.step + 2.0
            || gap(&b, x) > MEET_WIDTHS * a.width_px / sin + b.step + 2.0
        {
            why = "the paint of the two stripes found does not meet here";
            continue;
        }
        let rise = a.rise_px.max(b.rise_px);
        if rise > MAX_RISE_PX {
            return Err(format!(
                "the stripes are smeared here (edges rise over {rise:.1} px; motion blur?), so the crossing is not sharp; pick a still frame, or turn snap off"
            ));
        }
        // Refit each line without the cross-sections the other stripe
        // reaches into (its paint in their skirt pulls them towards it;
        // at a T-junction that is all on one side). Stripe `o` at angle
        // `t` reaches a cross-section of `l` up to
        // (l.w / 2 + K) / tan t + (o.w / 2 + K) / sin t from the crossing.
        let tan = sin / cos.max(1e-9);
        let zone = |l: &LineFit, o: &LineFit| {
            (l.width_px / 2.0 + SKIRT_PX) / tan + (o.width_px / 2.0 + SKIRT_PX) / sin
        };
        let refit = |l: &LineFit, o: &LineFit| {
            fit_line(img, l.p, l.d, r, 0.75 * r, Some((x, zone(l, o))))
                .filter(|f| (f.d.0 * l.d.0 + f.d.1 * l.d.1).abs() > 0.999)
        };
        let (Some(a), Some(b)) = (refit(&a, &b), refit(&b, &a)) else {
            // A larger window leaves more of each stripe clear.
            why = "too little of the stripes is clear of the crossing to fit them";
            continue;
        };
        let Some(x) = intersect(&a, &b) else { continue };
        let dist = (x.0 - click.0).hypot(x.1 - click.1);
        let angle = cos.acos().to_degrees();
        return Ok(Snapped {
            u: x.0,
            v: x.1,
            detail: format!(
                "crossing: moved {dist:.2} px; angle {angle:.0} deg; widths {:.1} and {:.1} px; edge rise {rise:.1} px; rms {:.2} and {:.2} px",
                a.width_px, b.width_px, a.rms_px, b.rms_px
            ),
        });
    }
    Err(format!(
        "{why} (zoom in, click nearer the crossing, or turn snap off)"
    ))
}

/// 4-connected region of pixels at or above `level` from `seed`, inside
/// the window `(x0, y0, x1, y1)` (end-exclusive): the mask over the
/// window, its pixel count, and whether it reached the window's edge.
fn flood(
    img: &Luma,
    seed: (usize, usize),
    level: f64,
    (x0, y0, x1, y1): (usize, usize, usize, usize),
) -> (Vec<bool>, usize, bool) {
    let w = x1 - x0;
    let mut inside = vec![false; w * (y1 - y0)];
    let mut stack = vec![seed];
    let mut touches_edge = false;
    let mut count = 0usize;
    while let Some((i, j)) = stack.pop() {
        let k = (j - y0) * w + (i - x0);
        if inside[k] || img.px(i, j) < level {
            continue;
        }
        inside[k] = true;
        count += 1;
        if i == x0 || j == y0 || i + 1 == x1 || j + 1 == y1 {
            touches_edge = true;
            continue;
        }
        stack.extend([(i - 1, j), (i + 1, j), (i, j - 1), (i, j + 1)]);
    }
    (inside, count, touches_edge)
}

/// Pixels of the window within `outer` (Chebyshev distance) of `mask` but
/// farther than `inner`: the ring of ground around a mark.
fn ring(mask: &[bool], w: usize, h: usize, inner: usize, outer: usize) -> Vec<usize> {
    let mut dist = vec![usize::MAX; w * h];
    for (k, &m) in mask.iter().enumerate() {
        if m {
            dist[k] = 0;
        }
    }
    for step in 1..=outer {
        let prev = dist.clone();
        for j in 0..h {
            for i in 0..w {
                let k = j * w + i;
                if prev[k] != usize::MAX {
                    continue;
                }
                let near = (j.saturating_sub(1)..=(j + 1).min(h - 1)).any(|y| {
                    (i.saturating_sub(1)..=(i + 1).min(w - 1)).any(|x| prev[y * w + x] == step - 1)
                });
                if near {
                    dist[k] = step;
                }
            }
        }
    }
    (0..w * h)
        .filter(|&k| dist[k] != usize::MAX && dist[k] > inner && dist[k] <= outer)
        .collect()
}

/// How much of the bar its second moments describe a mask fills: each
/// pixel a unit square (`1/12` added to each variance), the bar's length
/// and width `sqrt(12 * variance)` along the two principal axes, so a
/// solid rectangle at any angle gives about 1.
fn bar_fill(mask: &[bool], w: usize) -> f64 {
    let pts: Vec<(f64, f64)> = mask
        .iter()
        .enumerate()
        .filter(|(_, m)| **m)
        .map(|(k, _)| ((k % w) as f64, (k / w) as f64))
        .collect();
    if pts.is_empty() {
        return 0.0;
    }
    let n = pts.len() as f64;
    let mu = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let mv = pts.iter().map(|p| p.1).sum::<f64>() / n;
    let (mut cuu, mut cuv, mut cvv) = (0.0, 0.0, 0.0);
    for p in &pts {
        cuu += (p.0 - mu) * (p.0 - mu);
        cuv += (p.0 - mu) * (p.1 - mv);
        cvv += (p.1 - mv) * (p.1 - mv);
    }
    let (cuu, cuv, cvv) = (cuu / n + 1.0 / 12.0, cuv / n, cvv / n + 1.0 / 12.0);
    // The product of the two principal variances is the determinant.
    let det = (cuu * cvv - cuv * cuv).max(f64::MIN_POSITIVE);
    n / (12.0 * det.sqrt())
}

/// Profile of `img` above `bg` from `c` along `d`, every PROFILE_STEP up
/// to `len` pixels; stops at the raster edge.
fn ray(img: &Luma, c: (f64, f64), d: (f64, f64), len: f64, bg: f64) -> Vec<f64> {
    let n = (len / PROFILE_STEP).ceil() as usize;
    (0..=n)
        .map_while(|i| {
            let t = i as f64 * PROFILE_STEP;
            img.at(c.0 + t * d.0, c.1 + t * d.1).map(|x| x - bg)
        })
        .collect()
}

/// Where a ray from inside a mark falls below `frac` of `top`, pixels.
fn ray_fall(g: &[f64], top: f64, frac: f64) -> Option<f64> {
    fall(g, 0, frac * top, 1).map(|i| i * PROFILE_STEP)
}

/// What the shape of a short mark says about its centroid: the 20-80 %
/// edge rise of its two sides and of its two ends (smear), and its length.
struct MarkShape {
    /// Largest rise across the mark (its long sides), pixels.
    rise_side: f64,
    /// Largest rise along it (its ends), pixels. An end is often oblique
    /// to the axis (a parallelogram in the image), which stretches the
    /// rise measured along the axis, so it has a looser limit.
    rise_end: f64,
    /// Between the half-maximum ends, pixels.
    length: f64,
}

fn mark_shape(
    img: &Luma,
    c: (f64, f64),
    axis: (f64, f64),
    bg: f64,
    reach: f64,
) -> Option<MarkShape> {
    let across = (-axis.1, axis.0);
    let (mut rise_side, mut rise_end): (f64, f64) = (0.0, 0.0);
    let mut length = 0.0;
    for (k, d) in [axis, (-axis.0, -axis.1), across, (-across.0, -across.1)]
        .into_iter()
        .enumerate()
    {
        let g = ray(img, c, d, reach, bg);
        let top = g
            .iter()
            .take((1.0 / PROFILE_STEP) as usize + 1)
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        if top < MIN_CONTRAST {
            return None;
        }
        // A ray that never falls to a fifth of the contrast inside the
        // window is smeared out of it.
        let r = match (ray_fall(&g, top, 0.8), ray_fall(&g, top, 0.2)) {
            (Some(a), Some(b)) => b - a,
            _ => f64::INFINITY,
        };
        if k < 2 {
            rise_end = rise_end.max(r);
            length += ray_fall(&g, top, 0.5).unwrap_or(f64::INFINITY);
        } else {
            rise_side = rise_side.max(r);
        }
    }
    Some(MarkShape {
        rise_side,
        rise_end,
        length,
    })
}

/// Snaps a click to the centroid of the bright blob under it (a short
/// mark seen whole). Refused when the mark is tiny, not under the click,
/// touches other paint or a change of ground shade, or is smeared.
///
/// The image of a mark's centre is not exactly its area centroid under
/// perspective: it lies towards the farther end by about `l * e / 3`,
/// where `l` is the mark's image length and `e` the relative change of
/// image scale along it. For the marks of SYN-P1, tight shots included,
/// that stays under about 0.1 px, and no placed centre there is off by
/// more than 0.38 px (docs/STATUS.md M2-02), so it is not corrected.
pub fn snap_centre(img: &Luma, click: (f64, f64)) -> Result<Snapped, String> {
    for r in [12.0, 24.0, 48.0, 96.0] {
        let Some(bg) = img.median_around(click, r) else {
            break;
        };
        let x0 = (click.0 - r).floor().max(0.0) as usize;
        let y0 = (click.1 - r).floor().max(0.0) as usize;
        let x1 = ((click.0 + r).ceil() as usize).min(img.width);
        let y1 = ((click.1 + r).ceil() as usize).min(img.height);
        if x1 <= x0 + 2 || y1 <= y0 + 2 {
            break;
        }
        let w = x1 - x0;
        let h = y1 - y0;
        // Seed: the brightest pixel within r / 3 of the click.
        let seek = r / 3.0;
        let mut seed: Option<(usize, usize)> = None;
        for j in y0..y1 {
            for i in x0..x1 {
                let (cu, cv) = (i as f64 + 0.5, j as f64 + 0.5);
                if (cu - click.0).hypot(cv - click.1) <= seek
                    && seed.is_none_or(|(si, sj)| img.px(i, j) > img.px(si, sj))
                {
                    seed = Some((i, j));
                }
            }
        }
        let Some((si, sj)) = seed else { continue };
        let peak = img.px(si, sj);
        if peak - bg < MIN_CONTRAST {
            return Err("no bright mark under the click".into());
        }
        let level = bg + 0.5 * (peak - bg);
        let (half_mask, count, touches_edge) = flood(img, (si, sj), level, (x0, y0, x1, y1));
        if touches_edge {
            continue;
        }
        // Reach: the click must be on the mark or right beside it.
        let off = (0..w * h)
            .filter(|&k| half_mask[k])
            .map(|k| {
                let (i, j) = (x0 + k % w, y0 + k / w);
                (i as f64 + 0.5 - click.0).hypot(j as f64 + 0.5 - click.1)
            })
            .fold(f64::INFINITY, f64::min);
        if off > CENTRE_REACH_PX {
            return Err(format!(
                "the nearest mark is {off:.1} px from the click; click on the mark itself (zoom in), or turn snap off"
            ));
        }
        if count < MIN_MARK_PX {
            return Err(format!(
                "the mark under the click is too small ({count} px) to centre to a fraction of a pixel; pick a larger mark or a crossing"
            ));
        }
        // Isolation: at a fifth of the contrast the mark must still stand
        // alone. A tick beside a sideline merges with it there, and its
        // centroid would be pulled; such a mark is refused.
        let low = bg + ISOLATION_LEVEL * (peak - bg);
        let (region, count_low, edge_low) = flood(img, (si, sj), low, (x0, y0, x1, y1));
        if edge_low || count_low > 3 * count + 12 {
            return Err(
                "the mark touches other paint here, so its centre is not clean (pick another mark)"
                    .into(),
            );
        }
        // Shape: one straight bar. A hash crossing or touching a line, or
        // merged with a larger blob, is not, and its centroid is not the
        // mark's centre.
        let fill = bar_fill(&half_mask, w);
        if fill < MIN_BAR_FILL {
            return Err(format!(
                "the paint under the click is not one short bar (it fills {:.0} % of the bar it spans: a mark joined to a line or other paint), so its centroid is not the mark's centre; pick another mark or a crossing",
                100.0 * fill
            ));
        }
        // The mark's region at the low level, grown by one pixel into its
        // skirt (only pixels below the low level, so neighbouring paint is
        // never taken in).
        let mut grown = region.clone();
        for j in 1..h - 1 {
            for i in 1..w - 1 {
                let k = j * w + i;
                if !region[k]
                    && img.px(x0 + i, y0 + j) < low
                    && (region[k - 1] || region[k + 1] || region[k - w] || region[k + w])
                {
                    grown[k] = true;
                }
            }
        }
        // The ground around the mark (2 to 4 px out) must be even: other
        // paint, a shade change or a shadow there would pull the centroid.
        // Its median is the background the centroid is weighted against.
        let mut ground: Vec<f64> = ring(&grown, w, h, 1, 4)
            .into_iter()
            .map(|k| img.px(x0 + k % w, y0 + k / w))
            .collect();
        if ground.len() < 8 {
            continue;
        }
        ground.sort_by(f64::total_cmp);
        let q = |p: f64| ground[((ground.len() - 1) as f64 * p).round() as usize];
        let ground_bg = q(0.5);
        let contrast = peak - ground_bg;
        if contrast < MIN_CONTRAST {
            return Err("no bright mark under the click".into());
        }
        if q(0.9) - q(0.1) > RING_RATIO * contrast || (bg - ground_bg).abs() > RING_RATIO * contrast
        {
            return Err(
                "the ground around the mark is not even (other paint, a shade change or a shadow touches it), so its centre would be pulled; pick another mark or a crossing"
                    .into(),
            );
        }
        // The contrast-weighted centroid, and the second moments for the
        // mark's axis.
        let (mut sw, mut su, mut sv) = (0.0, 0.0, 0.0);
        let mut px = Vec::new();
        for j in 0..h {
            for i in 0..w {
                if grown[j * w + i] {
                    let wt = (img.px(x0 + i, y0 + j) - ground_bg).max(0.0);
                    let (pu, pv) = ((x0 + i) as f64 + 0.5, (y0 + j) as f64 + 0.5);
                    sw += wt;
                    su += wt * pu;
                    sv += wt * pv;
                    px.push((pu, pv, wt));
                }
            }
        }
        if sw <= 0.0 {
            continue;
        }
        let (u, v) = (su / sw, sv / sw);
        let (mut cuu, mut cuv, mut cvv) = (0.0, 0.0, 0.0);
        for (pu, pv, wt) in px {
            cuu += wt * (pu - u) * (pu - u);
            cuv += wt * (pu - u) * (pv - v);
            cvv += wt * (pv - v) * (pv - v);
        }
        let theta = 0.5 * (2.0 * cuv).atan2(cuu - cvv);
        let axis = (theta.cos(), theta.sin());
        let Some(shape) = mark_shape(img, (u, v), axis, ground_bg, r) else {
            return Err("the mark's shape could not be measured (pick another mark)".into());
        };
        if shape.rise_side > MAX_RISE_PX || shape.rise_end > MAX_END_RISE_PX {
            return Err(format!(
                "the mark's edges are soft (they rise over {:.1} px across it, {:.1} px at its ends: motion blur, or an end seen edge-on), so its centre is not sharp; pick a still frame or a crossing, or turn snap off",
                shape.rise_side, shape.rise_end
            ));
        }
        let dist = (u - click.0).hypot(v - click.1);
        if dist > MAX_CENTRE_MOVE_PX {
            return Err(format!(
                "the centre found is {dist:.1} px from the click; click on the centre of the mark (zoom in), or turn snap off"
            ));
        }
        return Ok(Snapped {
            u,
            v,
            detail: format!(
                "centre: moved {dist:.2} px; {count} px above half contrast; length {:.1} px; bar fill {:.2}; edge rise {:.1} px, ends {:.1} px",
                shape.length, fill, shape.rise_side, shape.rise_end
            ),
        });
    }
    Err(
        "no whole mark found under the click (it may run off the window; zoom in or turn snap off)"
            .into(),
    )
}
