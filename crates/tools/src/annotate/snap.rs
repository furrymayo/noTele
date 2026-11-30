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
//! assumed brighter than what surrounds it. Every failure is reported with
//! a reason and the click is kept as placed; nothing is guessed.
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
/// Margin beyond the half-maximum edges in a cross-section's centroid,
/// pixels (covers the blurred skirt of the stripe).
const CENTROID_MARGIN_PX: f64 = 1.5;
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
/// Background sides differing by more than this fraction of the stripe's
/// contrast are treated as a step (ramp background), see `cross_section`.
const BG_STEP_RATIO: f64 = 0.15;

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

/// Best score per scan angle: `(score above background, offset)`.
struct AngleScan {
    best: Vec<(f64, f64)>,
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
    }
    AngleScan { best }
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
}

/// One cross-section across a stripe: centre offset and width, or `None`
/// when no clean bump is there.
fn cross_section(img: &Luma, q: (f64, f64), n: (f64, f64), half: f64) -> Option<(f64, f64)> {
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
    // surround past a sideline), a straight ramp between them, so the
    // brighter side does not pull the centre; otherwise their pooled
    // median, which a short mark in one tail cannot move.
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
    let inner_top = f[len / 4..len - len / 4]
        .iter()
        .copied()
        .fold(f64::NEG_INFINITY, f64::max);
    let ramp = (bg_l - bg_r).abs() > BG_STEP_RATIO * (inner_top - pooled);
    let (c_l, c_r) = (
        (outer as f64 - 1.0) / 2.0,
        (len - outer) as f64 + (outer as f64 - 1.0) / 2.0,
    );
    let bg_at = |i: f64| {
        if ramp {
            bg_l + (bg_r - bg_l) * ((i - c_l) / (c_r - c_l))
        } else {
            pooled
        }
    };
    let g: Vec<f64> = (0..len).map(|i| f[i] - bg_at(i as f64)).collect();
    // The peak in the inner half.
    let lo = len / 4;
    let hi = len - len / 4;
    let (imax, &peak) = g[lo..hi]
        .iter()
        .enumerate()
        .max_by(|a, b| a.1.total_cmp(b.1))
        .map(|(i, p)| (i + lo, p))?;
    if peak < MIN_CONTRAST {
        return None;
    }
    let level = 0.5 * peak;
    let mut l = imax;
    while l > 0 && g[l - 1] >= level {
        l -= 1;
    }
    let mut r = imax;
    while r + 1 < len && g[r + 1] >= level {
        r += 1;
    }
    if l == 0 || r + 1 == len {
        return None;
    }
    // Linear interpolation of the level crossing on each side (the width).
    let left = (l - 1) as f64 + (level - g[l - 1]) / (g[l] - g[l - 1]);
    let right = r as f64 + (g[r] - level) / (g[r] - g[r + 1]);
    // The centre: the contrast-weighted centroid over the stripe plus a
    // margin of CENTROID_MARGIN_PX on each side. For an area-sampled
    // stripe this is unbiased up to the pixel-phase term, at most
    // 1 / (8 w) px, and that term averages out over cross-sections of an
    // oblique line; the half-maximum midpoint is biased more (up to about
    // 0.1 px at 3 px width).
    let m = (CENTROID_MARGIN_PX / PROFILE_STEP).round() as usize;
    let lo_c = l.saturating_sub(m);
    let hi_c = (r + m).min(len - 1);
    let (mut sw, mut st) = (0.0, 0.0);
    for (i, w) in g.iter().enumerate().take(hi_c + 1).skip(lo_c) {
        sw += w;
        st += w * i as f64;
    }
    if sw <= 0.0 {
        return None;
    }
    Some((t_of(st / sw), (right - left) * PROFILE_STEP))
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
fn fit_line(img: &Luma, p: (f64, f64), d: (f64, f64), len: f64, half: f64) -> Option<LineFit> {
    let n = (-d.1, d.0);
    let step = (len / 12.0).max(1.0);
    let k = (len / step).floor() as i64;
    let mut sec = Vec::new();
    for i in -k..=k {
        let s = i as f64 * step;
        let q = (p.0 + s * d.0, p.1 + s * d.1);
        if let Some((t, w)) = cross_section(img, q, n, half) {
            sec.push(((q.0 + t * n.0, q.1 + t * n.1), w));
        }
    }
    // Sections widened by a crossing marking or other paint are dropped.
    let mut widths: Vec<f64> = sec.iter().map(|s| s.1).collect();
    let med = median(&mut widths)?;
    sec.retain(|s| (s.1 - med).abs() <= (0.35 * med).max(1.0));
    let mut pts: Vec<(f64, f64)> = sec.iter().map(|s| s.0).collect();
    if pts.len() < MIN_STATIONS {
        return None;
    }
    // Robust refit: stations nudged by nearby paint (a tick beside a
    // sideline, the other line of a crossing) sit off the line by more than
    // the noise does; drop them by a MAD rule and refit.
    let (mut c, mut dd) = fit_points(&pts)?;
    for _ in 0..6 {
        let nn = (-dd.1, dd.0);
        let res = |q: &(f64, f64)| ((q.0 - c.0) * nn.0 + (q.1 - c.1) * nn.1).abs();
        let mut r: Vec<f64> = pts.iter().map(res).collect();
        let sigma = 1.4826 * median(&mut r)?;
        let thr = (3.0 * sigma).max(MIN_REJECT_PX);
        let before = pts.len();
        pts.retain(|q| res(q) <= thr);
        if pts.len() < MIN_STATIONS {
            return None;
        }
        (c, dd) = fit_points(&pts)?;
        if pts.len() == before {
            break;
        }
    }
    let nn = (-dd.1, dd.0);
    let ss: f64 = pts
        .iter()
        .map(|q| ((q.0 - c.0) * nn.0 + (q.1 - c.1) * nn.1).powi(2))
        .sum();
    let rms = (ss / pts.len() as f64).sqrt();
    let tried = (2 * k + 1) as usize;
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
    Some(LineFit {
        p: c,
        d: dd,
        width_px: med,
        stations: pts.len(),
        rms_px: rms,
        span,
        step,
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
    let first = fit_line(img, p, d, r, 0.75 * r)?;
    let second = fit_line(img, first.p, first.d, r, 0.75 * r)?;
    // A stripe wider than the window allows is found at a larger radius.
    (second.width_px <= MAX_WIDTH_OF_RADIUS * r).then_some(second)
}

fn deg_of(d: (f64, f64)) -> usize {
    let a = d.1.atan2(d.0).to_degrees().rem_euclid(180.0);
    (a.round() as usize) % 180
}

/// Snaps a click onto the centre line of the stripe under it. `hint` is a
/// direction the line is known to have (from earlier samples of the same
/// line), which keeps a nearby crossing line from being picked.
pub fn snap_line(
    img: &Luma,
    click: (f64, f64),
    hint: Option<(f64, f64)>,
) -> Result<Snapped, String> {
    let hint = hint.map(|d| (deg_of(d), 12usize));
    for r in RADII {
        let Some(bg) = img.median_around(click, r) else {
            break;
        };
        let scan = scan(img, click, r, bg);
        let Some(deg) = scan.peak(hint, None) else {
            continue;
        };
        if let Some(line) = line_from_peak(img, click, r, &scan, deg) {
            let dist = line.distance(click).abs();
            if dist > r {
                continue;
            }
            // With no direction hint, a second stripe through the window
            // at a clearly different angle (one that fits as a clean line
            // on its own) makes the pick ambiguous: refuse.
            if hint.is_none()
                && let Some(other) = scan.peak(None, Some((deg, MIN_CROSSING_DEG.round() as usize)))
                && scan.best[other].0 >= AMBIGUOUS_RATIO * scan.best[deg].0
                && let Some(o) = line_from_peak(img, click, r, &scan, other)
                && (o.d.0 * line.d.0 + o.d.1 * line.d.1).abs() < MIN_CROSSING_DEG.to_radians().cos()
                && o.distance(click).abs() <= r / 2.0
            {
                return Err("two stripes cross or meet near the click; click on the line farther from other paint".into());
            }
            if dist > reach(line.width_px) {
                return Err(format!(
                    "the nearest stripe is {dist:.1} px from the click; click on the paint (zoom in), or turn snap off"
                ));
            }
            let (u, v) = line.foot(click);
            return Ok(Snapped {
                u,
                v,
                detail: format!(
                    "line: moved {dist:.2} px; width {:.1} px; {} sections, rms {:.2} px",
                    line.width_px, line.stations, line.rms_px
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
        let angle = cos.acos().to_degrees();
        return Ok(Snapped {
            u: x.0,
            v: x.1,
            detail: format!(
                "crossing: moved {dist:.2} px; angle {angle:.0} deg; widths {:.1} and {:.1} px; rms {:.2} and {:.2} px",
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

/// Snaps a click to the centroid of the bright blob under it (a short
/// mark seen whole).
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
        let (_, count, touches_edge) = flood(img, (si, sj), level, (x0, y0, x1, y1));
        if touches_edge {
            continue;
        }
        if count < 3 {
            return Err("the mark under the click is too small to snap".into());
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
        // The mark's region at the low level, grown by one pixel into its
        // skirt (only pixels below the low level, so neighbouring paint is
        // never taken in); then the contrast-weighted centroid.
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
        let (mut sw, mut su, mut sv) = (0.0, 0.0, 0.0);
        for j in 0..h {
            for i in 0..w {
                if grown[j * w + i] {
                    let wt = (img.px(x0 + i, y0 + j) - bg).max(0.0);
                    sw += wt;
                    su += wt * ((x0 + i) as f64 + 0.5);
                    sv += wt * ((y0 + j) as f64 + 0.5);
                }
            }
        }
        if sw <= 0.0 {
            continue;
        }
        let (u, v) = (su / sw, sv / sw);
        let dist = (u - click.0).hypot(v - click.1);
        return Ok(Snapped {
            u,
            v,
            detail: format!("centre: moved {dist:.2} px; {count} px above half contrast"),
        });
    }
    Err(
        "no whole mark found under the click (it may run off the window; zoom in or turn snap off)"
            .into(),
    )
}
