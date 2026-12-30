//! Graphics on surface planes (docs/SPEC.md §4.2, §9.3.1; card MB-01): the
//! footprint of a graphic in its surface's coordinates and the check that
//! a graphic on a plane stays inside the plane's extent, so nothing
//! straddles a crease between two faces.
//!
//! A rule graphic moves with the game state, so the loader evaluates it at
//! the initial state and at the corners of the declared ranges of the state
//! variables it depends on (directly or through derived values): every
//! combination when there are at most [`MAX_CORNER_STATES`], else each
//! variable alone at each end. A graphic that leaves its plane at any of
//! them is a located load error. The runtime checks every state again and
//! leaves a graphic that leaves its plane out of the scene (a failure, fail
//! closed). The ground has no such check (a ground graphic may run past
//! the extent, where the surface is clamped, docs/SPEC.md §4.2).

use std::collections::BTreeSet;

use super::SportDefinition;
use super::def::{Comp, GraphicTemplate, TemplateShape};
use super::error::Sink;
use super::expr::eval::Env;
use super::expr::{Node, Slot, Ty};
use super::layout::inside;
use super::rules::evaluate_template;
use crate::field::{ArcBand, OutlineBand, PlaneId, SurfacePlane, SurfaceRef};
use crate::geometry::SurfacePoint;
use crate::scene::{Anchor, Graphic, Shape};

/// Most state combinations tried per graphic before falling back to one
/// variable at a time.
pub(crate) const MAX_CORNER_STATES: usize = 1024;

/// The points whose hull is the graphic's footprint, in its surface's
/// coordinates (field `(x, y)` on the ground, `(u, v)` on a plane), after
/// the anchor's placement: a stripe's four corners, an area's vertices, an
/// arc band's exact bounding box, an outline band's two boundary loops.
/// `Err` for a shape that is not drawable (already a failure elsewhere).
pub(crate) fn footprint(g: &Graphic) -> Result<Vec<SurfacePoint>, String> {
    let Anchor::Field {
        origin,
        heading_rad,
        ..
    } = g.anchor
    else {
        return Ok(Vec::new());
    };
    let (s, c) = heading_rad.sin_cos();
    let place = |p: SurfacePoint| {
        SurfacePoint::new(origin.x + c * p.x - s * p.y, origin.y + s * p.x + c * p.y)
    };
    Ok(match &g.shape {
        Shape::Stripe { a, b, width_m } => {
            let (dx, dy) = (b.x - a.x, b.y - a.y);
            let len = dx.hypot(dy);
            if len.is_nan() || len <= 0.0 {
                return Err("stripe has zero length".into());
            }
            let (nx, ny) = (-dy / len * width_m / 2.0, dx / len * width_m / 2.0);
            [
                SurfacePoint::new(a.x + nx, a.y + ny),
                SurfacePoint::new(b.x + nx, b.y + ny),
                SurfacePoint::new(b.x - nx, b.y - ny),
                SurfacePoint::new(a.x - nx, a.y - ny),
            ]
            .into_iter()
            .map(place)
            .collect()
        }
        Shape::Area { vertices, .. } => vertices.iter().map(|p| place(*p)).collect(),
        Shape::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => {
            let band = ArcBand::new(
                place(*centre),
                *radius_m,
                start_rad + heading_rad,
                *sweep_rad,
                *width_m,
            )
            .map_err(|e| e.to_string())?;
            let b = band.bounds();
            vec![
                SurfacePoint::new(b.x_min_m, b.y_min_m),
                SurfacePoint::new(b.x_max_m, b.y_max_m),
            ]
        }
        Shape::Outline { vertices, width_m } => OutlineBand::new(vertices, *width_m)
            .map_err(|e| e.to_string())?
            .boundary()
            .map(place)
            .collect(),
    })
}

/// Why a graphic on `plane` is not inside its extent; `None` when it is.
pub(crate) fn extent_error(g: &Graphic, plane: &SurfacePlane) -> Option<String> {
    let e = plane.extent();
    let pts = match footprint(g) {
        Ok(p) => p,
        Err(m) => return Some(m),
    };
    let out = pts.into_iter().find(|p| !inside(&e, *p))?;
    Some(format!(
        "leaves plane '{}' (u {:.4}..{:.4}, v {:.4}..{:.4}) at ({:.4}, {:.4})",
        plane.id, e.x_min_m, e.x_max_m, e.y_min_m, e.y_max_m, out.x, out.y
    ))
}

