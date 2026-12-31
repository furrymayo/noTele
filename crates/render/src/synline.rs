//! `T-SYNLINE.analytic`, a check supplementary to T-SYNLINE
//! (docs/ACCEPTANCE.md T-SYNLINE, docs/DECISIONS.md D-024).
//!
//! T-SYNLINE proper (`notele-tools eval synline`, card M1-05) compares the
//! GPU-drawn stripe with the same marking as the synthetic generator renders
//! it on `SYN-P1`. This check needs no generator: the reference is analytic,
//! the `f64` projection (through `notele-core`) of the stripe's two draped
//! edges, so it isolates the GPU drawing from the generator's rendering.
//! For each random camera and surface a stripe is drawn across the field
//! through the middle of the picture, read back, and probed every
//! [`SAMPLE_SPACING_PX`] along its projected centre line:
//!
//! - along the image normal of the centre line, the two places where the
//!   drawn coverage crosses 0.5 are found (bilinear interpolation between
//!   pixel centres; the analytic ramp is affine there, so this is exact up
//!   to the layer's half-float precision);
//! - the reference positions are where the two projected edges cross the
//!   same normal line;
//! - the centre error is the distance between the midpoint of the drawn
//!   crossings and the midpoint of the reference crossings. Edge errors are
//!   reported too.
//!
//! The stripe's width is chosen per pose so the narrowest visible part is
//! at least [`MIN_WIDTH_PX`] wide, which keeps each crossing's bilinear
//! neighbourhood inside one edge's ramp. Thin far lines are the generator
//! comparison's job.

use crate::draw::{DrawError, DrawItem, FieldGraphicsRenderer, Layer};
use crate::gpu::GpuContext;
use notele_core::camera::{CameraModel, Projection};
use notele_core::conformance::{ErrorStats, SplitMix64, random_camera};
use notele_core::field::{CrownProfile, Surface, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, SurfacePoint};
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};

