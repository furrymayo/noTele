//! "Sample this rectangle into include or exclude" (SPEC §10.2; D-027
//! item 7): the statistics of a rectangle of pixels become one
//! [`PaletteEntry`].
//!
//! Per axis (Y', Cb, Cr, colours by the chroma rule of [`crate::frame`]):
//! centre = median, inner semi-axis = `max((p98 - p2) / 2, 8)` codes (8 =
//! the LUT node spacing, [`MIN_INNER`]),
//! outer = `inner + max(margin, 0.5 * inner)`, default margin
//! [`DEFAULT_MARGIN`] = 24 codes. Deterministic: percentiles are taken from
//! the sorted values (nearest rank).

use crate::frame::FrameView;
use crate::{PaletteEntry, YCbCr10};

/// Default taper margin, codes.
pub const DEFAULT_MARGIN: f32 = 24.0;
/// Smallest inner semi-axis, codes: the LUT node spacing (D-027 g). A
/// smaller ellipsoid could not be represented by the table.
pub const MIN_INNER: f32 = crate::lut::LUT_STEP;

/// Why a rectangle cannot be sampled.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SampleError {
    /// Zero width or height.
    Empty,
    /// The rectangle leaves the frame.
    OutOfFrame {
        x: u32,
        y: u32,
        w: u32,
        h: u32,
        frame_w: u32,
        frame_h: u32,
    },
}

impl std::fmt::Display for SampleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SampleError::Empty => f.write_str("rectangle is empty"),
            SampleError::OutOfFrame {
                x,
                y,
                w,
                h,
                frame_w,
                frame_h,
            } => write!(
                f,
                "rectangle {x},{y},{w},{h} leaves the {frame_w}x{frame_h} frame"
            ),
        }
    }
}

impl std::error::Error for SampleError {}

/// Nearest-rank percentile `p` (0 to 100) of sorted `v` (non-empty).
fn percentile(sorted: &[f32], p: f64) -> f32 {
    let n = sorted.len();
    let rank = ((p / 100.0) * n as f64).ceil() as usize;
    sorted[rank.clamp(1, n) - 1]
}

/// A rectangle of pixels: `x, y` top-left, `w, h` size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