/// The plane error of an evaluated graphic against `planes`: `None` on the
/// ground or inside its plane.
pub(crate) fn plane_error_in(g: &Graphic, planes: &[SurfacePlane]) -> Option<String> {
    let SurfaceRef::Plane(id) = g.surface()? else {
        return None;
    };
    match planes.iter().find(|p| p.id == id) {
        Some(p) => extent_error(g, p),
        None => Some(format!("no surface plane '{id}'")),
    }
}

fn visit(node: &Node, f: &mut impl FnMut(&Slot)) {
    match node {
        Node::Lit(_) => {}
        Node::Ref(s) => f(s),
        Node::Neg(x) | Node::Not(x) => visit(x, f),
        Node::Arith { lhs, rhs, .. } | Node::Cmp { lhs, rhs, .. } => {
            visit(lhs, f);
            visit(rhs, f);
        }
        Node::And(a, b) | Node::Or(a, b) | Node::Min(a, b) | Node::Max(a, b) => {
            visit(a, f);
            visit(b, f);
        }
        Node::If(a, b, c) | Node::Clamp(a, b, c) => {
            visit(a, f);
            visit(b, f);
            visit(c, f);
        }
        Node::Math { args, .. } => args.iter().for_each(|a| visit(a, f)),
    }
}

/// Every expression of a template.
fn comps(t: &GraphicTemplate) -> Vec<&Comp> {
    let mut out = vec![&t.visible];
    if let Some(a) = &t.anchor {
        out.extend([&a.x, &a.y, &a.heading]);
    }
    match &t.shape {
        TemplateShape::Stripe(st) => out.extend([&st.a.x, &st.a.y, &st.b.x, &st.b.y, &st.width]),
        TemplateShape::Area { vertices, image } => {
            out.extend(vertices.iter().flat_map(|v| [&v.x, &v.y]));
            if let Some(im) = image {
                out.extend([&im.x_min, &im.x_max, &im.y_min, &im.y_max]);
            }
        }
        TemplateShape::Arc(a) => out.extend([
            &a.centre.x,
            &a.centre.y,
            &a.radius,
            &a.start,
            &a.sweep,
            &a.width,
        ]),
        TemplateShape::Outline(o) => {
            out.extend(o.vertices.iter().flat_map(|v| [&v.x, &v.y]));
            out.push(&o.width);
        }
    }
    out
}

impl SportDefinition {
    /// The plane error of an evaluated rule graphic (runtime check).
    pub(crate) fn plane_error(&self, g: &Graphic) -> Option<String> {
        plane_error_in(g, &self.planes)
    }

    /// State variables `t` depends on, directly or through derived values.
    fn state_deps(&self, t: &GraphicTemplate) -> BTreeSet<usize> {
        let mut vars = BTreeSet::new();
        let mut seen = BTreeSet::new();
        let mut stack: Vec<&Node> = comps(t).into_iter().map(|c| &c.node).collect();
        while let Some(n) = stack.pop() {
            let mut derived = Vec::new();
            visit(n, &mut |s| match s {
                Slot::State(k) => {
                    vars.insert(*k);
                }
                Slot::Derived(k) => derived.push(*k),
                _ => {}
            });
            for k in derived {
                if seen.insert(k)
                    && let Some(d) = self.derived.get(k)
                {
                    stack.push(&d.comp.node);
                }
            }
        }
        vars
    }

    /// The ends of a state variable's declared range: min and max of a
    /// number or length with both, both values of a bool, every variant of
    /// an enumeration; nothing otherwise.
    fn range_ends(&self, k: usize) -> Vec<f64> {
        let Some(d) = self.state.get(k) else {
            return Vec::new();
        };
        match d.var.ty {
            Ty::Bool => vec![0.0, 1.0],
            Ty::Enum(i) => (0..self.enums.get(i).map_or(0, |e| e.variants.len()))
                .map(|v| v as f64)
                .collect(),
            Ty::Number | Ty::Length => match (d.var.min, d.var.max) {
                (Some(lo), Some(hi)) => vec![lo, hi],
                _ => Vec::new(),
            },
        }
    }

