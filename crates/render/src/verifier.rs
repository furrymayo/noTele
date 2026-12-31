//! Polarity-free verifier (SPEC §8.3, D-031 f; card M3-07).
//!
//! Checks the pose being aired against the pixels being aired: project the
//! field model's `Line` markings with that pose and sample luma along each
//! projected centre line against two parallel lines just outside the
//! stripe. A sample is valid when both outside samples are keyed paintable;
//! it hits when the centre differs from both sides in the same direction by
//! at least the configured contrast (dark lines on light wood and light
//! lines on dark paint alike). Markings flagged not verifiable at
//! calibration are never sampled. The score is hits over valid samples,
//! `None` with fewer than the configured minimum valid samples; a fixed
//! pose takes the lower of that and the worst marking's own hit rate
//! ([`VerifierScore::fixed_score`], D-054).
//!
//! The outside lines sit one full stripe width from the centre line (half a
//! width outside each painted edge), the same geometry calibration measured
//! the marking's contrast with (`calibrate venue`), and samples are spaced
//! [`SAMPLE_STEP_M`] along the line, at the centres of equal intervals so
//! that line ends and junctions are not sampled.

use std::collections::BTreeSet;

use notele_core::camera::Projection;
use notele_core::field::{FieldModel, MarkingClass, MarkingGeometry, Surface};
use notele_core::geometry::SurfacePoint;

use crate::stillness::{MatteView, bilinear};

/// Spacing of samples along a centre line, metres.
pub const SAMPLE_STEP_M: f64 = 0.25;

/// Fewer valid samples than this and the score is `None` (SPEC §8.3).
/// Provisional: 20 samples is 5 m of visible line at the sample spacing, so
/// one sample is a 5 % step in the score and a score of 0.8 needs at least
/// 16 hits.
pub const MIN_VALID_SAMPLES: u32 = 20;

/// A marking needs this many valid samples on a frame to enter the
/// fixed-pose worst-marking score (D-054). Provisional: 2 m of line.
pub const MIN_MARKING_VALID: u32 = 8;

/// Image directions the fixed-pose score checks (D-054): this many, evenly
/// spaced over 180 degrees (15 degrees apart).
pub const DIRECTION_BINS: usize = 12;

/// A sample sees an image shift along a direction when its line's normal is
/// within 60 degrees of it (|cos| at least this): a shift `d` then moves the
/// line across itself by at least `d / 2`.
pub const DIRECTION_MIN_COS: f64 = 0.5;

/// Every direction needs this many valid samples that see it, or the fixed
/// pose is not verifiable on that frame (D-054). Provisional: 2 m of line.
pub const MIN_DIRECTION_VALID: u32 = 8;

/// At calibration a marking stays verifiable for a fixed pose only if this
/// share of its valid samples hit on the calibration frame (D-054); a
/// marking that does not match its own calibration picture would read as a
/// moved camera on every frame.
pub const CAL_MIN_HIT_RATE: f64 = 0.95;

/// One frame's verifier result.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct VerifierScore {
    pub hits: u32,
    pub valid: u32,
    /// Samples whose three positions project into the raster.
    pub in_view: u32,
    /// Fixed pose: the lowest hit rate of any marking with at least
    /// [`MIN_MARKING_VALID`] valid samples ([`verify_groups`]).
    pub worst_marking: Option<f64>,
    /// Fixed pose: the lowest hit rate over the [`DIRECTION_BINS`] image
    /// directions, each over the valid samples that see it; `None` when a
    /// direction has fewer than [`MIN_DIRECTION_VALID`] such samples, or
    /// when not computed ([`verify`]).
    pub worst_direction: Option<f64>,
}

impl VerifierScore {
    /// Hits over valid samples; `None` below `min_valid` valid samples.
    pub fn score(&self, min_valid: u32) -> Option<f64> {
        (self.valid >= min_valid.max(1)).then(|| f64::from(self.hits) / f64::from(self.valid))
    }

    /// The fixed-pose score (D-054): the lowest of [`Self::score`], the worst
    /// marking's and the worst image direction's hit rate, and `None` when
    /// some image direction is not seen by enough valid samples. A pose
    /// error moves the lines across its direction and not the lines along
    /// it: pooled, the lines along it keep the score up while the others
    /// all miss, and with no line across it nothing can see it at all. A
    /// fixed pose is verified only when every direction is seen and
    /// matches.
    pub fn fixed_score(&self, min_valid: u32) -> Option<f64> {
        let g = self.score(min_valid)?;
        let d = self.worst_direction?;
        Some(self.worst_marking.map_or(g, |w| w.min(g)).min(d))
    }
}