/// Samples the rectangle `r` of `frame` into an entry with `label` and
/// `group` (empty = none). `margin` is in codes (negative values count as
/// 0).
pub fn sample_rect(
    frame: &FrameView<'_>,
    r: Rect,
    margin: f32,
    label: &str,
    group: &str,
) -> Result<PaletteEntry, SampleError> {
    let Rect { x, y, w, h } = r;
    if w == 0 || h == 0 {
        return Err(SampleError::Empty);
    }
    let (fw, fh) = (frame.width(), frame.height());
    if x.checked_add(w).is_none_or(|e| e > fw) || y.checked_add(h).is_none_or(|e| e > fh) {
        return Err(SampleError::OutOfFrame {
            x,
            y,
            w,
            h,
            frame_w: fw,
            frame_h: fh,
        });
    }
    let n = (w as usize) * (h as usize);
    let mut axes: [Vec<f32>; 3] = [
        Vec::with_capacity(n),
        Vec::with_capacity(n),
        Vec::with_capacity(n),
    ];
    for row in y..y + h {
        for col in x..x + w {
            let c = frame.colour(col as usize, row as usize);
            for k in 0..3 {
                axes[k].push(c[k]);
            }
        }
    }
    let margin = if margin.is_finite() {
        margin.max(0.0)
    } else {
        0.0
    };
    let mut centre = [0u16; 3];
    let mut inner = [0f32; 3];
    let mut outer = [0f32; 3];
    for k in 0..3 {
        axes[k].sort_by(f32::total_cmp);
        let med = percentile(&axes[k], 50.0);
        let p2 = percentile(&axes[k], 2.0);
        let p98 = percentile(&axes[k], 98.0);
        centre[k] = med.round().clamp(0.0, 1023.0) as u16;
        inner[k] = (0.5 * (p98 - p2)).max(MIN_INNER);
        outer[k] = inner[k] + margin.max(0.5 * inner[k]);
    }
    Ok(PaletteEntry {
        label: label.to_owned(),
        group: group.to_owned(),
        centre: YCbCr10 {
            y: centre[0],
            cb: centre[1],
            cr: centre[2],
        },
        inner,
        outer,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frame::PlanarFrame;
    use notele_core::conformance::SplitMix64;

    fn rect(x: u32, y: u32, w: u32, h: u32) -> Rect {
        Rect { x, y, w, h }
    }

    /// A frame of Gaussian noise around a colour with known spread.
    fn noisy(
        w: u32,
        h: u32,
        base: [f64; 3],
        sigma: [f64; 3],
        seed: u64,
    ) -> (Vec<u16>, Vec<u16>, Vec<u16>) {
        let mut rng = SplitMix64::new(seed);
        let mut gauss = || {
            // Box-Muller.
            let u1 = rng.unit().max(1e-12);
            let u2 = rng.unit();
            (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
        };
        let n = (w * h) as usize;
        let mut y = Vec::with_capacity(n);
        for _ in 0..n {
            y.push((base[0] + sigma[0] * gauss()).round().clamp(4.0, 1019.0) as u16);
        }
        let mut cb = Vec::with_capacity(n / 2);
        let mut cr = Vec::with_capacity(n / 2);
        for _ in 0..n / 2 {
            cb.push((base[1] + sigma[1] * gauss()).round().clamp(4.0, 1019.0) as u16);
            cr.push((base[2] + sigma[2] * gauss()).round().clamp(4.0, 1019.0) as u16);
        }
        (y, cb, cr)
    }

    #[test]
    fn known_noise_gives_the_expected_entry() {
        let (w, h) = (200u32, 100u32);
        let (y, cb, cr) = noisy(w, h, [300.0, 480.0, 520.0], [6.0, 3.0, 2.0], 9);
        let f = FrameView::Planar16(PlanarFrame {
            width: w,
            height: h,
            y: &y,
            cb: &cb,
            cr: &cr,
        });
        let e = sample_rect(&f, rect(10, 10, 150, 80), DEFAULT_MARGIN, "turf", "turf").unwrap();
        assert_eq!(e.label, "turf");
        assert_eq!(e.group, "turf");
        assert!((i32::from(e.centre.y) - 300).abs() <= 1, "{:?}", e.centre);
        assert!((i32::from(e.centre.cb) - 480).abs() <= 1);
        assert!((i32::from(e.centre.cr) - 520).abs() <= 1);
        // p98 - p2 of a Gaussian is about 4.1 sigma, so inner is about
        // 2.05 sigma: 12.3 for Y'. The chroma mean of odd pixels halves the
        // variance there, so the chroma spread is a little under 2.05 sigma.
        assert!((e.inner[0] - 12.3).abs() < 2.0, "{:?}", e.inner);
        // Cb (sigma 3, about 6 codes) and Cr (sigma 2, about 4 codes) both
        // fall under the 8-code floor, the LUT node spacing.
        assert_eq!(MIN_INNER, 8.0);
        assert_eq!(e.inner[1], MIN_INNER, "{:?}", e.inner);
        assert_eq!(e.inner[2], MIN_INNER, "{:?}", e.inner);
        for k in 0..3 {
            assert_eq!(
                e.outer[k],
                e.inner[k] + DEFAULT_MARGIN.max(0.5 * e.inner[k])
            );
        }
        assert!(e.check("include", 0).is_ok());
        // Deterministic.
        assert_eq!(
            e,
            sample_rect(&f, rect(10, 10, 150, 80), DEFAULT_MARGIN, "turf", "turf").unwrap()
        );
        // A flat patch gives the minimum inner axis and `margin` as taper
        // when it is the larger term; a small margin gives 0.5 * inner.
        let (y2, cb2, cr2) = (vec![500u16; 64], vec![512u16; 32], vec![512u16; 32]);
        let flat = FrameView::Planar16(PlanarFrame {
            width: 8,
            height: 8,
            y: &y2,
            cb: &cb2,
            cr: &cr2,
        });
        let e = sample_rect(&flat, rect(0, 0, 8, 8), 1.0, "flat", "").unwrap();
        assert_eq!(e.inner, [MIN_INNER; 3]);
        assert_eq!(e.outer, [MIN_INNER + 0.5 * MIN_INNER; 3]);
        assert_eq!(e.group, "");
        let e = sample_rect(&flat, rect(0, 0, 8, 8), -5.0, "flat", "").unwrap();
        assert_eq!(e.outer, [MIN_INNER + 0.5 * MIN_INNER; 3]);
        assert_eq!(
            sample_rect(&flat, rect(0, 0, 0, 8), 1.0, "x", ""),
            Err(SampleError::Empty)
        );
        assert!(matches!(
            sample_rect(&flat, rect(4, 0, 8, 8), 1.0, "x", ""),
            Err(SampleError::OutOfFrame { .. })
        ));
        assert!(matches!(
            sample_rect(&flat, rect(u32::MAX, 0, 1, 1), 1.0, "x", ""),
            Err(SampleError::OutOfFrame { .. })
        ));
    }

    #[test]
    fn percentiles_are_nearest_rank() {
        let v: Vec<f32> = (1..=100).map(|i| i as f32).collect();
        assert_eq!(percentile(&v, 50.0), 50.0);
        assert_eq!(percentile(&v, 2.0), 2.0);
        assert_eq!(percentile(&v, 98.0), 98.0);
        assert_eq!(percentile(&v, 0.0), 1.0);
        assert_eq!(percentile(&v, 100.0), 100.0);
        assert_eq!(percentile(&[7.0], 50.0), 7.0);
    }
}
