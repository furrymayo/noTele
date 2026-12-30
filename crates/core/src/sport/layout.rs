//! Marking families to concrete markings (docs/SPEC.md §9.2, §9.3).
//!
//! A family is evaluated once per loop instance (`i`, optionally `j`); the
//! instance is kept when `when` holds. Polygons are normalised to
//! counter-clockwise winding; every point must lie inside the extent. Arcs
//! are validated and normalised by [`ArcBand::new`] (positive sweep) and the
//! whole band must lie inside the extent. A family on a surface plane is
//! written in the plane's `(u, v)` and must lie inside the plane's extent
//! (`u` along the base, `v` up the face; card MB-01).

use std::collections::HashSet;

use super::def::{ArcComp, Comp, FamilyDef, FamilyShape, PointComp};
use super::error::Sink;
use super::expr::eval::{Env, eval, is_true};
use super::load::report_eval_error;
use crate::field::{ArcBand, ArcError, FieldExtent, Marking, MarkingGeometry, PlaneId};
use crate::geometry::SurfacePoint;

/// Smallest polygon area accepted, square metres.
pub(crate) const MIN_POLYGON_AREA_M2: f64 = 1e-9;
/// Tolerance for the inside-the-extent test, metres.
pub(crate) const EXTENT_TOLERANCE_M: f64 = 1e-9;

/// Twice the signed area (shoelace); positive when counter-clockwise seen
/// from `+z`.
pub(crate) fn signed_area_x2(pts: &[SurfacePoint]) -> f64 {
    let n = pts.len();
    let mut s = 0.0;
    for k in 0..n {
        let a = pts[k];
        let b = pts[(k + 1) % n];
        s += a.x * b.y - b.x * a.y;
    }
    s
}

/// Reverses clockwise polygons; `Err` with the absolute area when degenerate.
pub(crate) fn normalise_ccw(pts: &mut [SurfacePoint]) -> Result<(), f64> {
    let a2 = signed_area_x2(pts);
    let area = (a2 / 2.0).abs();
    if !area.is_finite() || area < MIN_POLYGON_AREA_M2 {
        return Err(area);
    }
    if a2 < 0.0 {
        pts.reverse();
    }
    Ok(())
}

pub(crate) fn inside(extent: &FieldExtent, p: SurfacePoint) -> bool {
    let t = EXTENT_TOLERANCE_M;
    p.x >= extent.x_min_m - t
        && p.x <= extent.x_max_m + t
        && p.y >= extent.y_min_m - t
        && p.y <= extent.y_max_m + t
}

/// Where a family's markings must lie: the field extent, or a plane's
/// `(u, v)` extent.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Bounds {
    Ground(FieldExtent),
    Plane(FieldExtent, PlaneId),
}

impl Bounds {
    fn extent(&self) -> &FieldExtent {
        match self {
            Bounds::Ground(e) | Bounds::Plane(e, _) => e,
        }
    }

    /// "the extent x ..., y ..." or "plane 'id' (u ..., v ...)".
    fn describe(&self) -> String {
        match self {
            Bounds::Ground(e) => format!(
                "the extent x {:.4}..{:.4}, y {:.4}..{:.4}",
                e.x_min_m, e.x_max_m, e.y_min_m, e.y_max_m
            ),
            Bounds::Plane(e, id) => format!(
                "plane '{id}' (u {:.4}..{:.4}, v {:.4}..{:.4})",
                e.x_min_m, e.x_max_m, e.y_min_m, e.y_max_m
            ),
        }
    }
}

struct Gen<'a, 's, 't> {
    fam: &'a FamilyDef,
    env: Env<'a>,
    sink: &'s mut Sink<'t>,
    /// Expression keys already reported for this family, so one bad
    /// expression does not produce one error per instance.
    reported: HashSet<String>,
}