/// One sample: `None` outside the raster, `Some(None)` not valid (an
/// outside sample not paintable), `Some(Some(hit))` valid.
fn check(
    t: &SampleTriple,
    luma: &[u16],
    width: u32,
    height: u32,
    matte: &MatteView<'_>,
    contrast_codes: f64,
    offset: (f64, f64),
) -> Option<Option<bool>> {
    let at = |p: (f64, f64)| (p.0 + offset.0, p.1 + offset.1);
    let (c, l, r) = (at(t.0), at(t.1), at(t.2));
    let vc = bilinear(luma, width, height, c.0, c.1)?;
    let vl = bilinear(luma, width, height, l.0, l.1)?;
    let vr = bilinear(luma, width, height, r.0, r.1)?;
    if !(matte.paintable(l.0, l.1) && matte.paintable(r.0, r.1)) {
        return Some(None);
    }
    let (a, b) = (vc - vl, vc - vr);
    Some(Some(
        (a >= contrast_codes && b >= contrast_codes)
            || (a <= -contrast_codes && b <= -contrast_codes),
    ))
}

/// [`verify`] per marking, with the worst marking's and the worst image
/// direction's hit rate (D-054).
pub fn verify_groups(
    groups: &[(String, Vec<SampleTriple>)],
    luma: &[u16],
    width: u32,
    height: u32,
    matte: &MatteView<'_>,
    contrast_codes: f64,
) -> VerifierScore {
    let mut total = VerifierScore::default();
    if !(contrast_codes.is_finite() && contrast_codes > 0.0) {
        return total;
    }
    let dirs: Vec<(f64, f64)> = (0..DIRECTION_BINS)
        .map(|k| {
            let a = std::f64::consts::PI * k as f64 / DIRECTION_BINS as f64;
            (a.cos(), a.sin())
        })
        .collect();
    let mut bins = [(0u32, 0u32); DIRECTION_BINS];
    for (_, samples) in groups {
        let (mut hits, mut valid) = (0u32, 0u32);
        for t in samples {
            let Some(c) = check(t, luma, width, height, matte, contrast_codes, (0.0, 0.0)) else {
                continue;
            };
            total.in_view += 1;
            let Some(hit) = c else {
                continue;
            };
            valid += 1;
            hits += u32::from(hit);
            // The line's normal in the image: centre to an outside sample.
            let (nx, ny) = (t.1.0 - t.0.0, t.1.1 - t.0.1);
            let len = nx.hypot(ny);
            if len.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                continue;
            }
            for (bin, (ux, uy)) in bins.iter_mut().zip(&dirs) {
                if ((ux * nx + uy * ny) / len).abs() >= DIRECTION_MIN_COS {
                    bin.0 += u32::from(hit);
                    bin.1 += 1;
                }
            }
        }
        total.hits += hits;
        total.valid += valid;
        if valid >= MIN_MARKING_VALID {
            let r = f64::from(hits) / f64::from(valid);
            total.worst_marking = Some(total.worst_marking.map_or(r, |w: f64| w.min(r)));
        }
    }
    total.worst_direction = bins.iter().try_fold(1.0f64, |w, &(h, v)| {
        (v >= MIN_DIRECTION_VALID).then(|| w.min(f64::from(h) / f64::from(v)))
    });
    total
}

/// The markings a fixed pose verifies with (SPEC §8.3, D-054): median
/// polarity-free contrast on the calibration frame at least twice the
/// configured contrast, and at least [`CAL_MIN_HIT_RATE`] of valid samples
/// hitting there. A marking without a valid sample on the calibration
/// frame is not verifiable: nothing showed that it matches.
pub fn calibration_verifiable(
    groups: Vec<(String, Vec<SampleTriple>)>,
    luma: &[u16],
    width: u32,
    height: u32,
    matte: &MatteView<'_>,
    contrast_codes: f64,
) -> Vec<(String, Vec<SampleTriple>)> {
    groups
        .into_iter()
        .filter(|(_, s)| {
            let Some(c) = marking_contrast(s, luma, width, height, matte) else {
                return false;
            };
            let v = verify(s, luma, width, height, matte, contrast_codes, (0.0, 0.0));
            c >= 2.0 * contrast_codes && f64::from(v.hits) >= CAL_MIN_HIT_RATE * f64::from(v.valid)
        })
        .collect()
}

