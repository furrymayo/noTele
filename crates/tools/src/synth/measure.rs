//! The reprojection check (card M1-04, D7; acceptance 1): does the
//! ground-truth camera put every stripe's centre line where the clean
//! render painted it, within 0.05 px?
//!
//! Method, per frame: the clean pass (uniform turf of Y' code 152, white
//! paint of code 940, nothing else, one subframe at `t_s`) is rendered with
//! the same coverage code as the full pass. Coverage is recovered from the
//! produced 10-bit Y' plane, `c = (Y - 152) / (940 - 152)`. Along each
//! stripe's field centre line, about every 8 px of image, a cross-section
//! is taken along the image row (lines within 45 degrees of vertical) or
//! column (otherwise). In a window `[L, R)` of whole pixels holding the
//! whole cross-section with two zero-coverage pixels at each end, and a
//! pixel boundary `M` inside the fully covered interior, the row-averaged
//! edges are exact from area accounting: `a = M - Σ_{L<=i<M} c_i`,
//! `b = M + Σ_{M<=i<R} c_i`, measured centre `(a + b) / 2`. The truth is
//! the midpoint of the two stripe **edge** lines' crossings of that row
//! (`v = j + 0.5`), each found by solving for the parameter along the
//! offset segment and projecting through `notele-core`. Measured and true
//! quantities are then the same geometric thing (the midpoint of the two
//! edges on this row), so no perspective term enters. The image of the
//! field *centre* line at the row is also compared, as an informational
//! number (`centre_line_px`): it carries the second-order perspective
//! difference below, which is 0.23 px on a 6 ft boundary stripe seen 50 px
//! wide and was the only cause of the NFL preset failing acceptance 1
//! before this distinction was made (review round 1). The error is the
//! perpendicular distance.
//!
//! Expected error budget, so the measured number can be judged plausible:
//!
//! - coverage method: the footprint quad is an affine approximation of the
//!   pixel's true footprint; the unit test against 128 x 128 exact ray
//!   casts bounds the coverage error near 1e-3 of a pixel per edge pixel,
//!   so at most about 1e-3 px on each edge and on the centre;
//! - 10-bit quantisation of `c`: each pixel's coverage is known to
//!   `0.5 / 788 = 6.3e-4`; the two sums each hold a few pixels, so the
//!   edge errors are a few 1e-3 px worst case and the centre error smaller
//!   (the quantisation of the two edges is largely uncorrelated, and a
//!   common bias cancels in the mean);
//! - perspective (informational number only): the row meets the two stripe
//!   edges and the centre line at three points whose field positions are
//!   equally spaced; their image positions are a 1D projective map of
//!   those, so the midpoint of the imaged edges differs from the imaged
//!   centre by a second-order term of about `h * (w / 2) / D` with `h` the
//!   half width in pixels, `w` the stripe width and `D` the distance along
//!   the row's footprint to its vanishing point (tens of metres): 1e-3 to
//!   1e-2 px for 0.1 m lines, 0.2 px for 1.8 m boundary stripes. The
//!   acceptance number compares edge midpoints with edge midpoints and does
//!   not contain it;
//! - the pixel's vertical span averages the edge over one row; edge
//!   curvature from distortion is far below 1e-5 px.
//!
//! So a max of about 0.005 to 0.01 px is expected for the acceptance
//! number; 0.05 px is the acceptance.

use super::coverage::PaintSource;
use super::raster::{CLEAN_PAINT_RGB, CLEAN_TURF_RGB, Scene, Touch, Window};
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{MarkingGeometry, Surface};
use notele_core::geometry::{ImagePoint, SurfacePoint};

/// Count, max and root-mean-square of a non-negative error (mergeable).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Stats {
    pub count: u64,
    pub max: f64,
    pub sum_sq: f64,
}

impl Stats {
    pub fn add(&mut self, e: f64) {
        self.count += 1;
        // NaN must not hide: it becomes the max.
        if e.is_nan() || e > self.max {
            self.max = e;
        }
        self.sum_sq += e * e;
    }

    pub fn rms(&self) -> f64 {
        if self.count == 0 {
            0.0
        } else {
            (self.sum_sq / self.count as f64).sqrt()
        }
    }

    pub fn merge(&mut self, o: &Stats) {
        self.count += o.count;
        if o.max.is_nan() || o.max > self.max {
            self.max = o.max;
        }
        self.sum_sq += o.sum_sq;
    }
}

