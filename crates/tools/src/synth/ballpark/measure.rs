//! The ballpark's reprojection check (card MB-03a, Accept 1): on the clean
//! pass of every rendered frame, the ground-truth camera must put the
//! centre of every stripe marking where the render painted it, within 0.05
//! px, on the ground **and on the planes** (the pitcher's plate on the
//! table, the pad's seams and edge lines, the wall's cap line).
//!
//! It is the ground generator's estimator ([`crate::synth::measure`]): the
//! same cross-sections about every 8 px along the projected centre line
//! (`stripe_sections_on`, here with the marking's surface map: the ground's
//! `(x, y, 0)` or the face's `SurfacePlane::point`), the same window, the
//! same area-accounting centre and truth (the midpoint of the two projected
//! edges' crossings of the pixel-centre row or column). Two exclusions are
//! the ballpark's own, reported by reason with the rest:
//!
//! - `other_surface`: a pixel of the window is not entirely on the
//!   marking's surface (a crease, a silhouette, the sky, the mound in
//!   front), so its coverage is not the marking's alone;
//! - `second_marking` also counts any other paint in the window.
//!
//! Ground and plane statistics are kept apart; a framing that shows the
//! pad with no measurable plane sample is counted
//! (`pad_frames_without_plane_sample`), never passed silently.

use super::park::{MIXED, Park, SKY};
use super::render::FrameOut;
use crate::synth::measure::{
    Exclusions, Measurement, Section, WindowMiss, clean_codes, section_centre, section_window,
    stripe_sections_on,
};
use crate::synth::raster::{Touch, Window};
use notele_core::camera::{CameraModel, Projection};
use notele_core::geometry::SurfacePoint;
use serde_json::{Value, json};

/// The result of one frame or a whole clip.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Result2 {
    pub ground: Measurement,
    pub plane: Measurement,
    pub ground_other_surface: u64,
    pub plane_other_surface: u64,
    /// Measured plane samples per face id.
    pub plane_by_face: std::collections::BTreeMap<String, u64>,
    /// Frames whose clean pass shows the pad (at least 1 % of the window)
    /// and that have no measured plane sample although a plane marking's
    /// cross-section was on the raster (excluded for any reason but
    /// `off_raster`). These fail the clip.
    pub pad_frames_without_plane_sample: u64,
    /// Frames that show the pad with no plane marking's cross-section on
    /// the raster at all (the pad leaving the frame on a tilt, its only
    /// marking in view running off the edge): nothing can be measured
    /// there. Reported with their frame numbers, not failed.
    pub pad_frames_plane_off_raster: u64,
    pub pad_frames: u64,
    /// Frame numbers behind the two counts above (filled by the clip loop).
    pub frames_without_plane_sample: Vec<u32>,
    pub frames_pad_plane_off_raster: Vec<u32>,
}

impl Result2 {
    pub fn merge(&mut self, o: &Result2) {
        self.ground.merge(&o.ground);
        self.plane.merge(&o.plane);
        self.ground_other_surface += o.ground_other_surface;
        self.plane_other_surface += o.plane_other_surface;
        for (k, v) in &o.plane_by_face {
            *self.plane_by_face.entry(k.clone()).or_insert(0) += v;
        }
        self.pad_frames_without_plane_sample += o.pad_frames_without_plane_sample;
        self.pad_frames_plane_off_raster += o.pad_frames_plane_off_raster;
        self.pad_frames += o.pad_frames;
        self.frames_without_plane_sample
            .extend_from_slice(&o.frames_without_plane_sample);
        self.frames_pad_plane_off_raster
            .extend_from_slice(&o.frames_pad_plane_off_raster);
    }

    /// Records frame `n`'s number against whichever pad count it raised
    /// (call on a single frame's result before merging it).
    pub fn note_frame(&mut self, n: u32) {
        if self.pad_frames_without_plane_sample > 0 {
            self.frames_without_plane_sample.push(n);
        }
        if self.pad_frames_plane_off_raster > 0 {
            self.frames_pad_plane_off_raster.push(n);
        }
    }

    /// Whether the plane statistics are judged: a clip that shows the pad,
    /// or one that measured any plane sample. A clip with no pad in view
    /// and no measurable plane sample (high home, whose only plane marking
    /// is the pitcher's plate, every window of it running off the table)
    /// reports its plane markings as not measured instead of failing.
    pub fn plane_judged(&self) -> bool {
        self.pad_frames > 0 || self.plane.error_px.count > 0
    }

    /// The judged result: ground samples measured and within the limit;
    /// plane samples measured and within the limit wherever they are judged
    /// ([`Self::plane_judged`]); and no pad framing without a plane sample.
    pub fn passes(&self) -> bool {
        self.ground.passes()
            && (!self.plane_judged() || self.plane.passes())
            && self.pad_frames_without_plane_sample == 0
    }