/// ACCEPTANCE T-SYNLINE: max distance, px.
pub const SYNLINE_LIMIT_PX: f64 = 0.1;
/// ACCEPTANCE T-SYNLINE: one sample every 8 px along the stripe.
pub const SAMPLE_SPACING_PX: f64 = 8.0;
/// Edge ramp of the test stripe, px.
pub const TEST_EDGE_PX: f32 = 4.0;
/// Narrowest visible part of the test stripe, px.
pub const MIN_WIDTH_PX: f64 = 14.0;
/// Narrowest stripe a probe line measures, px: below this the crossings'
/// bilinear neighbourhoods reach the other edge's ramp.
pub const MIN_PROBE_WIDTH_PX: f64 = 4.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SynlineSettings {
    pub seed: u64,
    pub poses: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SynlineMeasurement {
    /// Centre-line distance, px.
    pub centre_px: ErrorStats,
    /// Each edge's distance from its reference, px.
    pub edge_px: ErrorStats,
    /// Poses that produced at least one sample.
    pub poses_measured: u32,
    /// Poses skipped because the stripe was not in a measurable view.
    pub poses_skipped: u32,
    /// Probe lines where a drawn 0.5 crossing was not found although the
    /// reference edge was on the raster (must be zero).
    pub missing_crossings: u64,
    /// Probe lines skipped because the stripe there is narrower than
    /// [`MIN_PROBE_WIDTH_PX`] (the two edge ramps would overlap).
    pub thin_samples: u64,
    /// The sample with the largest edge error: pose, centre-line image
    /// position, the line's parameter and that error, px.
    pub worst_edge: Option<(u32, ImagePoint, f64, f64)>,
    pub adapter: String,
}

fn pose_surface(rng: &mut SplitMix64, i: u32) -> SurfaceModel {
    if i.is_multiple_of(2) {
        SurfaceModel::Flat
    } else {
        SurfaceModel::Crown(CrownProfile {
            crown_height_m: rng.range(0.0, 0.6),
            half_width_m: rng.range(24.0, 35.0),
        })
    }
}

/// A stripe across the field (constant `x`, from `y0` to `y1`).
#[derive(Clone, Copy, Debug)]
struct Stripe {
    x: f64,
    y0: f64,
    y1: f64,
    width_m: f64,
}

impl Stripe {
    fn at(&self, s: &dyn Surface, t: f64, offset_m: f64) -> FieldPoint {
        s.point(SurfacePoint::new(
            self.x + offset_m,
            self.y0 + (self.y1 - self.y0) * t,
        ))
    }
}

fn sub(a: ImagePoint, b: ImagePoint) -> [f64; 2] {
    [a.u - b.u, a.v - b.v]
}

fn inside(cam: &CameraModel, p: ImagePoint, margin: f64) -> bool {
    p.u >= margin
        && p.v >= margin
        && p.u <= f64::from(cam.raster.width) - margin
        && p.v <= f64::from(cam.raster.height) - margin
}

/// Where the projected edge at `offset_m` crosses the line through `q`
/// along `n` (unit), as the signed distance along `n`. Searches `t` near
/// `t0` by bisection on the tangential offset.
fn reference_crossing(
    cam: &CameraModel,
    s: &dyn Surface,
    st: &Stripe,
    t0: f64,
    q: ImagePoint,
    n: [f64; 2],
    offset_m: f64,
) -> Option<f64> {
    let tan = [n[1], -n[0]];
    let g = |t: f64| {
        let p = cam.project(st.at(s, t, offset_m))?;
        let d = sub(p, q);
        Some((d[0] * tan[0] + d[1] * tan[1], d[0] * n[0] + d[1] * n[1]))
    };
    // Bracket.
    let mut step = 1e-4;
    let (mut lo, mut hi) = (t0, t0);
    let g0 = g(t0)?.0;
    let mut found = false;
    for _ in 0..40 {
        lo = (t0 - step).max(0.0);
        hi = (t0 + step).min(1.0);
        let (gl, gh) = (g(lo)?.0, g(hi)?.0);
        if gl.signum() != g0.signum() {
            hi = t0;
            found = true;
            break;
        }
        if gh.signum() != g0.signum() {
            lo = t0;
            found = true;
            break;
        }
        step *= 2.0;
    }
    if g0 == 0.0 {
        return Some(g(t0)?.1);
    }
    if !found {
        return None;
    }
    let sign_lo = g(lo)?.0.signum();
    for _ in 0..80 {
        let mid = 0.5 * (lo + hi);
        if g(mid)?.0.signum() == sign_lo {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(g(0.5 * (lo + hi))?.1)
}

/// The drawn 0.5 crossing on the `sign` side of `q` along `n`, searched up
/// to `reach` px: signed distance along `n`.
fn drawn_crossing(layer: &Layer, q: ImagePoint, n: [f64; 2], sign: f64, reach: f64) -> Option<f64> {
    let a = |s: f64| layer.bilinear_alpha(ImagePoint::new(q.u + n[0] * s, q.v + n[1] * s));
    if a(0.0)? <= 0.5 {
        return None;
    }
    // March out in quarter pixels to the first sample at or below 0.5.
    let mut prev = 0.0;
    let mut s = 0.25;
    while s <= reach {
        let v = a(sign * s)?;
        if v <= 0.5 {
            let (mut lo, mut hi) = (prev, s);
            for _ in 0..40 {
                let mid = 0.5 * (lo + hi);
                if a(sign * mid)? > 0.5 {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            return Some(sign * 0.5 * (lo + hi));
        }
        prev = s;
        s += 0.25;
    }
    None
}

/// Draws and measures one pose (a stripe through a random point near the
/// middle of the picture). Returns false if the pose was skipped.
pub fn measure_one(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    surface: &SurfaceModel,
    rng: &mut SplitMix64,
    m: &mut SynlineMeasurement,
) -> Result<bool, DrawError> {
    let (w, h) = (f64::from(cam.raster.width), f64::from(cam.raster.height));
    let Some(c) = cam
        .pixel_ray(ImagePoint::new(
            rng.range(0.3, 0.7) * w,
            rng.range(0.3, 0.7) * h,
        ))
        .and_then(|ray| surface.intersect(&ray))
    else {
        return Ok(false);
    };
    let mut st = Stripe {
        x: c.x,
        y0: -40.0,
        y1: 40.0,
        width_m: 1.0,
    };
    // Visible centre-line samples, and the width that makes the narrowest
    // visible part MIN_WIDTH_PX wide.
    const STEPS: u32 = 4000;
    let mut min_px_per_m = f64::INFINITY;
    for k in 0..STEPS {
        let t = f64::from(k) / f64::from(STEPS);
        let t2 = f64::from(k + 1) / f64::from(STEPS);
        let (Some(p), Some(p2), Some(e)) = (
            cam.project(st.at(surface, t, 0.0)),
            cam.project(st.at(surface, t2, 0.0)),
            cam.project(st.at(surface, t, 0.01)),
        ) else {
            continue;
        };
        // Width across the projected line: the offset's component normal
        // to the line (on oblique views most of it is along the line).
        let (a, b) = (sub(p2, p), sub(e, p));
        let len = a[0].hypot(a[1]);
        if inside(cam, p, 0.0) && len > 0.0 {
            let across = (a[0] * b[1] - a[1] * b[0]).abs() / len;
            min_px_per_m = min_px_per_m.min(across / 0.01);
        }
    }
    if !(min_px_per_m.is_finite() && min_px_per_m > 0.0) {
        return Ok(false);
    }
    st.width_m = (MIN_WIDTH_PX / min_px_per_m).clamp(0.02, 40.0);
    let half = 0.5 * st.width_m;
    let g = Graphic {
        wrong_limit_m: None,
        id: GraphicId(1),
        anchor: Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(0.0, 0.0),
            heading_rad: 0.0,
        },
        plane: Plane::UnderForeground,
        shape: Shape::Stripe {
            a: SurfacePoint::new(st.x, st.y0),
            b: SurfacePoint::new(st.x, st.y1),
            width_m: st.width_m,
        },
        style: Style {
            colour: Rgb709 {
                r: 1.0,
                g: 1.0,
                b: 0.0,
            },
            opacity: 1.0,
            texture_through: 0.0,
            edge_px: TEST_EDGE_PX,
        },
        taken: true,
        take_fade_frames: 0,
    };
    let (layer, _) = r.draw(
        gpu,
        cam,
        surface,
        &[DrawItem {
            graphic: &g,
            gain: 1.0,
        }],
    )?;

    let mut samples = 0u64;
    let mut last: Option<ImagePoint> = None;
    let dt = 1.0 / f64::from(STEPS * 4);
    let mut k = 0u32;
    while k <= STEPS * 4 {
        let t = f64::from(k) * dt;
        k += 1;
        let Some(q) = cam.project(st.at(surface, t, 0.0)) else {
            continue;
        };
        if let Some(l) = last
            && q.distance(l) < SAMPLE_SPACING_PX
        {
            continue;
        }
        // Local tangent and normal of the projected centre line.
        let (Some(qa), Some(qb)) = (
            cam.project(st.at(surface, (t - dt).max(0.0), 0.0)),
            cam.project(st.at(surface, (t + dt).min(1.0), 0.0)),
        ) else {
            continue;
        };
        let d = sub(qb, qa);
        let len = d[0].hypot(d[1]);
        if len.is_nan() || len <= 0.0 {
            continue;
        }
        let tan = [d[0] / len, d[1] / len];
        let n = [-tan[1], tan[0]];
        let (Some(sp), Some(sm)) = (
            reference_crossing(cam, surface, &st, t, q, n, half),
            reference_crossing(cam, surface, &st, t, q, n, -half),
        ) else {
            continue;
        };
        let (s_hi, s_lo) = if sp >= sm { (sp, sm) } else { (sm, sp) };
        if s_hi - s_lo < MIN_PROBE_WIDTH_PX {
            m.thin_samples += 1;
            continue;
        }
        // Both reference edges, plus the ramp and the bilinear
        // neighbourhood, must be on the raster.
        let pad = f64::from(TEST_EDGE_PX) + 3.0;
        let e_hi = ImagePoint::new(q.u + n[0] * s_hi, q.v + n[1] * s_hi);
        let e_lo = ImagePoint::new(q.u + n[0] * s_lo, q.v + n[1] * s_lo);
        if !(inside(cam, e_hi, pad) && inside(cam, e_lo, pad) && inside(cam, q, pad)) {
            continue;
        }
        // Not near the stripe's ends (they are far off the raster here, but
        // keep the rule explicit).
        if t * (st.y1 - st.y0) < 1.0 || (1.0 - t) * (st.y1 - st.y0) < 1.0 {
            continue;
        }
        last = Some(q);
        let reach = s_hi.abs().max(s_lo.abs()) + f64::from(TEST_EDGE_PX) + 2.0;
        let (Some(d_hi), Some(d_lo)) = (
            drawn_crossing(&layer, q, n, 1.0, reach).filter(|_| s_hi > 0.0),
            drawn_crossing(&layer, q, n, -1.0, reach).filter(|_| s_lo < 0.0),
        ) else {
            m.missing_crossings += 1;
            continue;
        };
        let centre = 0.5 * (d_hi + d_lo) - 0.5 * (s_hi + s_lo);
        m.centre_px.add(centre.abs());
        let worst = (d_hi - s_hi).abs().max((d_lo - s_lo).abs());
        if m.worst_edge.is_none_or(|w| worst > w.3) {
            m.worst_edge = Some((m.poses_measured + m.poses_skipped, q, t, worst));
        }
        m.edge_px.add((d_hi - s_hi).abs());
        m.edge_px.add((d_lo - s_lo).abs());
        samples += 1;
    }
    Ok(samples > 0)
}

pub fn measure(gpu: &GpuContext, s: SynlineSettings) -> Result<SynlineMeasurement, DrawError> {
    let mut m = SynlineMeasurement {
        adapter: gpu.describe(),
        ..Default::default()
    };
    let mut rng = SplitMix64::new(s.seed);
    let mut renderer: Option<FieldGraphicsRenderer> = None;
    for i in 0..s.poses {
        let cam = random_camera(&mut rng);
        let surface = pose_surface(&mut rng, i);
        let r = match &renderer {
            Some(r) if r.raster() == cam.raster => r,
            _ => {
                renderer = Some(FieldGraphicsRenderer::new(gpu, cam.raster)?);
                match &renderer {
                    Some(r) => r,
                    None => continue,
                }
            }
        };
        if measure_one(gpu, r, &cam, &surface, &mut rng, &mut m)? {
            m.poses_measured += 1;
        } else {
            m.poses_skipped += 1;
        }
    }
    Ok(m)
}