/// Sample spacing along a stripe, pixels of image.
pub const SAMPLE_SPACING_PX: f64 = 8.0;
/// A pixel counts as fully covered from this coverage (D7).
pub const FULL_COVERAGE: f64 = 0.999;
/// The acceptance limit (docs/PLAN.md M1-04).
pub const MAX_ERROR_PX: f64 = 0.05;

/// Why samples were left out, by reason (D7).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exclusions {
    /// The sample or its window leaves the rendered raster.
    pub off_raster: u64,
    /// The window leaves the lens's valid radius.
    pub off_radius: u64,
    /// Another marking's coverage touches the window.
    pub second_marking: u64,
    /// Within (projected half width + 2 px) of the stripe's end.
    pub near_end: u64,
    /// The pixel-centre row or column does not cross the segment inside
    /// its extent (the solve leaves `[0, 1]`).
    pub no_crossing: u64,
    /// The pixel under the truth has zero recovered coverage (should not
    /// happen; reported so it cannot hide).
    pub zero_coverage: u64,
    /// No interior pixel reaches [`FULL_COVERAGE`] (thin line; measured
    /// separately by centroid, informational).
    pub thin: u64,
}

impl Exclusions {
    #[allow(dead_code, reason = "for card M1-05's suite report")]
    pub fn total(&self) -> u64 {
        self.off_raster
            + self.off_radius
            + self.second_marking
            + self.near_end
            + self.no_crossing
            + self.zero_coverage
            + self.thin
    }
}

/// The reprojection result of one frame or a whole clip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Measurement {
    /// Perpendicular error of the area-accounting estimator, pixels.
    pub error_px: Stats,
    pub excluded: Exclusions,
    /// Thin lines: centroid estimator, informational.
    pub thin_error_px: Stats,
    /// The same measured centres against the image of the field centre
    /// line instead of the edge midpoint: informational, carries the
    /// second-order perspective term of wide stripes.
    pub centre_line_px: Stats,
    /// Stripes visited.
    pub stripes: u64,
}

impl Measurement {
    pub fn merge(&mut self, o: &Measurement) {
        self.error_px.merge(&o.error_px);
        self.thin_error_px.merge(&o.thin_error_px);
        self.centre_line_px.merge(&o.centre_line_px);
        let a = &mut self.excluded;
        let b = &o.excluded;
        a.off_raster += b.off_raster;
        a.off_radius += b.off_radius;
        a.second_marking += b.second_marking;
        a.near_end += b.near_end;
        a.no_crossing += b.no_crossing;
        a.zero_coverage += b.zero_coverage;
        a.thin += b.thin;
        self.stripes += o.stripes;
    }

    pub fn passes(&self) -> bool {
        self.error_px.count > 0 && self.error_px.max <= MAX_ERROR_PX
    }
}

/// The clean pass's exact turf and paint Y' codes.
pub fn clean_codes() -> (f64, f64) {
    let t = super::colour::ycbcr_codes(CLEAN_TURF_RGB)[0];
    let p = super::colour::ycbcr_codes(CLEAN_PAINT_RGB)[0];
    (t.round(), p.round())
}

/// The row-averaged edges `(a, b)` from whole-pixel coverages
/// `c[L..R)` (index 0 is pixel `L`) and a boundary `M` inside the fully
/// covered interior: `a = M - Σ_{L<=i<M} c_i`, `b = M + Σ_{M<=i<R} c_i`.
pub fn edges_from_coverage(c: &[f64], l: i64, m: i64) -> (f64, f64) {
    let split = (m - l).clamp(0, c.len() as i64) as usize;
    let left: f64 = c[..split].iter().sum();
    let right: f64 = c[split..].iter().sum();
    (m as f64 - left, m as f64 + right)
}

/// Whether any touch in `touches` (sorted by pixel) on `pixel` belongs to a
/// marking other than `own`.
fn other_marking_touches(scene: &Scene<'_>, touches: &[Touch], pixel: u32, own: u16) -> bool {
    let start = touches.partition_point(|t| t.pixel < pixel);
    touches[start..]
        .iter()
        .take_while(|t| t.pixel == pixel)
        .any(|t| {
            t.paint != own
                && scene
                    .paints
                    .get(t.paint as usize)
                    .is_some_and(|p| matches!(p.source, PaintSource::Marking(_)))
        })
}

/// Which way a cross-section runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Along the row `j`: the window is in `u`.
    Row(i64),
    /// Along the column `i`: the window is in `v`.
    Col(i64),
}