/// The three image positions of one sample: centre, left, right (pixels).
pub type SampleTriple = ((f64, f64), (f64, f64), (f64, f64));

/// The sample positions of every verifiable `Line` marking of `field`
/// projected through `view`. Computed once per pose; a fixed pose computes
/// it once per calibration.
pub fn sample_positions(
    field: &FieldModel,
    view: &dyn Projection,
    not_verifiable: &BTreeSet<String>,
) -> Vec<SampleTriple> {
    sample_groups(field, view, not_verifiable)
        .into_iter()
        .flat_map(|(_, s)| s)
        .collect()
}

/// Polarity-free contrast of one marking (SPEC §8.3, as calibration
/// measures it): the median over valid samples of the smaller of the two
/// centre-to-side differences when both have the same sign, else 0.
/// `None` without a valid sample.
pub fn marking_contrast(
    samples: &[SampleTriple],
    luma: &[u16],
    width: u32,
    height: u32,
    matte: &MatteView<'_>,
) -> Option<f64> {
    let mut c: Vec<f64> = samples
        .iter()
        .filter_map(|&(c, l, r)| {
            let vc = bilinear(luma, width, height, c.0, c.1)?;
            let vl = bilinear(luma, width, height, l.0, l.1)?;
            let vr = bilinear(luma, width, height, r.0, r.1)?;
            if !(matte.paintable(l.0, l.1) && matte.paintable(r.0, r.1)) {
                return None;
            }
            let (a, b) = (vc - vl, vc - vr);
            Some(if a * b > 0.0 {
                a.abs().min(b.abs())
            } else {
                0.0
            })
        })
        .collect();
    if c.is_empty() {
        return None;
    }
    c.sort_by(f64::total_cmp);
    let n = c.len();
    Some(0.5 * (c[(n - 1) / 2] + c[n / 2]))
}

/// [`sample_positions`] grouped by marking id.
pub fn sample_groups(
    field: &FieldModel,
    view: &dyn Projection,
    not_verifiable: &BTreeSet<String>,
) -> Vec<(String, Vec<SampleTriple>)> {
    let project = |x: f64, y: f64| {
        view.project(field.point(SurfacePoint::new(x, y)))
            .map(|p| (p.u, p.v))
    };
    let mut groups = Vec::new();
    for m in &field.markings {
        let mut out = Vec::new();
        if m.class != MarkingClass::Line || not_verifiable.contains(&m.id) {
            continue;
        }
        // Card MB-01: a `verify = false` marking calibrates and is never
        // sampled; the verifier samples the ground only (plane markings
        // live in `plane_markings`, and one put here is skipped, never
        // read as ground).
        if !m.verify || !m.surface.is_ground() {
            continue;
        }
        // (point at t, unit normal at t, length, width)
        type Along = Box<dyn Fn(f64) -> ((f64, f64), (f64, f64))>;
        let (along, length, width): (Along, f64, f64) = match &m.geometry {
            MarkingGeometry::Stripe { a, b, width_m } => {
                let (a, b) = ((a.x, a.y), (b.x, b.y));
                let len = (b.0 - a.0).hypot(b.1 - a.1);
                if len.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                    continue;
                }
                let n = (-(b.1 - a.1) / len, (b.0 - a.0) / len);
                (
                    Box::new(move |t| ((a.0 + t * (b.0 - a.0), a.1 + t * (b.1 - a.1)), n)),
                    len,
                    *width_m,
                )
            }
            MarkingGeometry::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            } => {
                let (c, r, s, w) = ((centre.x, centre.y), *radius_m, *start_rad, *sweep_rad);
                (
                    Box::new(move |t| {
                        let th = s + t * w;
                        (
                            (c.0 + r * th.cos(), c.1 + r * th.sin()),
                            (th.cos(), th.sin()),
                        )
                    }),
                    r * w.abs(),
                    *width_m,
                )
            }
            MarkingGeometry::Polygon { .. } => continue,
        };
        if !(length.is_finite() && width.is_finite() && width > 0.0) {
            continue;
        }
        let count = (length / SAMPLE_STEP_M).ceil().max(1.0) as usize;
        for i in 0..count {
            let t = (i as f64 + 0.5) / count as f64;
            let (p, n) = along(t);
            let (Some(c), Some(l), Some(r)) = (
                project(p.0, p.1),
                project(p.0 + n.0 * width, p.1 + n.1 * width),
                project(p.0 - n.0 * width, p.1 - n.1 * width),
            ) else {
                continue;
            };
            out.push((c, l, r));
        }
        if !out.is_empty() {
            groups.push((m.id.clone(), out));
        }
    }
    groups
}