impl Gen<'_, '_, '_> {
    fn context(&self) -> String {
        match (self.fam.count, self.fam.count_j) {
            (Some(_), Some(_)) => format!("for i={}, j={}", self.env.i, self.env.j),
            (Some(_), None) => format!("for i={}", self.env.i),
            _ => String::new(),
        }
    }

    fn once(&mut self, key: &str, mut report: impl FnMut(&mut Sink<'_>)) {
        if self.reported.insert(key.to_owned()) {
            report(self.sink);
        }
    }

    fn eval(&mut self, c: &Comp) -> Option<f64> {
        match eval(&c.node, &self.env, &c.key) {
            Ok(v) => Some(v),
            Err(e) => {
                let ctx = self.context();
                self.once(&c.key, |sink| report_eval_error(sink, c, &e, &ctx));
                None
            }
        }
    }

    fn point(&mut self, p: &PointComp) -> Option<SurfacePoint> {
        let x = self.eval(&p.x);
        let y = self.eval(&p.y);
        Some(SurfacePoint { x: x?, y: y? })
    }

    fn check_inside(
        &mut self,
        id: &str,
        p: SurfacePoint,
        pc_key: &str,
        pc_span: super::error::Span,
        bounds: &Bounds,
    ) -> bool {
        if inside(bounds.extent(), p) {
            return true;
        }
        let msg = format!(
            "marking '{id}' has a point ({:.4}, {:.4}) outside {}",
            p.x,
            p.y,
            bounds.describe()
        );
        self.once(pc_key, |sink| sink.span(pc_span, pc_key, msg.clone()));
        false
    }

    /// Evaluates and validates an arc family instance; `None` after
    /// reporting (once per key) when a value fails or the band does not fit.
    fn arc(&mut self, id: &str, arc: &ArcComp, bounds: &Bounds) -> Option<ArcBand> {
        let centre = self.point(&arc.centre);
        let radius = self.eval(&arc.radius);
        let start = self.eval(&arc.start);
        let sweep = self.eval(&arc.sweep);
        let width = self.eval(&arc.width);
        let (Some(centre), Some(radius), Some(start), Some(sweep), Some(width)) =
            (centre, radius, start, sweep, width)
        else {
            return None;
        };
        let band = match ArcBand::new(centre, radius, start, sweep, width) {
            Ok(band) => band,
            Err(e) => {
                let ctx = self.context();
                let (c, msg) = match e {
                    ArcError::BadWidth => (
                        &arc.width,
                        format!("arc width evaluates to {width} m {ctx}: must be > 0"),
                    ),
                    ArcError::RadiusTooSmall => (
                        &arc.radius,
                        format!(
                            "arc radius evaluates to {radius} m {ctx}: must be greater than half the width ({} m)",
                            width / 2.0
                        ),
                    ),
                    ArcError::BadSweep => (
                        &arc.sweep,
                        format!(
                            "arc sweep evaluates to {sweep} rad {ctx}: must be non-zero and at most 2 pi in magnitude"
                        ),
                    ),
                    // Evaluated values are always finite; kept for totality.
                    ArcError::NotFinite => (&arc.centre.x, format!("{e} {ctx}")),
                };
                self.once(&c.key, |sink| sink.span(c.span, &c.key, msg.clone()));
                return None;
            }
        };
        let b = band.bounds();
        let corners = [
            SurfacePoint::new(b.x_min_m, b.y_min_m),
            SurfacePoint::new(b.x_max_m, b.y_max_m),
        ];
        if corners.iter().all(|p| inside(bounds.extent(), *p)) {
            return Some(band);
        }
        let msg = format!(
            "marking '{id}' has an arc band spanning x {:.4}..{:.4}, y {:.4}..{:.4}, outside {}",
            b.x_min_m,
            b.x_max_m,
            b.y_min_m,
            b.y_max_m,
            bounds.describe()
        );
        let (key, span) = (&arc.centre.key, arc.centre.span);
        self.once(key, |sink| sink.span(span, key, msg.clone()));
        None
    }
}