impl Axis {
    /// Pixel `(u, v)` of position `i` along the cross-section.
    pub fn pixel(self, i: i64) -> (i64, i64) {
        match self {
            Axis::Row(j) => (i, j),
            Axis::Col(c) => (c, i),
        }
    }
}

/// One cross-section of a stripe marking, before any pixel is read: where
/// it is, which way it runs, and the analytic truth along it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Section {
    /// Index of the marking in `FieldModel::markings` (= its paint index).
    pub marking: usize,
    pub axis: Axis,
    /// `|n_u|` (row cut) or `|n_v|` (column cut) of the image line: an
    /// error along the axis times this is the perpendicular error.
    pub perp: f64,
    /// Midpoint of the two projected edges' crossings of the pixel-centre
    /// row (column), along the axis.
    pub truth: f64,
    /// The projected field centre line's crossing (informational).
    pub centre_line_truth: f64,
    /// Projected half width of the stripe here, px.
    pub half_w: f64,
}

/// Every cross-section of every stripe marking, about every
/// [`SAMPLE_SPACING_PX`] of image. Samples left out on geometry alone (off
/// the raster, off the valid radius, near an end, no crossing) are counted
/// in `excluded`; `stripes` counts the stripe markings visited.
pub fn sections(
    scene: &Scene<'_>,
    cam: &CameraModel,
    window: &Window,
    excluded: &mut Exclusions,
    stripes: &mut u64,
) -> Vec<Section> {
    let mut out = Vec::new();
    let w = i64::from(window.width);
    let h = i64::from(window.height);
    let wx0 = i64::from(window.x0);
    let wy0 = i64::from(window.y0);
    let surface = &scene.spec.surface;

    for (k, marking) in scene.field.markings.iter().enumerate() {
        let MarkingGeometry::Stripe { a, b, width_m } = &marking.geometry else {
            continue;
        };
        if u16::try_from(k).is_err() {
            continue;
        }
        *stripes += 1;
        let (a, b, width_m) = (*a, *b, *width_m);
        let seg = |u: f64| SurfacePoint::new(a.x + u * (b.x - a.x), a.y + u * (b.y - a.y));
        let proj = |u: f64| cam.project(surface.point(seg(u)));
        // Field normal of the stripe (unit, in the surface plane).
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len = dx.hypot(dy);
        if len <= 0.0 {
            continue;
        }
        let nf = (-dy / len, dx / len);

        // Image arc length, then samples about every 8 px.
        const STEPS: usize = 64;
        let mut arc = 0.0;
        let mut prev = proj(0.0);
        for s in 1..=STEPS {
            let p = proj(s as f64 / STEPS as f64);
            if let (Some(p0), Some(p1)) = (prev, p) {
                arc += p0.distance(p1);
            }
            prev = p;
        }
        if arc <= 0.0 {
            continue;
        }
        let n = ((arc / SAMPLE_SPACING_PX).ceil() as usize).max(1);
        let end_a = proj(0.0);
        let end_b = proj(1.0);

        for s in 0..=n {
            let u0 = s as f64 / n as f64;
            // Unprojectable (behind the camera or beyond the valid radius)
            // or outside the window: not on the raster.
            let Some(p) = proj(u0) else {
                excluded.off_raster += 1;
                continue;
            };
            if p.u < wx0 as f64
                || p.u >= (wx0 + w) as f64
                || p.v < wy0 as f64
                || p.v >= (wy0 + h) as f64
            {
                excluded.off_raster += 1;
                continue;
            }
            let Some(t) = tangent(&proj, u0) else {
                excluded.no_crossing += 1;
                continue;
            };
            let axis = if t.1.abs() >= t.0.abs() {
                Axis::Row(p.v.floor() as i64)
            } else {
                Axis::Col(p.u.floor() as i64)
            };
            // Solve for the crossing of the pixel-centre line.
            let target = match axis {
                Axis::Row(j) => j as f64 + 0.5,
                Axis::Col(i) => i as f64 + 0.5,
            };
            let coord = |q: ImagePoint| match axis {
                Axis::Row(_) => q.v,
                Axis::Col(_) => q.u,
            };
            let Some((u_star, p_star)) = solve_crossing(&proj, u0, target, &coord) else {
                excluded.no_crossing += 1;
                continue;
            };
            let Some(t) = tangent(&proj, u_star) else {
                excluded.no_crossing += 1;
                continue;
            };
            let tn = t.0.hypot(t.1);
            // |n_u| for a row cut (perpendicular per unit of u), |n_v| for a
            // column cut.
            let perp = match axis {
                Axis::Row(_) => t.1.abs() / tn,
                Axis::Col(_) => t.0.abs() / tn,
            };
            let centre_line_truth = match axis {
                Axis::Row(_) => p_star.u,
                Axis::Col(_) => p_star.v,
            };
            // Projected half width at this point.
            let sp = seg(u_star);
            let q1 = cam.project(surface.point(SurfacePoint::new(
                sp.x + nf.0 * 0.5 * width_m,
                sp.y + nf.1 * 0.5 * width_m,
            )));
            let q2 = cam.project(surface.point(SurfacePoint::new(
                sp.x - nf.0 * 0.5 * width_m,
                sp.y - nf.1 * 0.5 * width_m,
            )));
            let (Some(q1), Some(q2)) = (q1, q2) else {
                excluded.off_radius += 1;
                continue;
            };
            let half_w = 0.5 * q1.distance(q2);
            let near_end = [end_a, end_b]
                .iter()
                .flatten()
                .any(|e| e.distance(p_star) < half_w + 2.0);
            if near_end {
                excluded.near_end += 1;
                continue;
            }
            // The two edge lines' crossings of the same row (column): the
            // truth the measured edge midpoint is compared with.
            let mut edge_truth = [0.0; 2];
            let mut edges_ok = true;
            for (e, side) in [1.0, -1.0].into_iter().enumerate() {
                let proj_edge = |u: f64| {
                    let c = seg(u);
                    cam.project(surface.point(SurfacePoint::new(
                        c.x + side * nf.0 * 0.5 * width_m,
                        c.y + side * nf.1 * 0.5 * width_m,
                    )))
                };
                match solve_crossing(&proj_edge, u_star, target, &coord) {
                    Some((_, pe)) => {
                        edge_truth[e] = match axis {
                            Axis::Row(_) => pe.u,
                            Axis::Col(_) => pe.v,
                        }
                    }
                    None => edges_ok = false,
                }
            }
            if !edges_ok {
                excluded.no_crossing += 1;
                continue;
            }
            out.push(Section {
                marking: k,
                axis,
                perp,
                truth: 0.5 * (edge_truth[0] + edge_truth[1]),
                centre_line_truth,
                half_w,
            });
        }
    }
    out
}

