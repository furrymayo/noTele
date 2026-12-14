//! Surface and supporting-curve residuals; all imaging uses core Projection.
use super::super::{CentreCurve, Observation, Target};
use crate::camera::{CameraModel, Projection};
use crate::geometry::{FieldPoint, ImagePoint};
use std::f64::consts::{PI, TAU};

pub(super) fn surface(xy: [f64; 2], h: f64, width: f64) -> FieldPoint {
    FieldPoint::new(xy[0], xy[1], -h * (xy[1] / width).powi(2))
}

pub(super) fn intersect(
    cam: &CameraModel,
    px: ImagePoint,
    h: f64,
    width: f64,
) -> Option<FieldPoint> {
    let ray = cam.pixel_ray(px)?;
    let o = ray.origin;
    let d = ray.direction;
    if d.z.abs() < 1e-12 {
        return None;
    }
    let mut t = -o.z / d.z;
    for _ in 0..12 {
        let p = o.offset(d, t);
        let v = p.z + h * (p.y / width).powi(2);
        if v.abs() < 1e-10 {
            return (t > 0.0 && t.is_finite()).then_some(p);
        }
        let dv = d.z + 2.0 * h * p.y * d.y / (width * width);
        if dv.abs() < 1e-12 {
            return None;
        }
        t -= v / dv;
        if !t.is_finite() || t <= 0.0 {
            return None;
        }
    }
    None
}

pub(super) fn supporting(curve: CentreCurve, p: FieldPoint) -> Option<([f64; 2], [f64; 2])> {
    match curve {
        CentreCurve::Segment { a, b } => {
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len = dx.hypot(dy);
            if len <= 0.0 {
                return None;
            }
            let tangent = [dx / len, dy / len];
            let t = (p.x - a[0]) * tangent[0] + (p.y - a[1]) * tangent[1];
            Some(([a[0] + t * tangent[0], a[1] + t * tangent[1]], tangent))
        }
        CentreCurve::Arc {
            centre, radius_m, ..
        } => {
            let dx = p.x - centre[0];
            let dy = p.y - centre[1];
            let len = dx.hypot(dy);
            if len <= 1e-12 {
                return None;
            }
            Some((
                [
                    centre[0] + radius_m * dx / len,
                    centre[1] + radius_m * dy / len,
                ],
                [-dy / len, dx / len],
            ))
        }
    }
}

/// Two rows for a crossing, one signed normal distance for a trace. The
/// tangent is local (one centimetre), not a chord across an entire arc.
pub(super) fn residual(
    cam: &CameraModel,
    obs: &Observation,
    h: f64,
    width: f64,
) -> Option<([f64; 2], usize)> {
    evaluate(
        cam,
        obs,
        |xy| surface(xy, h, width),
        || intersect(cam, obs.px, h, width),
    )
}

pub(super) fn residual_on_surface(
    cam: &CameraModel,
    obs: &Observation,
    surface: &crate::field::SurfaceModel,
) -> Option<([f64; 2], usize)> {
    use crate::field::Surface;
    evaluate(
        cam,
        obs,
        |xy| surface.point(crate::geometry::SurfacePoint::new(xy[0], xy[1])),
        || surface.intersect(&cam.pixel_ray(obs.px)?),
    )
}

fn evaluate(
    cam: &CameraModel,
    obs: &Observation,
    point: impl Fn([f64; 2]) -> FieldPoint,
    hit: impl FnOnce() -> Option<FieldPoint>,
) -> Option<([f64; 2], usize)> {
    let value = match obs.target {
        Target::Point(xy) => {
            let q = cam.project(point(xy))?;
            ([q.u - obs.px.u, q.v - obs.px.v], 2)
        }
        Target::Curve(c) => {
            let p = hit()?;
            let (xy, tangent) = supporting(c, p)?;
            let q = cam.project(point(xy))?;
            let t = cam.project(point([
                xy[0] + 0.01 * tangent[0],
                xy[1] + 0.01 * tangent[1],
            ]))?;
            let dx = t.u - q.u;
            let dy = t.v - q.v;
            let len = dx.hypot(dy);
            if len <= 1e-12 {
                return None;
            }
            (
                [(dx * (obs.px.v - q.v) - dy * (obs.px.u - q.u)) / len, 0.0],
                1,
            )
        }
    };
    value.0[..value.1]
        .iter()
        .all(|v| v.is_finite())
        .then_some(value)
}

pub(super) fn rows(obs: &Observation) -> usize {
    if matches!(obs.target, Target::Point(_)) {
        2
    } else {
        1
    }
}

pub(super) fn extent(curve: CentreCurve, p: FieldPoint) -> f64 {
    match curve {
        CentreCurve::Segment { a, b } => {
            let dx = b[0] - a[0];
            let dy = b[1] - a[1];
            let len = dx.hypot(dy);
            let t = ((p.x - a[0]) * dx + (p.y - a[1]) * dy) / len;
            (-t).max(t - len).max(0.0)
        }
        CentreCurve::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
        } => {
            if sweep_rad.abs() >= TAU - 1e-12 {
                return 0.0;
            }
            let angle = (p.y - centre[1]).atan2(p.x - centre[0]);
            let directed = ((angle - start_rad) * sweep_rad.signum()).rem_euclid(TAU);
            if directed <= sweep_rad.abs() {
                return 0.0;
            }
            radius_m * (directed - sweep_rad.abs()).min(TAU - directed).min(PI)
        }
    }
}