/// Generates every marking of `fam` into `out`, recording errors in `sink`.
pub(crate) fn generate(
    fam: &FamilyDef,
    consts: &[f64],
    extent: &Bounds,
    sink: &mut Sink<'_>,
    out: &mut Vec<Marking>,
    seen_ids: &mut HashSet<String>,
) {
    let count = fam.count.unwrap_or(1);
    let count_j = fam.count_j.unwrap_or(1);
    let mut g = Gen {
        fam,
        env: Env {
            consts,
            ..Env::EMPTY
        },
        sink,
        reported: HashSet::new(),
    };
    for i in 0..count {
        for j in 0..count_j {
            g.env.i = f64::from(i);
            g.env.j = f64::from(j);
            if let Some(w) = &fam.when {
                match g.eval(w) {
                    Some(v) if is_true(v) => {}
                    _ => continue,
                }
            }
            let id = match (fam.count, fam.count_j) {
                (Some(_), Some(_)) => format!("{}#{i}.{j}", fam.id),
                (Some(_), None) => format!("{}#{i}", fam.id),
                _ => fam.id.clone(),
            };
            let ordinal = match &fam.ordinal {
                None => None,
                Some(o) => match g.eval(o) {
                    None => continue,
                    Some(v) => {
                        let ok = v.fract() == 0.0
                            && v >= f64::from(i32::MIN)
                            && v <= f64::from(i32::MAX);
                        if !ok {
                            let ctx = g.context();
                            let msg = format!(
                                "ordinal evaluates to {v} {ctx}: not an integer within i32"
                            );
                            g.once(&o.key, |sink| sink.span(o.span, &o.key, msg.clone()));
                            continue;
                        }
                        // Checked above: integral and within range.
                        Some(v as i32)
                    }
                },
            };
            let geometry = match &fam.shape {
                FamilyShape::Stripe { a, b, width } => {
                    let pa = g.point(a);
                    let pb = g.point(b);
                    let w = g.eval(width);
                    let (Some(pa), Some(pb), Some(w)) = (pa, pb, w) else {
                        continue;
                    };
                    if w <= 0.0 {
                        let ctx = g.context();
                        let msg = format!("stripe width evaluates to {w} m {ctx}: must be > 0");
                        g.once(&width.key, |sink| {
                            sink.span(width.span, &width.key, msg.clone())
                        });
                        continue;
                    }
                    let ok_a = g.check_inside(&id, pa, &a.key, a.span, extent);
                    let ok_b = g.check_inside(&id, pb, &b.key, b.span, extent);
                    if !(ok_a && ok_b) {
                        continue;
                    }
                    // On a plane the painted band must lie on the face: its
                    // four width-offset corners (as for a graphic stripe);
                    // a zero-length stripe has no band. The ground keeps its
                    // centre-line rule (schema 1).
                    if let Bounds::Plane(..) = extent {
                        match crate::field::stripe_band(pa, pb, w) {
                            None => {
                                let ctx = g.context();
                                let msg = format!(
                                    "marking '{id}' {ctx}: a stripe on a plane has zero length"
                                );
                                g.once(&b.key, |sink| sink.span(b.span, &b.key, msg.clone()));
                                continue;
                            }
                            Some(corners) => {
                                if let Some(c) =
                                    corners.iter().find(|c| !inside(extent.extent(), **c))
                                {
                                    let msg = format!(
                                        "marking '{id}' has a painted corner ({:.4}, {:.4}) of its {w} m width outside {}",
                                        c.x,
                                        c.y,
                                        extent.describe()
                                    );
                                    g.once(&width.key, |sink| {
                                        sink.span(width.span, &width.key, msg.clone())
                                    });
                                    continue;
                                }
                            }
                        }
                    }
                    MarkingGeometry::Stripe {
                        a: pa,
                        b: pb,
                        width_m: w,
                    }
                }
                FamilyShape::Rect {
                    x_min,
                    x_max,
                    y_min,
                    y_max,
                } => {
                    let vals = [g.eval(x_min), g.eval(x_max), g.eval(y_min), g.eval(y_max)];
                    let [Some(x0), Some(x1), Some(y0), Some(y1)] = vals else {
                        continue;
                    };
                    if x0 >= x1 || y0 >= y1 {
                        let ctx = g.context();
                        let msg = format!(
                            "rect is empty {ctx}: x {x0}..{x1} m, y {y0}..{y1} m (min must be less than max)"
                        );
                        g.once(&x_min.key, |sink| {
                            sink.span(x_min.span, &x_min.key, msg.clone())
                        });
                        continue;
                    }
                    let pts = vec![
                        SurfacePoint { x: x0, y: y0 },
                        SurfacePoint { x: x1, y: y0 },
                        SurfacePoint { x: x1, y: y1 },
                        SurfacePoint { x: x0, y: y1 },
                    ];
                    let mut ok = true;
                    for (p, c) in pts.iter().zip([x_min, x_max, x_max, x_min]) {
                        ok &= g.check_inside(&id, *p, &c.key, c.span, extent);
                    }
                    if !ok {
                        continue;
                    }
                    MarkingGeometry::Polygon { vertices: pts }
                }
                FamilyShape::Polygon {
                    vertices,
                    key,
                    span,
                } => {
                    let mut pts = Vec::with_capacity(vertices.len());
                    let mut ok = true;
                    for v in vertices {
                        match g.point(v) {
                            Some(p) => {
                                ok &= g.check_inside(&id, p, &v.key, v.span, extent);
                                pts.push(p);
                            }
                            None => ok = false,
                        }
                    }
                    if !ok {
                        continue;
                    }
                    if let Err(area) = normalise_ccw(&mut pts) {
                        let ctx = g.context();
                        let msg = format!("polygon is degenerate {ctx}: area {area:e} m^2");
                        g.once(key, |sink| sink.span(*span, key, msg.clone()));
                        continue;
                    }
                    MarkingGeometry::Polygon { vertices: pts }
                }
                FamilyShape::Arc(arc) => {
                    let Some(band) = g.arc(&id, arc, extent) else {
                        continue;
                    };
                    MarkingGeometry::Arc {
                        centre: band.centre,
                        radius_m: band.radius_m,
                        start_rad: band.start_rad,
                        sweep_rad: band.sweep_rad,
                        width_m: band.width_m,
                    }
                }
            };
            if !seen_ids.insert(id.clone()) {
                let msg = format!("marking id '{id}' is already used");
                let key = format!("{}.id", fam.key);
                g.once(&key, |sink| sink.span(fam.id_span, &key, msg.clone()));
                continue;
            }
            out.push(Marking {
                id,
                class: fam.class,
                label: fam.label.clone(),
                ordinal,
                surface: fam.surface,
                verify: fam.verify,
                geometry,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn winding_is_normalised() {
        let mut cw = vec![
            SurfacePoint { x: 0.0, y: 0.0 },
            SurfacePoint { x: 0.0, y: 1.0 },
            SurfacePoint { x: 1.0, y: 1.0 },
            SurfacePoint { x: 1.0, y: 0.0 },
        ];
        assert!(signed_area_x2(&cw) < 0.0);
        normalise_ccw(&mut cw).unwrap();
        assert!(signed_area_x2(&cw) > 0.0);
        let mut flat = vec![
            SurfacePoint { x: 0.0, y: 0.0 },
            SurfacePoint { x: 1.0, y: 0.0 },
            SurfacePoint { x: 2.0, y: 0.0 },
        ];
        assert_eq!(normalise_ccw(&mut flat), Err(0.0));
    }
}