/// Why a cross-section's pixel window could not be formed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowMiss {
    /// The window would leave the raster (or grow past its limit).
    OffRaster,
    /// The pixel under the truth has zero coverage.
    ZeroCoverage,
    /// A window end lies beyond the lens's valid radius.
    OffRadius,
}

/// The pixel window `[l, r)` along `sec`'s axis: the run of pixels with
/// coverage above zero through the pixel under the truth, plus two
/// zero-coverage pixels at each end. `at(i)` is the coverage at position
/// `i` along the axis (`None` off the raster).
pub fn section_window(
    sec: &Section,
    cam: &CameraModel,
    at: &dyn Fn(i64) -> Option<f64>,
) -> Result<(i64, i64), WindowMiss> {
    let i_c = sec.truth.floor() as i64;
    let c_centre = at(i_c).ok_or(WindowMiss::OffRaster)?;
    if c_centre <= 0.0 {
        return Err(WindowMiss::ZeroCoverage);
    }
    let limit = (4.0 * sec.half_w + 24.0).ceil() as i64;
    let mut lo = i_c;
    let mut hit_edge = false;
    while i_c - lo < limit {
        match at(lo - 1) {
            Some(c) if c > 0.0 => lo -= 1,
            Some(_) => break,
            None => {
                hit_edge = true;
                break;
            }
        }
    }
    let mut hi = i_c;
    while hi - i_c < limit {
        match at(hi + 1) {
            Some(c) if c > 0.0 => hi += 1,
            Some(_) => break,
            None => {
                hit_edge = true;
                break;
            }
        }
    }
    if hit_edge || i_c - lo >= limit || hi - i_c >= limit {
        return Err(WindowMiss::OffRaster);
    }
    let l = lo - 2;
    let r = hi + 3; // exclusive
    if (l..r).any(|i| at(i).is_none()) {
        return Err(WindowMiss::OffRaster);
    }
    // Both window ends inside the valid radius.
    let (e0, e1) = match sec.axis {
        Axis::Row(j) => (
            ImagePoint::new(l as f64, j as f64 + 0.5),
            ImagePoint::new(r as f64, j as f64 + 0.5),
        ),
        Axis::Col(i) => (
            ImagePoint::new(i as f64 + 0.5, l as f64),
            ImagePoint::new(i as f64 + 0.5, r as f64),
        ),
    };
    if cam.undistort(e0).is_none() || cam.undistort(e1).is_none() {
        return Err(WindowMiss::OffRadius);
    }
    Ok((l, r))
}