    pub fn to_json(&self) -> Value {
        let m = |m: &Measurement, other: u64| {
            let e = &m.excluded;
            json!({
                "n": m.error_px.count,
                "max_px": m.error_px.max,
                "rms_px": m.error_px.rms(),
                "pass": m.passes(),
                "stripes_visited": m.stripes,
                "excluded": {
                    "off_raster": e.off_raster,
                    "off_radius": e.off_radius,
                    "second_marking": e.second_marking,
                    "near_end": e.near_end,
                    "no_crossing": e.no_crossing,
                    "zero_coverage": e.zero_coverage,
                    "thin": e.thin,
                    "other_surface": other,
                },
                "thin_centroid_informational": { "n": m.thin_error_px.count, "max_px": m.thin_error_px.max, "rms_px": m.thin_error_px.rms() },
                "centre_line_informational": { "n": m.centre_line_px.count, "max_px": m.centre_line_px.max, "rms_px": m.centre_line_px.rms() },
            })
        };
        json!({
            "limit_px": crate::synth::measure::MAX_ERROR_PX,
            "pass": self.passes(),
            "ground": m(&self.ground, self.ground_other_surface),
            "plane": m(&self.plane, self.plane_other_surface),
            "plane_judged": self.plane_judged(),
            "plane_status": if self.plane_judged() { "judged" } else { "not measured (no pad in view, no measurable plane sample)" },
            "plane_samples_by_face": self.plane_by_face,
            "pad_frames": self.pad_frames,
            "pad_frames_without_plane_sample": self.pad_frames_without_plane_sample,
            "frames_without_plane_sample": self.frames_without_plane_sample,
            "pad_frames_plane_off_raster": self.pad_frames_plane_off_raster,
            "frames_pad_plane_off_raster": self.frames_pad_plane_off_raster,
            "pad_frame_rule": "a frame showing the pad (>= 1 % of the raster) with no measured plane sample fails when any plane marking's cross-section was on the raster (excluded for a reason other than off_raster); when none was, it is counted in pad_frames_plane_off_raster and reported, not failed",
            "definition": "clean pass (uniform base, white paint, one subframe, no texture, shadow, shimmer or noise); cross-sections about every 8 px along each stripe's projected centre line; error = |measured area-accounting centre - midpoint of the projected edges' crossings| x |n| (docs/PLAN.md M1-04 D7); other_surface = a window pixel not entirely on the marking's surface",
        })
    }
}

/// Tallies one section's result: `(error, wide, centre-line error)`, or
/// zero coverage.
fn add(m: &mut Measurement, err: Option<(f64, bool, f64)>) {
    match err {
        None => m.excluded.zero_coverage += 1,
        Some((e, false, _)) => {
            m.excluded.thin += 1;
            m.thin_error_px.add(e);
        }
        Some((e, true, c)) => {
            m.error_px.add(e);
            m.centre_line_px.add(c);
        }
    }
}