/// Score one frame: `luma` is 10-bit luma, `matte` the frame's key.
/// `offset` shifts every sample in the image (pixels) and exists for the
/// sensitivity evaluation only (0 in operation).
pub fn verify(
    samples: &[SampleTriple],
    luma: &[u16],
    width: u32,
    height: u32,
    matte: &MatteView<'_>,
    contrast_codes: f64,
    offset: (f64, f64),
) -> VerifierScore {
    let mut s = VerifierScore::default();
    if !(contrast_codes.is_finite() && contrast_codes > 0.0) {
        return s;
    }
    for t in samples {
        let Some(c) = check(t, luma, width, height, matte, contrast_codes, offset) else {
            continue;
        };
        s.in_view += 1;
        let Some(hit) = c else {
            continue;
        };
        s.valid += 1;
        s.hits += u32::from(hit);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matte(w: u32, h: u32) -> Vec<u16> {
        vec![65535; (w * h) as usize]
    }

    /// A vertical line 4 px wide at x = 30..34 on a 64 x 40 raster.
    fn line_image(background: u16, paint: u16) -> Vec<u16> {
        (0..40)
            .flat_map(|_| {
                (0..64).map(move |x| {
                    if (30..34).contains(&x) {
                        paint
                    } else {
                        background
                    }
                })
            })
            .collect()
    }

    fn triples() -> Vec<SampleTriple> {
        (0..30)
            .map(|i| {
                let v = 5.0 + i as f64;
                ((32.0, v), (28.0, v), (36.0, v))
            })
            .collect()
    }

    #[test]
    fn light_and_dark_lines_both_hit() {
        let m = matte(64, 40);
        let mv = MatteView {
            data: &m,
            width: 64,
            height: 40,
        };
        for (bg, paint) in [(200, 800), (800, 200), (500, 540)] {
            let s = verify(
                &triples(),
                &line_image(bg, paint),
                64,
                40,
                &mv,
                20.0,
                (0.0, 0.0),
            );
            assert_eq!((s.hits, s.valid), (30, 30), "{bg} {paint}");
            assert_eq!(s.score(20), Some(1.0));
        }
        // Below the configured contrast: valid, no hits.
        let s = verify(
            &triples(),
            &line_image(500, 515),
            64,
            40,
            &mv,
            20.0,
            (0.0, 0.0),
        );
        assert_eq!((s.hits, s.valid), (0, 30));
    }

    #[test]
    fn a_fixed_pose_needs_every_marking_to_match() {
        let m = matte(64, 40);
        let mv = MatteView {
            data: &m,
            width: 64,
            height: 40,
        };
        let img = line_image(200, 800);
        // 30 samples on the line and "across" samples placed 4 px off it in
        // x (a marking the pose error moved). Six of them: below
        // MIN_MARKING_VALID, so only the pooled score sees them.
        let off: Vec<SampleTriple> = (0..8)
            .map(|i| {
                let v = 5.0 + 3.0 * f64::from(i);
                ((36.0, v), (32.0, v), (40.0, v))
            })
            .collect();
        let groups = vec![
            ("along".to_owned(), triples()),
            ("across".to_owned(), off[..6].to_vec()),
        ];
        let s = verify_groups(&groups, &img, 64, 40, &mv, 20.0);
        assert_eq!((s.hits, s.valid), (30, 36));
        assert!(s.score(20).is_some_and(|x| x > 0.8));
        assert_eq!(s.worst_marking, Some(1.0));
        // Eight across, 60 along: pooled 60 / 68 = 0.88 passes, the worst
        // marking is 0 and the fixed-pose score fails.
        let along = [triples(), triples()].concat();
        let groups = vec![("along".to_owned(), along), ("across".to_owned(), off)];
        let s = verify_groups(&groups, &img, 64, 40, &mv, 20.0);
        assert!(s.score(20).is_some_and(|x| x > 0.8));
        assert_eq!(s.worst_marking, Some(0.0));
        // Every sample's normal is horizontal: vertical shifts are unseen.
        assert_eq!(s.worst_direction, None);
        assert_eq!(s.fixed_score(20), None);
        // Calibration keeps the matching marking and drops the other.
        let kept = calibration_verifiable(groups, &img, 64, 40, &mv, 20.0);
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].0, "along");
    }

    /// A cross: the vertical line of [`line_image`] and a horizontal one at
    /// y = 18..22, and samples along both (away from the crossing).
    fn cross() -> (Vec<u16>, Vec<(String, Vec<SampleTriple>)>) {
        let img: Vec<u16> = (0..40)
            .flat_map(|y| {
                (0..64).map(move |x| {
                    if (30..34).contains(&x) || (18..22).contains(&y) {
                        800
                    } else {
                        200
                    }
                })
            })
            .collect();
        let vertical: Vec<SampleTriple> = (0..14)
            .map(|i| {
                let v = 2.5 + f64::from(i) + if i >= 7 { 22.0 } else { 0.0 };
                ((32.0, v), (28.0, v), (36.0, v))
            })
            .collect();
        let horizontal: Vec<SampleTriple> = (0..40)
            .map(|i| {
                let u = 3.5 + f64::from(i) + if i >= 20 { 18.0 } else { 0.0 };
                ((u, 20.0), (u, 16.0), (u, 24.0))
            })
            .collect();
        (
            img,
            vec![("v".to_owned(), vertical), ("h".to_owned(), horizontal)],
        )
    }

    #[test]
    fn a_fixed_pose_is_verified_only_when_every_direction_is_seen_and_matches() {
        let m = matte(64, 40);
        let mv = MatteView {
            data: &m,
            width: 64,
            height: 40,
        };
        let (img, groups) = cross();
        let s = verify_groups(&groups, &img, 64, 40, &mv, 20.0);
        assert_eq!((s.hits, s.valid), (54, 54));
        assert_eq!(s.worst_direction, Some(1.0));
        assert_eq!(s.fixed_score(20), Some(1.0));
        // Shift the pose 3 px in y: the horizontal line's samples (normal
        // along y) all miss, the vertical line's all hit. Pooled 14 / 54.
        let shifted: Vec<(String, Vec<SampleTriple>)> = groups
            .iter()
            .map(|(id, s)| {
                let s = s
                    .iter()
                    .map(|&(c, l, r)| {
                        let d = |p: (f64, f64)| (p.0, p.1 + 3.0);
                        (d(c), d(l), d(r))
                    })
                    .collect();
                (id.clone(), s)
            })
            .collect();
        let s = verify_groups(&shifted, &img, 64, 40, &mv, 20.0);
        assert_eq!(s.worst_direction, Some(0.0));
        assert_eq!(s.fixed_score(20), Some(0.0));
        // Players over the horizontal line: its direction is unseen.
        let covered: Vec<u16> = (0..40)
            .flat_map(|y| (0..64).map(move |_| if (14..26).contains(&y) { 0 } else { 65535 }))
            .collect();
        let cv = MatteView {
            data: &covered,
            width: 64,
            height: 40,
        };
        let s = verify_groups(&groups, &img, 64, 40, &cv, 20.0);
        assert_eq!(s.worst_direction, None);
        assert_eq!(s.fixed_score(5), None);
    }

    #[test]
    fn a_shift_of_half_width_plus_offset_breaks_the_same_direction_test() {
        let m = matte(64, 40);
        let mv = MatteView {
            data: &m,
            width: 64,
            height: 40,
        };
        let img = line_image(200, 800);
        // Within the stripe: still hits.
        assert_eq!(
            verify(&triples(), &img, 64, 40, &mv, 20.0, (1.0, 0.0)).hits,
            30
        );
        // One outside sample now on the paint: miss.
        assert_eq!(
            verify(&triples(), &img, 64, 40, &mv, 20.0, (3.0, 0.0)).hits,
            0
        );
        // Centre on the background, the far outside on paint: still no hit
        // (opposite directions), whichever polarity.
        assert_eq!(
            verify(&triples(), &img, 64, 40, &mv, 20.0, (-4.0, 0.0)).hits,
            0
        );
        let dark = line_image(800, 200);
        assert_eq!(
            verify(&triples(), &dark, 64, 40, &mv, 20.0, (-4.0, 0.0)).hits,
            0
        );
    }

    #[test]
    fn occluded_outside_samples_are_not_valid_and_too_few_give_none() {
        let mut m = matte(64, 40);
        for y in 0..30 {
            m[y * 64 + 36] = 0;
        }
        let mv = MatteView {
            data: &m,
            width: 64,
            height: 40,
        };
        let s = verify(
            &triples(),
            &line_image(200, 800),
            64,
            40,
            &mv,
            20.0,
            (0.0, 0.0),
        );
        assert_eq!(s.valid, 5);
        assert_eq!(s.hits, 5);
        assert_eq!(s.score(MIN_VALID_SAMPLES), None);
        assert_eq!(s.score(5), Some(1.0));
        // Outside the raster: not even in view.
        let s = verify(
            &triples(),
            &line_image(200, 800),
            64,
            40,
            &mv,
            20.0,
            (0.0, 100.0),
        );
        assert_eq!(s, VerifierScore::default());
    }

    #[test]
    fn a_non_positive_contrast_never_hits() {
        let m = matte(64, 40);
        let mv = MatteView {
            data: &m,
            width: 64,
            height: 40,
        };
        for c in [0.0, -5.0, f64::NAN] {
            assert_eq!(
                verify(
                    &triples(),
                    &line_image(500, 500),
                    64,
                    40,
                    &mv,
                    c,
                    (0.0, 0.0)
                )
                .hits,
                0
            );
        }
    }
    /// A flat field with three line markings: one ordinary, one
    /// `verify = false`, one marked as on a plane (put in the ground list
    /// on purpose, to exercise the explicit filter).
    fn mb01_field() -> notele_core::field::FieldModel {
        use notele_core::field::{
            FieldExtent, FieldModel, Marking, MarkingClass, MarkingGeometry, PlaneId, SurfaceModel,
            SurfaceRef,
        };
        use notele_core::geometry::SurfacePoint;
        let line = |id: &str, x: f64, surface: SurfaceRef, verify: bool| Marking {
            id: id.into(),
            class: MarkingClass::Line,
            label: id.into(),
            ordinal: None,
            surface,
            verify,
            geometry: MarkingGeometry::Stripe {
                a: SurfacePoint::new(x, -5.0),
                b: SurfacePoint::new(x, 5.0),
                width_m: 0.1,
            },
        };
        FieldModel {
            sport: "test".into(),
            venue_revision: 1,
            extent: FieldExtent {
                x_min_m: -10.0,
                x_max_m: 10.0,
                y_min_m: -10.0,
                y_max_m: 10.0,
            },
            surface: SurfaceModel::Flat,
            markings: vec![
                line("kept", -2.0, SurfaceRef::Ground, true),
                line("worn", 0.0, SurfaceRef::Ground, false),
                line(
                    "on_face",
                    2.0,
                    SurfaceRef::Plane(PlaneId::new("face").unwrap()),
                    true,
                ),
            ],
            planes: Vec::new(),
            plane_markings: Vec::new(),
        }
    }

    /// Card MB-01: the live verifier samples ground markings the venue may
    /// verify; `verify = false` (calibration only) and plane markings never.
    #[test]
    fn verify_false_and_plane_markings_are_never_sampled() {
        use notele_core::camera::RadialDistortion;
        use notele_core::geometry::FieldPoint;
        let cam = notele_core::conformance::aimed_camera(
            FieldPoint::new(0.0, -30.0, 12.0),
            FieldPoint::new(0.0, 0.0, 0.0),
            1500.0,
            RadialDistortion { k1: 0.0, k2: 0.0 },
        );
        let groups = sample_groups(&mb01_field(), &cam, &BTreeSet::new());
        let ids: Vec<&str> = groups.iter().map(|(id, _)| id.as_str()).collect();
        assert_eq!(ids, ["kept"]);
        assert!(!groups[0].1.is_empty());
    }
}