/// A cross-section's centre from the coverages `cov` of the window
/// starting at pixel `l`: the area-accounting edge midpoint about the fully
/// covered pixel nearest `truth` (`Some((centre, true))`, a wide line),
/// else the coverage centroid (`Some((centre, false))`, a thin line).
/// `None` when the window holds no coverage.
pub fn section_centre(cov: &[f64], l: i64, truth: f64) -> Option<(f64, bool)> {
    let full = (0..cov.len())
        .filter(|k| cov[*k] >= FULL_COVERAGE)
        .min_by(|x, y| {
            let dx = ((l + *x as i64) as f64 + 0.5 - truth).abs();
            let dy = ((l + *y as i64) as f64 + 0.5 - truth).abs();
            dx.total_cmp(&dy)
        });
    match full {
        Some(k) => {
            let (ea, eb) = edges_from_coverage(cov, l, l + k as i64);
            Some((0.5 * (ea + eb), true))
        }
        None => {
            let wsum: f64 = cov.iter().sum();
            (wsum > 0.0).then(|| {
                let first: f64 = cov
                    .iter()
                    .enumerate()
                    .map(|(k, c)| c * ((l + k as i64) as f64 + 0.5))
                    .sum();
                (first / wsum, false)
            })
        }
    }
}

/// Measures every stripe marking of the scene on the clean pass's Y'
/// plane of `window` (`y_plane` is row-major over the window).
pub fn measure_frame(
    scene: &Scene<'_>,
    cam: &CameraModel,
    y_plane: &[u16],
    window: &Window,
    touches: &[Touch],
) -> Measurement {
    let mut m = Measurement::default();
    let (yt, yp) = clean_codes();
    let scale = 1.0 / (yp - yt);
    let w = i64::from(window.width);
    let h = i64::from(window.height);
    let wx0 = i64::from(window.x0);
    let wy0 = i64::from(window.y0);
    let code = |u: i64, v: i64| -> Option<f64> {
        let x = u - wx0;
        let y = v - wy0;
        if x < 0 || y < 0 || x >= w || y >= h {
            return None;
        }
        let idx = (y * w + x) as usize;
        y_plane.get(idx).map(|&c| (f64::from(c) - yt) * scale)
    };
    let pixel_index = |u: i64, v: i64| -> u32 { ((v - wy0) * w + (u - wx0)) as u32 };

    let secs = sections(scene, cam, window, &mut m.excluded, &mut m.stripes);
    for sec in &secs {
        let own = sec.marking as u16;
        let at = |i: i64| {
            let (u, v) = sec.axis.pixel(i);
            code(u, v)
        };
        let (l, r) = match section_window(sec, cam, &at) {
            Ok(lr) => lr,
            Err(WindowMiss::OffRaster) => {
                m.excluded.off_raster += 1;
                continue;
            }
            Err(WindowMiss::ZeroCoverage) => {
                m.excluded.zero_coverage += 1;
                continue;
            }
            Err(WindowMiss::OffRadius) => {
                m.excluded.off_radius += 1;
                continue;
            }
        };
        // Another marking in the window?
        let second = (l..r).any(|i| {
            let (u, v) = sec.axis.pixel(i);
            other_marking_touches(scene, touches, pixel_index(u, v), own)
        });
        if second {
            m.excluded.second_marking += 1;
            continue;
        }
        let cov: Vec<f64> = (l..r).map(|i| at(i).unwrap_or(0.0)).collect();
        match section_centre(&cov, l, sec.truth) {
            None => m.excluded.zero_coverage += 1,
            Some((centre, false)) => {
                m.excluded.thin += 1;
                m.thin_error_px.add(((centre - sec.truth) * sec.perp).abs());
            }
            Some((centre, true)) => {
                m.error_px.add(((centre - sec.truth) * sec.perp).abs());
                m.centre_line_px
                    .add(((centre - sec.centre_line_truth) * sec.perp).abs());
            }
        }
    }
    m
}