/// Measures every stripe marking of the park on a clean frame.
pub fn measure_frame(park: &Park, cam: &CameraModel, clean: &FrameOut, y_plane: &[u16]) -> Result2 {
    let window: &Window = &clean.window;
    let mut out = Result2::default();
    let (yt, yp) = clean_codes();
    let scale = 1.0 / (yp - yt);
    let (w, h) = (i64::from(window.width), i64::from(window.height));
    let (wx0, wy0) = (i64::from(window.x0), i64::from(window.y0));
    let index = |u: i64, v: i64| -> Option<usize> {
        let (x, y) = (u - wx0, v - wy0);
        (x >= 0 && y >= 0 && x < w && y < h).then(|| (y * w + x) as usize)
    };
    let pad_id = park
        .faces
        .iter()
        .position(|f| f.id() == "backstop_pad")
        .map(|k| (k + 1) as u8);
    let pad_px = pad_id.map_or(0, |p| clean.surf.iter().filter(|&&s| s == p).count());
    for s in &park.stripes {
        let surface = park.stripe_surface(s);
        let point = |p: SurfacePoint| park.point(surface, p);
        let mut exc = Exclusions::default();
        let (mut stripes, mut secs) = (0u64, Vec::<Section>::new());
        stripes += 1;
        stripe_sections_on(
            cam, &point, window, s.paint, s.a, s.b, s.width_m, &mut exc, &mut secs,
        );
        let on_plane = s.face.is_some();
        let m = if on_plane {
            &mut out.plane
        } else {
            &mut out.ground
        };
        m.stripes += stripes;
        let mut extra = Measurement {
            excluded: exc,
            ..Measurement::default()
        };
        let mut other = 0u64;
        let mut measured = 0u64;
        for sec in &secs {
            let at = |i: i64| {
                let (u, v) = sec.axis.pixel(i);
                index(u, v)
                    .and_then(|k| y_plane.get(k))
                    .map(|&c| (f64::from(c) - yt) * scale)
            };
            let (l, r) = match section_window(sec, cam, &at) {
                Ok(lr) => lr,
                Err(WindowMiss::OffRaster) => {
                    extra.excluded.off_raster += 1;
                    continue;
                }
                Err(WindowMiss::ZeroCoverage) => {
                    extra.excluded.zero_coverage += 1;
                    continue;
                }
                Err(WindowMiss::OffRadius) => {
                    extra.excluded.off_radius += 1;
                    continue;
                }
            };
            let pix = |i: i64| {
                let (u, v) = sec.axis.pixel(i);
                index(u, v)
            };
            if (l..r).any(|i| {
                pix(i).is_none_or(|k| {
                    clean
                        .surf
                        .get(k)
                        .is_none_or(|&sf| sf != surface || sf == MIXED || sf == SKY)
                })
            }) {
                other += 1;
                continue;
            }
            let own = s.paint;
            let second =
                (l..r).any(|i| pix(i).is_some_and(|k| other_paint(&clean.touches, k as u32, own)));
            if second {
                extra.excluded.second_marking += 1;
                continue;
            }
            let cov: Vec<f64> = (l..r).map(|i| at(i).unwrap_or(0.0)).collect();
            let e = section_centre(&cov, l, sec.truth).map(|(c, full)| {
                (
                    ((c - sec.truth) * sec.perp).abs(),
                    full,
                    ((c - sec.centre_line_truth) * sec.perp).abs(),
                )
            });
            if matches!(e, Some((_, true, _))) {
                measured += 1;
            }
            add(&mut extra, e);
        }
        m.merge(&extra);
        // `merge` adds `stripes` from `extra` (0); keep the count above.
        if on_plane {
            out.plane_other_surface += other;
            if measured > 0 {
                let face = s.face.map_or("", |f| park.faces[f].id());
                *out.plane_by_face.entry(face.to_owned()).or_insert(0) += measured;
            }
        } else {
            out.ground_other_surface += other;
        }
    }
    judge_pad_frame(&mut out, pad_px * 100 >= window.pixels());
    out
}

/// One frame's pad rule (D-081 g, refined): a frame showing the pad with
/// no measured plane sample fails when a plane marking's cross-section
/// reached the raster, and is counted as "pad markings off the raster"
/// (reported, not failed) when none did.
fn judge_pad_frame(out: &mut Result2, pad_shown: bool) {
    if !pad_shown {
        return;
    }
    out.pad_frames = 1;
    if out.plane.error_px.count == 0 {
        if plane_sections_on_raster(out) > 0 {
            out.pad_frames_without_plane_sample = 1;
        } else {
            out.pad_frames_plane_off_raster = 1;
        }
    }
}

/// Plane cross-sections of one frame's result that reached the raster:
/// every plane section except those excluded as `off_raster`.
fn plane_sections_on_raster(r: &Result2) -> u64 {
    let m = &r.plane;
    m.error_px.count + (m.excluded.total() - m.excluded.off_raster) + r.plane_other_surface
}

fn other_paint(touches: &[Touch], pixel: u32, own: usize) -> bool {
    let start = touches.partition_point(|t| t.pixel < pixel);
    touches[start..]
        .iter()
        .take_while(|t| t.pixel == pixel)
        .any(|t| usize::from(t.paint) != own)
}