    /// The states a template on a plane is checked at (module docs).
    fn corner_states(&self, t: &GraphicTemplate) -> Vec<Vec<f64>> {
        let init = self.initial_values();
        let mut out = vec![init.clone()];
        let axes: Vec<(usize, Vec<f64>)> = self
            .state_deps(t)
            .into_iter()
            .map(|k| (k, self.range_ends(k)))
            .filter(|(_, e)| !e.is_empty())
            .collect();
        let combos = axes
            .iter()
            .try_fold(1usize, |n, (_, e)| n.checked_mul(e.len()))
            .filter(|n| *n <= MAX_CORNER_STATES);
        match combos {
            Some(n) => {
                for mut idx in 0..n {
                    let mut s = init.clone();
                    for (k, ends) in &axes {
                        s[*k] = ends[idx % ends.len()];
                        idx /= ends.len();
                    }
                    out.push(s);
                }
            }
            None => {
                for (k, ends) in &axes {
                    for v in ends {
                        let mut s = init.clone();
                        s[*k] = *v;
                        out.push(s);
                    }
                }
            }
        }
        out
    }

    /// Load-time check of every rule graphic on a plane (module docs): one
    /// located error per graphic that leaves its plane.
    pub(crate) fn check_plane_graphics(&self, sink: &mut Sink<'_>) {
        for (i, msg) in self.plane_graphic_problems() {
            let t = &self.graphics[i];
            sink.span(t.span, &t.key, msg);
        }
    }
}

impl SportDefinition {
    /// `(template index, message)` of every rule graphic on a plane that
    /// leaves it at one of [`corner_states`](Self::corner_states).
    fn plane_graphic_problems(&self) -> Vec<(usize, String)> {
        let mut out = Vec::new();
        for (i, t) in self.graphics.iter().enumerate() {
            if t.surface.is_ground() {
                continue;
            }
            for values in self.corner_states(t) {
                let derived = self.eval_derived(&values);
                let env = Env {
                    consts: &self.const_values,
                    state: &values,
                    derived: &derived,
                    ..Env::EMPTY
                };
                let Ok(Some(g)) = evaluate_template(t, &env) else {
                    continue;
                };
                if let Some(e) = self.plane_error(&g) {
                    let at: Vec<String> = self
                        .state
                        .iter()
                        .zip(&values)
                        .map(|(d, v)| format!("{} = {}", d.var.name, self.to_value(d.var.ty, *v)))
                        .collect();
                    let with = if at.is_empty() {
                        String::new()
                    } else {
                        format!(" with {}", at.join(", "))
                    };
                    out.push((i, format!("graphic '{}' {e}{with}", t.name)));
                    break;
                }
            }
        }
        out
    }

    /// This sport with `planes` replacing its planes of the same id or
    /// added (a venue's planes, SPEC §9.2), and the problems the change
    /// makes: `(plane id, message)` for every plane marking (its whole
    /// painted footprint) and every rule graphic (over the loader's state
    /// sampling) on a replaced or added plane that leaves it. The returned
    /// sport carries the new planes, so a graphics file loaded against it
    /// and its run-time graphics are checked against them.
    pub fn with_planes(
        &self,
        planes: &[SurfacePlane],
    ) -> (SportDefinition, Vec<(PlaneId, String)>) {
        let mut d = self.clone();
        for p in planes {
            match d.planes.iter_mut().find(|q| q.id == p.id) {
                Some(q) => *q = p.clone(),
                None => d.planes.push(p.clone()),
            }
        }
        let changed: BTreeSet<PlaneId> = planes.iter().map(|p| p.id).collect();
        let mut problems = Vec::new();
        for m in &d.plane_markings {
            let SurfaceRef::Plane(id) = m.surface else {
                continue;
            };
            if !changed.contains(&id) {
                continue;
            }
            let fits = d
                .plane(&id)
                .is_some_and(|p| m.geometry.footprint_inside(&p.extent(), true));
            if !fits {
                problems.push((id, format!("marking '{}' leaves it", m.id)));
            }
        }
        for (i, msg) in d.plane_graphic_problems() {
            if let SurfaceRef::Plane(id) = d.graphics[i].surface
                && changed.contains(&id)
            {
                problems.push((id, msg));
            }
        }
        (d, problems)
    }
}