/// Image tangent of the projected segment at parameter `u` (central
/// difference, one-sided at the ends).
fn tangent(proj: &impl Fn(f64) -> Option<ImagePoint>, u: f64) -> Option<(f64, f64)> {
    let du = 1e-4;
    let u0 = (u - du).max(0.0);
    let u1 = (u + du).min(1.0);
    let (p0, p1) = (proj(u0)?, proj(u1)?);
    let t = (p1.u - p0.u, p1.v - p0.v);
    (t.0.hypot(t.1) > 0.0).then_some(t)
}

/// Solves `coord(proj(u)) = target` for `u` near `u0` by safeguarded
/// Newton iteration with a numerical derivative. `None` when the crossing
/// leaves the segment or the projection fails.
fn solve_crossing(
    proj: &impl Fn(f64) -> Option<ImagePoint>,
    u0: f64,
    target: f64,
    coord: &impl Fn(ImagePoint) -> f64,
) -> Option<(f64, ImagePoint)> {
    let mut u = u0;
    for _ in 0..12 {
        let p = proj(u)?;
        let g = coord(p) - target;
        if g.abs() < 1e-10 {
            return Some((u, p));
        }
        let du = 1e-5;
        let (ua, ub) = ((u - du).max(0.0), (u + du).min(1.0));
        let (pa, pb) = (proj(ua)?, proj(ub)?);
        let slope = (coord(pb) - coord(pa)) / (ub - ua);
        if !(slope.is_finite() && slope.abs() > 1e-12) {
            return None;
        }
        u -= g / slope;
        if !(-1e-6..=1.0 + 1e-6).contains(&u) {
            return None;
        }
        u = u.clamp(0.0, 1.0);
    }
    let p = proj(u)?;
    ((coord(p) - target).abs() < 1e-6).then_some((u, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_algebra_on_the_hand_example() {
        // Edges at 10.3 and 13.6: pixels 10..14 carry 0.7, 1, 1, 0.6; the
        // window [8, 16) has two zero pixels at each end; M = 12.
        let cov = [0.0, 0.0, 0.7, 1.0, 1.0, 0.6, 0.0, 0.0];
        let (a, b) = edges_from_coverage(&cov, 8, 12);
        assert!((a - 10.3).abs() < 1e-12, "{a}");
        assert!((b - 13.6).abs() < 1e-12, "{b}");
        assert!((0.5 * (a + b) - 11.95).abs() < 1e-12);
        // M at the other full pixel's left boundary gives the same answer.
        let (a2, b2) = edges_from_coverage(&cov, 8, 11);
        assert!((a2 - 10.3).abs() < 1e-12 && (b2 - 13.6).abs() < 1e-12);
        // M = 13 (the right boundary of the last full pixel) also works.
        let (a3, b3) = edges_from_coverage(&cov, 8, 13);
        assert!((a3 - 10.3).abs() < 1e-12 && (b3 - 13.6).abs() < 1e-12);
        // Through the clean codes: quantised coverage stays within budget.
        let (yt, yp) = clean_codes();
        assert_eq!((yt, yp), (152.0, 940.0));
        let codes: Vec<f64> = cov
            .iter()
            .map(|c| f64::from(super::super::colour::quantise(yt + c * (yp - yt))))
            .collect();
        let rec: Vec<f64> = codes.iter().map(|y| (y - yt) / (yp - yt)).collect();
        let (qa, qb) = edges_from_coverage(&rec, 8, 12);
        assert!((0.5 * (qa + qb) - 11.95).abs() < 2.0 * 0.5 / 788.0);
        assert_eq!(rec[0], 0.0);
        assert_eq!(rec[3], 1.0);
    }

    #[test]
    fn stats_merge_keeps_count_max_and_rms() {
        let mut a = Stats::default();
        for e in [0.1, 0.2, 0.3] {
            a.add(e);
        }
        let mut b = Stats::default();
        for e in [0.5, 0.05] {
            b.add(e);
        }
        let mut all = Stats::default();
        for e in [0.1, 0.2, 0.3, 0.5, 0.05] {
            all.add(e);
        }
        a.merge(&b);
        assert_eq!(a.count, 5);
        assert_eq!(a.max, 0.5);
        assert!((a.rms() - all.rms()).abs() < 1e-12);
        let mut empty = Stats::default();
        empty.merge(&Stats::default());
        assert_eq!(empty.count, 0);
        empty.merge(&b);
        assert_eq!((empty.count, empty.max), (2, 0.5));
        assert!((empty.rms() - b.rms()).abs() < 1e-12);
        let mut n = Stats::default();
        n.add(f64::NAN);
        assert!(n.max.is_nan());
    }
}