/// The image width of the plate plane at a camera, ft, and its px per
/// inch (1080p-equivalent), for MB-04's availability per framing.
pub fn plate_scale(cam: &CameraModel, plate: [f64; 3]) -> Option<(f64, f64)> {
    let c = cam.centre();
    let d = ((plate[0] - c.x).powi(2) + (plate[1] - c.y).powi(2) + (plate[2] - c.z).powi(2)).sqrt();
    let f1080 = cam.pose.ptz.focal_px * 1920.0 / f64::from(cam.raster.width);
    let _ = cam.project(notele_core::geometry::FieldPoint::new(
        plate[0], plate[1], plate[2],
    ))?;
    let width_ft = 1920.0 * d / f1080 / 0.3048;
    Some((width_ft, 1920.0 / (width_ft * 12.0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sampled(err: f64) -> Measurement {
        let mut m = Measurement::default();
        m.error_px.add(err);
        m
    }

    /// The plane verdict: judged wherever the pad is in view or a plane
    /// sample was measured; a clip with neither (high home) reports its
    /// plane markings as not measured instead of failing; a pad framing with
    /// no plane sample still fails.
    #[test]
    fn plane_markings_are_judged_only_where_they_can_be() {
        let hh = Result2 {
            ground: sampled(0.001),
            ..Result2::default()
        };
        assert!(!hh.plane_judged() && hh.passes());
        assert_eq!(hh.to_json()["plane_judged"], false);
        let pad_unmeasured = Result2 {
            ground: sampled(0.001),
            pad_frames: 3,
            pad_frames_without_plane_sample: 3,
            ..Result2::default()
        };
        assert!(pad_unmeasured.plane_judged() && !pad_unmeasured.passes());
        let plane_wrong = Result2 {
            ground: sampled(0.001),
            plane: sampled(0.2),
            ..Result2::default()
        };
        assert!(plane_wrong.plane_judged() && !plane_wrong.passes());
        let cf = Result2 {
            ground: sampled(0.001),
            plane: sampled(0.001),
            pad_frames: 3,
            ..Result2::default()
        };
        assert!(cf.passes());
        let no_ground = Result2::default();
        assert!(!no_ground.passes());
    }

    /// The per-frame pad rule: no plane sample with a plane cross-section on
    /// the raster fails; every plane cross-section off the raster is
    /// counted, listed and does not fail the frame by itself; a measured
    /// plane sample raises neither; no pad in view raises nothing.
    #[test]
    fn a_pad_frame_fails_only_when_a_plane_marking_reached_the_raster() {
        let base = || Result2 {
            ground: sampled(0.001),
            ..Result2::default()
        };
        // Only off-raster plane sections (the pad leaving the frame).
        let mut off = base();
        off.plane.excluded.off_raster = 40;
        judge_pad_frame(&mut off, true);
        assert_eq!(
            (
                off.pad_frames,
                off.pad_frames_without_plane_sample,
                off.pad_frames_plane_off_raster
            ),
            (1, 0, 1)
        );
        // No plane section at all: nothing on the raster either.
        let mut none = base();
        judge_pad_frame(&mut none, true);
        assert_eq!(none.pad_frames_plane_off_raster, 1);
        // Each on-raster exclusion reason makes it a failing frame.
        let sets: [fn(&mut Exclusions); 6] = [
            |e| e.near_end = 1,
            |e| e.no_crossing = 1,
            |e| e.thin = 1,
            |e| e.zero_coverage = 1,
            |e| e.off_radius = 1,
            |e| e.second_marking = 1,
        ];
        for set in sets {
            let mut r = base();
            r.plane.excluded.off_raster = 40;
            set(&mut r.plane.excluded);
            judge_pad_frame(&mut r, true);
            assert_eq!(
                (
                    r.pad_frames_without_plane_sample,
                    r.pad_frames_plane_off_raster
                ),
                (1, 0)
            );
        }
        let mut other = base();
        other.plane_other_surface = 1;
        judge_pad_frame(&mut other, true);
        assert_eq!(other.pad_frames_without_plane_sample, 1);
        // A measured plane sample: neither count.
        let mut ok = base();
        ok.plane = sampled(0.001);
        ok.plane.excluded.near_end = 5;
        judge_pad_frame(&mut ok, true);
        assert_eq!(
            (
                ok.pad_frames,
                ok.pad_frames_without_plane_sample,
                ok.pad_frames_plane_off_raster
            ),
            (1, 0, 0)
        );
        // No pad in view.
        let mut hidden = base();
        hidden.plane.excluded.near_end = 5;
        judge_pad_frame(&mut hidden, false);
        assert_eq!(hidden.pad_frames, 0);
        assert_eq!(hidden.pad_frames_without_plane_sample, 0);

        // Frame numbers, merged over a clip: one passing pad frame, one
        // off-raster pad frame and one failing frame.
        let mut clip = Result2::default();
        for (n, mut f) in [(7u32, ok), (8, off), (9, other)] {
            f.note_frame(n);
            clip.merge(&f);
        }
        assert_eq!(clip.frames_pad_plane_off_raster, vec![8]);
        assert_eq!(clip.frames_without_plane_sample, vec![9]);
        assert!(!clip.passes());
        let j = clip.to_json();
        assert_eq!(j["frames_pad_plane_off_raster"], json!([8]));
        assert_eq!(j["pad_frames_plane_off_raster"], 1);
        // Without the failing frame the clip passes: the off-raster frame
        // alone does not fail it (pad frames present, plane samples measured).
        let mut clip2 = Result2::default();
        let mut a = base();
        a.plane = sampled(0.001);
        judge_pad_frame(&mut a, true);
        let mut b = base();
        b.plane.excluded.off_raster = 3;
        judge_pad_frame(&mut b, true);
        clip2.merge(&a);
        clip2.merge(&b);
        assert!(clip2.passes());
        // A clip whose every pad frame is off the raster measured no plane
        // sample: judged (pad in view) and failed.
        let mut clip3 = Result2::default();
        clip3.merge(&b);
        assert!(clip3.plane_judged() && !clip3.passes());
    }
}
