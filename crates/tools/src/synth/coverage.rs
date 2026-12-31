//! Exact paint coverage by footprint clipping (card M1-04, D4.1, D6).
//!
//! A pixel's footprint on the surface is the quadrilateral of its four
//! corner hits in surface `(x, y)` coordinates. The paint coverage of a
//! marking is `area(quad ∩ polygon) / area(quad)`, computed by
//! Sutherland-Hodgman clipping of the (possibly non-convex) marking polygon
//! against the convex footprint quad. A paint is a signed union of simple
//! polygons (a ring is its outer disc minus its inner disc), so coverage is
//! the signed sum of the clipped areas.
//!
//! The same function serves every pass (the full render and the clean
//! measurement render, D4.3); only shading inputs differ.

use super::court::{self, CourtSpec};
use super::shot::{DressingSpec, LogoShape};
use notele_core::field::{
    ArcBand, ArcSide, FieldExtent, FieldModel, MarkingClass, MarkingGeometry,
};
use notele_core::geometry::SurfacePoint;

/// Largest sagitta of an arc paint piece's outer edge, metres (card M2-08):
/// an arc band is painted as annular-sector quads whose outer chord departs
/// from the true circle by at most this much (1e-3 px at 1 cm per pixel).
pub const ARC_PAINT_SAGITTA_M: f64 = 1e-5;

/// A position in the surface `(x, y)` plane, metres.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Xy {
    pub x: f64,
    pub y: f64,
}

impl Xy {
    pub const fn new(x: f64, y: f64) -> Xy {
        Xy { x, y }
    }

    pub fn from_surface(p: SurfacePoint) -> Xy {
        Xy { x: p.x, y: p.y }
    }

    fn sub(self, o: Xy) -> Xy {
        Xy::new(self.x - o.x, self.y - o.y)
    }

    fn cross(self, o: Xy) -> f64 {
        self.x * o.y - self.y * o.x
    }

    fn dist(self, o: Xy) -> f64 {
        (self.x - o.x).hypot(self.y - o.y)
    }
}

/// An axis-aligned rectangle in the surface plane, metres.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bbox {
    pub x0: f64,
    pub y0: f64,
    pub x1: f64,
    pub y1: f64,
}

impl Bbox {
    /// The empty box (meets nothing).
    pub const EMPTY: Bbox = Bbox {
        x0: f64::INFINITY,
        y0: f64::INFINITY,
        x1: f64::NEG_INFINITY,
        y1: f64::NEG_INFINITY,
    };

    pub fn of(points: &[Xy]) -> Bbox {
        let mut b = Bbox::EMPTY;
        for p in points {
            b.include(*p);
        }
        b
    }

    pub fn include(&mut self, p: Xy) {
        self.x0 = self.x0.min(p.x);
        self.y0 = self.y0.min(p.y);
        self.x1 = self.x1.max(p.x);
        self.y1 = self.y1.max(p.y);
    }

    pub fn meets(&self, o: &Bbox) -> bool {
        self.x0 <= o.x1 && o.x0 <= self.x1 && self.y0 <= o.y1 && o.y0 <= self.y1
    }

    pub fn expanded(&self, m: f64) -> Bbox {
        Bbox {
            x0: self.x0 - m,
            y0: self.y0 - m,
            x1: self.x1 + m,
            y1: self.y1 + m,
        }
    }

    pub fn is_empty(&self) -> bool {
        !(self.x0 <= self.x1 && self.y0 <= self.y1)
    }

    pub fn width(&self) -> f64 {
        self.x1 - self.x0
    }

    pub fn height(&self) -> f64 {
        self.y1 - self.y0
    }
}

/// Signed area of a polygon (positive counter-clockwise).
pub fn signed_area(p: &[Xy]) -> f64 {
    let n = p.len();
    if n < 3 {
        return 0.0;
    }
    let mut s = 0.0;
    for i in 0..n {
        let a = p[i];
        let b = p[(i + 1) % n];
        s += a.x * b.y - b.x * a.y;
    }
    0.5 * s
}

/// Whether `p` lies inside the simple polygon `poly` (crossing number;
/// points exactly on an edge may go either way).
pub fn point_in_polygon(poly: &[Xy], p: Xy) -> bool {
    let n = poly.len();
    let mut inside = false;
    for i in 0..n {
        let a = poly[i];
        let b = poly[(i + 1) % n];
        if (a.y > p.y) != (b.y > p.y) {
            let x = a.x + (p.y - a.y) * (b.x - a.x) / (b.y - a.y);
            if p.x < x {
                inside = !inside;
            }
        }
    }
    inside
}

/// A convex pixel footprint: the four corner hits in pixel-corner order
/// (top-left, top-right, bottom-right, bottom-left in the image).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quad {
    pub c: [Xy; 4],
    /// `|area|`, square metres.
    pub area: f64,
    /// `+1.0` when the corners run counter-clockwise in the surface plane,
    /// `-1.0` when clockwise.
    pub orient: f64,
    pub bbox: Bbox,
    /// Longest side, metres.
    pub max_edge: f64,
}

impl Quad {
    /// `None` when the quad is degenerate or not strictly convex (the
    /// caller then falls back to supersampling).
    pub fn new(c: [Xy; 4]) -> Option<Quad> {
        if c.iter().any(|p| !(p.x.is_finite() && p.y.is_finite())) {
            return None;
        }
        let a = signed_area(&c);
        if a.is_nan() || a.abs() <= 1e-18 {
            return None;
        }
        let orient = a.signum();
        let mut max_edge: f64 = 0.0;
        for i in 0..4 {
            let p = c[i];
            let q = c[(i + 1) % 4];
            let r = c[(i + 2) % 4];
            let turn = q.sub(p).cross(r.sub(q)) * orient;
            if turn.is_nan() || turn <= 0.0 {
                return None;
            }
            max_edge = max_edge.max(p.dist(q));
        }
        Some(Quad {
            c,
            area: a.abs(),
            orient,
            bbox: Bbox::of(&c),
            max_edge,
        })
    }
}

/// Reusable buffers for polygon clipping (no allocation per pixel).
#[derive(Default)]
pub struct Clipper {
    a: Vec<Xy>,
    b: Vec<Xy>,
}

impl Clipper {
    /// `|area(subject ∩ quad)|` by Sutherland-Hodgman against the convex
    /// quad. The subject may be non-convex: the bridging edges the
    /// algorithm introduces have zero net area.
    pub fn clip_area(&mut self, subject: &[Xy], quad: &Quad) -> f64 {
        self.a.clear();
        self.a.extend_from_slice(subject);
        for k in 0..4 {
            let e0 = quad.c[k];
            let e1 = quad.c[(k + 1) % 4];
            let edge = e1.sub(e0);
            let inside = |p: Xy| edge.cross(p.sub(e0)) * quad.orient >= 0.0;
            self.b.clear();
            let n = self.a.len();
            for i in 0..n {
                let p = self.a[i];
                let q = self.a[(i + 1) % n];
                let pin = inside(p);
                let qin = inside(q);
                if pin {
                    self.b.push(p);
                }
                if pin != qin {
                    // p + t (q - p) on the line through e0, e1.
                    let d = q.sub(p);
                    let denom = edge.cross(d);
                    let t = if denom == 0.0 {
                        0.0
                    } else {
                        edge.cross(e0.sub(p)) / denom
                    };
                    self.b.push(Xy::new(p.x + t * d.x, p.y + t * d.y));
                }
            }
            std::mem::swap(&mut self.a, &mut self.b);
            if self.a.len() < 3 {
                return 0.0;
            }
        }
        signed_area(&self.a).abs()
    }
}

/// One signed simple polygon of a paint.
#[derive(Clone, Debug, PartialEq)]
pub struct PaintPart {
    pub vertices: Vec<Xy>,
    /// `+1.0` adds area, `-1.0` removes it (a hole inside a positive part).
    pub sign: f64,
    pub bbox: Bbox,
}

impl PaintPart {
    pub fn new(vertices: Vec<Xy>, sign: f64) -> PaintPart {
        let bbox = Bbox::of(&vertices);
        PaintPart {
            vertices,
            sign,
            bbox,
        }
    }
}

/// Which shading layer a paint belongs to (D4.2: turf -> dressing -> white).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintLayer {
    /// White field paint: lines, short marks, glyph frames.
    White,
    /// A dressing fill (end zones).
    Fill,
    /// A dressing logo shape.
    Logo,
}

/// Where a paint came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaintSource {
    /// Index into `FieldModel::markings`.
    Marking(usize),
    /// Generator-owned dressing (D6).
    Dressing,
}

/// A painted shape on the surface: a signed union of simple polygons.
#[derive(Clone, Debug, PartialEq)]
pub struct Paint {
    pub id: String,
    pub source: PaintSource,
    pub layer: PaintLayer,
    /// Display colour (gamma-encoded R'G'B'); white paint uses the shot's
    /// paint colour and ignores this.
    pub rgb: [f64; 3],
    pub parts: Vec<PaintPart>,
    pub bbox: Bbox,
    /// For an image logo (card M2-14): index into the scene's test images;
    /// the colour comes from the image at the pixel's floor point, `rgb`
    /// is ignored.
    pub image: Option<u16>,
}

impl Paint {
    pub fn new(
        id: String,
        source: PaintSource,
        layer: PaintLayer,
        rgb: [f64; 3],
        parts: Vec<PaintPart>,
    ) -> Paint {
        let mut bbox = Bbox::EMPTY;
        for p in &parts {
            if p.sign > 0.0 {
                for v in &p.vertices {
                    bbox.include(*v);
                }
            }
        }
        Paint {
            id,
            source,
            layer,
            rgb,
            parts,
            bbox,
            image: None,
        }
    }

    /// Coverage of this paint over a footprint quad, in `[0, 1]`.
    pub fn coverage(&self, clipper: &mut Clipper, quad: &Quad) -> f64 {
        if !self.bbox.meets(&quad.bbox) {
            return 0.0;
        }
        let mut a = 0.0;
        for part in &self.parts {
            if part.bbox.meets(&quad.bbox) {
                a += part.sign * clipper.clip_area(&part.vertices, quad);
            }
        }
        (a / quad.area).clamp(0.0, 1.0)
    }

    /// Point membership, `0.0` or `1.0` (holes removed), for the
    /// supersampled fallback and the brute-force reference.
    pub fn contains(&self, p: Xy) -> f64 {
        if p.x < self.bbox.x0 || p.x > self.bbox.x1 || p.y < self.bbox.y0 || p.y > self.bbox.y1 {
            return 0.0;
        }
        let mut s = 0.0;
        for part in &self.parts {
            if point_in_polygon(&part.vertices, p) {
                s += part.sign;
            }
        }
        s.clamp(0.0, 1.0)
    }
}

/// Grid buckets over the field: which paints can touch a footprint.
#[derive(Clone, Debug)]
pub struct SpatialIndex {
    x0: f64,
    y0: f64,
    cell_m: f64,
    nx: usize,
    ny: usize,
    cells: Vec<Vec<u16>>,
}

impl SpatialIndex {
    pub fn build(paints: &[Paint], extent: &FieldExtent, cell_m: f64) -> SpatialIndex {
        let margin = 1.0;
        let x0 = extent.x_min_m - margin;
        let y0 = extent.y_min_m - margin;
        let nx = ((extent.x_max_m + margin - x0) / cell_m).ceil().max(1.0) as usize;
        let ny = ((extent.y_max_m + margin - y0) / cell_m).ceil().max(1.0) as usize;
        let mut cells = vec![Vec::new(); nx * ny];
        for (k, p) in paints.iter().enumerate() {
            if p.bbox.is_empty() {
                continue;
            }
            let Ok(k16) = u16::try_from(k) else {
                continue;
            };
            let (i0, j0, i1, j1) = Self::cell_range(x0, y0, cell_m, nx, ny, &p.bbox);
            for j in j0..=j1 {
                for i in i0..=i1 {
                    cells[j * nx + i].push(k16);
                }
            }
        }
        SpatialIndex {
            x0,
            y0,
            cell_m,
            nx,
            ny,
            cells,
        }
    }

    fn cell_range(
        x0: f64,
        y0: f64,
        cell_m: f64,
        nx: usize,
        ny: usize,
        b: &Bbox,
    ) -> (usize, usize, usize, usize) {
        let clamp = |v: f64, n: usize| -> usize {
            if v.is_nan() {
                0
            } else {
                v.floor().clamp(0.0, (n - 1) as f64) as usize
            }
        };
        (
            clamp((b.x0 - x0) / cell_m, nx),
            clamp((b.y0 - y0) / cell_m, ny),
            clamp((b.x1 - x0) / cell_m, nx),
            clamp((b.y1 - y0) / cell_m, ny),
        )
    }

    /// Whether `b` lies entirely outside the indexed area.
    fn outside(&self, b: &Bbox) -> bool {
        b.x1 < self.x0
            || b.y1 < self.y0
            || b.x0 > self.x0 + self.cell_m * self.nx as f64
            || b.y0 > self.y0 + self.cell_m * self.ny as f64
    }

    /// Paint indices whose bucket meets `b`, deduplicated, ascending.
    pub fn candidates(&self, b: &Bbox, out: &mut Vec<u16>) {
        out.clear();
        if b.is_empty() || self.outside(b) {
            return;
        }
        let (i0, j0, i1, j1) = Self::cell_range(self.x0, self.y0, self.cell_m, self.nx, self.ny, b);
        for j in j0..=j1 {
            for i in i0..=i1 {
                out.extend_from_slice(&self.cells[j * self.nx + i]);
            }
        }
        if (i1 > i0) || (j1 > j0) {
            out.sort_unstable();
            out.dedup();
        }
    }
}

/// Field dimensions derived from the markings (generic: the full-width
/// transverse lines and their extent), used to place the camera and the
/// crown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FieldDims {
    /// Half the distance between the outermost transverse lines (or half
    /// the extent).
    pub half_length_m: f64,
    /// Half the span of the transverse lines (or half the extent).
    pub half_width_m: f64,
}

/// A full-width transverse `Line` marking: constant `x`, spanning the
/// field's width.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Transverse {
    pub x: f64,
    pub width_m: f64,
    pub y0: f64,
    pub y1: f64,
}

/// The full-width transverse `Line` stripes (at least 0.9 of the longest).
pub fn transverse_lines(field: &FieldModel) -> Vec<Transverse> {
    let mut all = Vec::new();
    for m in &field.markings {
        if m.class != MarkingClass::Line {
            continue;
        }
        if let MarkingGeometry::Stripe { a, b, width_m } = &m.geometry
            && (a.x - b.x).abs() < 1e-9
        {
            all.push(Transverse {
                x: a.x,
                width_m: *width_m,
                y0: a.y.min(b.y),
                y1: a.y.max(b.y),
            });
        }
    }
    let longest = all.iter().map(|t| t.y1 - t.y0).fold(0.0, f64::max);
    all.retain(|t| t.y1 - t.y0 >= 0.9 * longest);
    all
}

pub fn field_dims(field: &FieldModel) -> FieldDims {
    let t = transverse_lines(field);
    let e = &field.extent;
    if t.len() >= 2 {
        let xmax = t.iter().map(|l| l.x.abs()).fold(0.0, f64::max);
        let y0 = t.iter().map(|l| l.y0).fold(f64::INFINITY, f64::min);
        let y1 = t.iter().map(|l| l.y1).fold(f64::NEG_INFINITY, f64::max);
        FieldDims {
            half_length_m: xmax,
            half_width_m: 0.5 * (y1 - y0),
        }
    } else {
        FieldDims {
            half_length_m: 0.5 * (e.x_max_m - e.x_min_m),
            half_width_m: 0.5 * (e.y_max_m - e.y_min_m),
        }
    }
}

/// The rectangle corners of a stripe from its centre segment and width.
pub fn stripe_polygon(a: SurfacePoint, b: SurfacePoint, width_m: f64) -> Vec<Xy> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    let len = dx.hypot(dy);
    let (nx, ny) = if len > 0.0 {
        (-dy / len * 0.5 * width_m, dx / len * 0.5 * width_m)
    } else {
        (0.0, 0.5 * width_m)
    };
    vec![
        Xy::new(a.x - nx, a.y - ny),
        Xy::new(b.x - nx, b.y - ny),
        Xy::new(b.x + nx, b.y + ny),
        Xy::new(a.x + nx, a.y + ny),
    ]
}

/// If `v` is an axis-aligned rectangle, its box.
fn axis_rect(v: &[Xy]) -> Option<Bbox> {
    if v.len() != 4 {
        return None;
    }
    let b = Bbox::of(v);
    let on_corner = |p: &Xy| (p.x == b.x0 || p.x == b.x1) && (p.y == b.y0 || p.y == b.y1);
    let distinct_x = v.iter().filter(|p| p.x == b.x0).count() == 2;
    let distinct_y = v.iter().filter(|p| p.y == b.y0).count() == 2;
    (v.iter().all(on_corner) && distinct_x && distinct_y && b.width() > 0.0 && b.height() > 0.0)
        .then_some(b)
}

fn rect_polygon(b: &Bbox) -> Vec<Xy> {
    vec![
        Xy::new(b.x0, b.y0),
        Xy::new(b.x1, b.y0),
        Xy::new(b.x1, b.y1),
        Xy::new(b.x0, b.y1),
    ]
}

/// The number of annular-sector pieces an arc band is painted as: the
/// smallest count whose outer-edge sagitta is at most
/// [`ARC_PAINT_SAGITTA_M`].
pub fn arc_piece_count(band: &ArcBand) -> usize {
    let r = band.outer_radius_m();
    // Sagitta of a chord over angle t: r (1 - cos(t / 2)); solve for t.
    let max_step = 2.0 * (1.0 - ARC_PAINT_SAGITTA_M / r).clamp(-1.0, 1.0).acos();
    if max_step.is_nan() || max_step <= 0.0 {
        return 1;
    }
    let n = (band.sweep_rad / max_step).ceil();
    if n.is_finite() && n >= 1.0 {
        n as usize
    } else {
        1
    }
}

/// The paint pieces of an arc band: one convex quad per angular step,
/// vertices outer `θk`, outer `θk+1`, inner `θk+1`, inner `θk`
/// (counter-clockwise), every vertex exactly on its circle. A full ring's
/// last piece closes on the first piece's vertices, so the ring is exactly
/// closed.
pub fn arc_pieces(band: &ArcBand) -> Vec<Vec<Xy>> {
    let n = arc_piece_count(band);
    let at = |k: usize, side: ArcSide| {
        let theta = band.start_rad + band.sweep_rad * k as f64 / n as f64;
        Xy::from_surface(band.edge_point(theta, side))
    };
    let mut outer: Vec<Xy> = (0..=n).map(|k| at(k, ArcSide::Outer)).collect();
    let mut inner: Vec<Xy> = (0..=n).map(|k| at(k, ArcSide::Inner)).collect();
    if band.is_full() {
        outer[n] = outer[0];
        inner[n] = inner[0];
    }
    (0..n)
        .map(|k| vec![outer[k], outer[k + 1], inner[k + 1], inner[k]])
        .collect()
}

/// A regular polygon approximating a disc (48 sides).
pub fn disc_polygon(centre: Xy, radius_m: f64) -> Vec<Xy> {
    const SIDES: usize = 48;
    (0..SIDES)
        .map(|k| {
            let t = std::f64::consts::TAU * k as f64 / SIDES as f64;
            Xy::new(centre.x + radius_m * t.cos(), centre.y + radius_m * t.sin())
        })
        .collect()
}

/// The end-zone fills of D6: between the outermost and second-outermost
/// full-width transverse lines on each side (none when a side lacks the
/// pair). Each is `(x range, y range)`.
pub fn end_zone_rects(field: &FieldModel) -> Vec<Bbox> {
    let lines = transverse_lines(field);
    let mut out = Vec::new();
    for side in [1.0, -1.0] {
        let mut on_side: Vec<&Transverse> = lines.iter().filter(|t| t.x * side > 0.0).collect();
        on_side.sort_by(|a, b| b.x.abs().total_cmp(&a.x.abs()));
        // Distinct positions (a goal line and a nearby stripe at the same x
        // are one position).
        on_side.dedup_by(|a, b| (a.x - b.x).abs() < 1e-6);
        let (Some(outer), Some(inner)) = (on_side.first(), on_side.get(1)) else {
            continue;
        };
        let near_outer = outer.x.abs() - 0.5 * outer.width_m;
        let near_inner = inner.x.abs() - 0.5 * inner.width_m;
        if near_outer <= near_inner {
            continue;
        }
        let (x0, x1) = if side > 0.0 {
            (near_inner, near_outer)
        } else {
            (-near_outer, -near_inner)
        };
        out.push(Bbox {
            x0,
            y0: inner.y0,
            x1,
            y1: inner.y1,
        });
    }
    out
}

/// Every paint of the scene: the field model's markings (white paint,
/// glyph boxes as outline frames) followed by the dressing regions. With a
/// court (card M2-11, D-038) the markings carry the court's line colours and
/// the court's fills (three-point areas, lanes, centre disc) come before the
/// logos.
pub fn build_paints(
    field: &FieldModel,
    dressing: &DressingSpec,
    court: Option<&CourtSpec>,
) -> Vec<Paint> {
    let white = [1.0, 1.0, 1.0];
    let frame = court.and_then(|_| court::court_frame(field));
    let mut out = Vec::with_capacity(field.markings.len() + 8);
    // Card MB-01: the generator paints the ground only (planes are card
    // MB-03a's); a plane marking is skipped, never painted as ground. The
    // paint index stays the marking's index.
    for (k, m) in field
        .markings
        .iter()
        .enumerate()
        .filter(|(_, m)| m.surface.is_ground())
    {
        let parts = match &m.geometry {
            MarkingGeometry::Stripe { a, b, width_m } => {
                vec![PaintPart::new(stripe_polygon(*a, *b, *width_m), 1.0)]
            }
            // An arc band is a fan of annular-sector quads (card M2-08); the
            // same clipping and area accounting as a stripe serves it. A
            // band the sport loader would have refused paints nothing.
            MarkingGeometry::Arc { .. } => match m.geometry.arc_band() {
                Some(Ok(band)) => arc_pieces(&band)
                    .into_iter()
                    .map(|v| PaintPart::new(v, 1.0))
                    .collect(),
                _ => Vec::new(),
            },
            MarkingGeometry::Polygon { vertices } => {
                let v: Vec<Xy> = vertices.iter().map(|p| Xy::from_surface(*p)).collect();
                match (m.class, axis_rect(&v)) {
                    (MarkingClass::Glyph, Some(b)) => {
                        // A numeral box becomes a generic outline frame (D6).
                        let stroke = dressing.numeral_stroke_fraction * b.width().min(b.height());
                        let inner = Bbox {
                            x0: b.x0 + stroke,
                            y0: b.y0 + stroke,
                            x1: b.x1 - stroke,
                            y1: b.y1 - stroke,
                        };
                        if inner.width() > 0.0 && inner.height() > 0.0 {
                            vec![
                                PaintPart::new(rect_polygon(&b), 1.0),
                                PaintPart::new(rect_polygon(&inner), -1.0),
                            ]
                        } else {
                            vec![PaintPart::new(v, 1.0)]
                        }
                    }
                    _ => vec![PaintPart::new(v, 1.0)],
                }
            }
        };
        let rgb = court.map_or(white, |c| court::line_rgb(&c.paint, m, frame));
        out.push(Paint::new(
            m.id.clone(),
            PaintSource::Marking(k),
            PaintLayer::White,
            rgb,
            parts,
        ));
    }
    if let Some(c) = court {
        let regions = court::court_regions(field);
        if let Some(rgb) = c.paint.three_point_rgb {
            for (k, poly) in regions.three_point.into_iter().enumerate() {
                out.push(Paint::new(
                    format!("dressing/three_point_area#{k}"),
                    PaintSource::Dressing,
                    PaintLayer::Fill,
                    rgb,
                    vec![PaintPart::new(poly, 1.0)],
                ));
            }
        }
        for (k, poly) in regions.lanes.into_iter().enumerate() {
            out.push(Paint::new(
                format!("dressing/lane#{k}"),
                PaintSource::Dressing,
                PaintLayer::Fill,
                c.paint.lane_rgb,
                vec![PaintPart::new(poly, 1.0)],
            ));
        }
        if let Some((centre, radius_m)) = regions.centre_disc {
            out.push(Paint::new(
                "dressing/centre_disc#0".to_owned(),
                PaintSource::Dressing,
                PaintLayer::Fill,
                c.paint.centre_rgb,
                vec![PaintPart::new(
                    court::centre_disc_polygon(centre, radius_m),
                    1.0,
                )],
            ));
        }
    }
    if dressing.end_zones {
        for (k, r) in end_zone_rects(field).iter().enumerate() {
            out.push(Paint::new(
                format!("dressing/end_zone#{k}"),
                PaintSource::Dressing,
                PaintLayer::Fill,
                dressing.end_zone_rgb,
                vec![PaintPart::new(rect_polygon(r), 1.0)],
            ));
        }
    }
    let mut images = 0u16;
    for (k, logo) in dressing.logos.iter().enumerate() {
        let mut image = None;
        let parts = match logo.shape {
            LogoShape::Ring { outer_m, inner_m } => vec![
                PaintPart::new(disc_polygon(logo.centre, outer_m), 1.0),
                PaintPart::new(disc_polygon(logo.centre, inner_m), -1.0),
            ],
            LogoShape::Diamond { half_x_m, half_y_m } => {
                let c = logo.centre;
                vec![PaintPart::new(
                    vec![
                        Xy::new(c.x + half_x_m, c.y),
                        Xy::new(c.x, c.y + half_y_m),
                        Xy::new(c.x - half_x_m, c.y),
                        Xy::new(c.x, c.y - half_y_m),
                    ],
                    1.0,
                )]
            }
            LogoShape::Image {
                half_x_m, half_y_m, ..
            } => {
                // The image's rectangle; the k-th image logo samples the
                // k-th test image of the scene (card M2-14).
                let c = logo.centre;
                image = Some(images);
                images += 1;
                vec![PaintPart::new(
                    rect_polygon(&Bbox {
                        x0: c.x - half_x_m,
                        y0: c.y - half_y_m,
                        x1: c.x + half_x_m,
                        y1: c.y + half_y_m,
                    }),
                    1.0,
                )]
            }
        };
        let mut paint = Paint::new(
            format!("dressing/logo#{k}"),
            PaintSource::Dressing,
            PaintLayer::Logo,
            logo.rgb,
            parts,
        );
        paint.image = image;
        out.push(paint);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sq(x0: f64, y0: f64, x1: f64, y1: f64) -> Vec<Xy> {
        rect_polygon(&Bbox { x0, y0, x1, y1 })
    }

    fn quad(c: [(f64, f64); 4]) -> Quad {
        Quad::new(c.map(|(x, y)| Xy::new(x, y))).unwrap()
    }

    #[test]
    fn clipping_matches_known_areas() {
        let mut cl = Clipper::default();
        // Unit quad, counter-clockwise and clockwise.
        let q = quad([(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]);
        let qc = quad([(0.0, 0.0), (0.0, 1.0), (1.0, 1.0), (1.0, 0.0)]);
        assert_eq!(q.orient, 1.0);
        assert_eq!(qc.orient, -1.0);
        // Half-overlapping rectangle.
        let r = sq(0.5, -1.0, 2.0, 2.0);
        assert!((cl.clip_area(&r, &q) - 0.5).abs() < 1e-15);
        assert!((cl.clip_area(&r, &qc) - 0.5).abs() < 1e-15);
        // Disjoint, containing, contained.
        assert_eq!(cl.clip_area(&sq(2.0, 2.0, 3.0, 3.0), &q), 0.0);
        assert!((cl.clip_area(&sq(-1.0, -1.0, 2.0, 2.0), &q) - 1.0).abs() < 1e-15);
        assert!((cl.clip_area(&sq(0.25, 0.25, 0.75, 0.75), &q) - 0.25).abs() < 1e-15);
        // A triangle cut by the quad: triangle (0,0),(2,0),(0,2) has area 2;
        // inside the unit square: 1 - 0 = the square minus the corner
        // triangle (1,1),(2,0)... = 1 - 0.5 = 0.5? No: the square's part
        // above x + y = 2 is empty, so the whole unit square minus nothing:
        // x + y <= 2 holds everywhere in [0,1]^2 -> area 1.
        let tri = vec![Xy::new(0.0, 0.0), Xy::new(2.0, 0.0), Xy::new(0.0, 2.0)];
        assert!((cl.clip_area(&tri, &q) - 1.0).abs() < 1e-15);
        let tri2 = vec![Xy::new(0.0, 0.0), Xy::new(1.0, 0.0), Xy::new(0.0, 1.0)];
        assert!((cl.clip_area(&tri2, &q) - 0.5).abs() < 1e-15);
        // A non-convex (L-shaped) subject: area inside the quad is exact.
        let l = vec![
            Xy::new(0.0, 0.0),
            Xy::new(2.0, 0.0),
            Xy::new(2.0, 0.5),
            Xy::new(0.5, 0.5),
            Xy::new(0.5, 2.0),
            Xy::new(0.0, 2.0),
        ];
        assert!((cl.clip_area(&l, &q) - 0.75).abs() < 1e-15);
        // Clockwise subject gives the same area.
        let mut lc = l.clone();
        lc.reverse();
        assert!((cl.clip_area(&lc, &q) - 0.75).abs() < 1e-15);
        // A sheared, non-axis-aligned quad.
        let s = quad([(0.0, 0.0), (1.0, 0.2), (1.1, 1.2), (0.1, 1.0)]);
        assert!((s.area - 0.98).abs() < 1e-12, "{}", s.area);
        let whole = cl.clip_area(&sq(-5.0, -5.0, 5.0, 5.0), &s);
        assert!((whole - s.area).abs() < 1e-12);
    }

    #[test]
    fn degenerate_and_concave_quads_are_rejected() {
        assert!(Quad::new([Xy::new(0.0, 0.0); 4]).is_none());
        assert!(
            Quad::new([
                Xy::new(0.0, 0.0),
                Xy::new(1.0, 0.0),
                Xy::new(2.0, 0.0),
                Xy::new(3.0, 0.0)
            ])
            .is_none()
        );
        // Concave (a dent).
        assert!(
            Quad::new([
                Xy::new(0.0, 0.0),
                Xy::new(1.0, 0.0),
                Xy::new(0.2, 0.2),
                Xy::new(0.0, 1.0)
            ])
            .is_none()
        );
        assert!(
            Quad::new([
                Xy::new(f64::NAN, 0.0),
                Xy::new(1.0, 0.0),
                Xy::new(1.0, 1.0),
                Xy::new(0.0, 1.0)
            ])
            .is_none()
        );
        let q = quad([(0.0, 0.0), (3.0, 0.0), (3.0, 1.0), (0.0, 1.0)]);
        assert_eq!(q.max_edge, 3.0);
    }

    #[test]
    fn signed_paint_parts_make_rings_and_frames() {
        let mut cl = Clipper::default();
        let ring = Paint::new(
            "ring".into(),
            PaintSource::Dressing,
            PaintLayer::Logo,
            [1.0; 3],
            vec![
                PaintPart::new(sq(0.0, 0.0, 4.0, 4.0), 1.0),
                PaintPart::new(sq(1.0, 1.0, 3.0, 3.0), -1.0),
            ],
        );
        let q = quad([(0.0, 0.0), (4.0, 0.0), (4.0, 4.0), (0.0, 4.0)]);
        // 16 - 4 = 12 of 16.
        assert!((ring.coverage(&mut cl, &q) - 0.75).abs() < 1e-15);
        let inner = quad([(1.5, 1.5), (2.5, 1.5), (2.5, 2.5), (1.5, 2.5)]);
        assert_eq!(ring.coverage(&mut cl, &inner), 0.0);
        assert_eq!(ring.contains(Xy::new(2.0, 2.0)), 0.0);
        assert_eq!(ring.contains(Xy::new(0.5, 2.0)), 1.0);
        assert_eq!(ring.contains(Xy::new(9.0, 2.0)), 0.0);
    }

    #[test]
    fn spatial_index_finds_only_nearby_paints() {
        let paints: Vec<Paint> = (0..5)
            .map(|k| {
                let x = k as f64 * 10.0;
                Paint::new(
                    format!("p{k}"),
                    PaintSource::Dressing,
                    PaintLayer::White,
                    [1.0; 3],
                    vec![PaintPart::new(sq(x, 0.0, x + 1.0, 1.0), 1.0)],
                )
            })
            .collect();
        let extent = FieldExtent {
            x_min_m: -5.0,
            x_max_m: 50.0,
            y_min_m: -5.0,
            y_max_m: 5.0,
        };
        let idx = SpatialIndex::build(&paints, &extent, 1.0);
        let mut out = Vec::new();
        idx.candidates(
            &Bbox {
                x0: 9.5,
                y0: 0.2,
                x1: 10.5,
                y1: 0.4,
            },
            &mut out,
        );
        assert_eq!(out, vec![1]);
        idx.candidates(
            &Bbox {
                x0: -4.0,
                y0: 0.0,
                x1: 21.0,
                y1: 0.5,
            },
            &mut out,
        );
        assert_eq!(out, vec![0, 1, 2]);
        idx.candidates(
            &Bbox {
                x0: 100.0,
                y0: 0.0,
                x1: 101.0,
                y1: 0.5,
            },
            &mut out,
        );
        assert!(out.is_empty());
        idx.candidates(
            &Bbox {
                x0: 3.0,
                y0: 3.0,
                x1: 4.0,
                y1: 4.0,
            },
            &mut out,
        );
        assert!(out.is_empty());
    }

    #[test]
    fn stripe_and_disc_polygons_have_the_right_area() {
        let s = stripe_polygon(
            SurfacePoint::new(0.0, -2.0),
            SurfacePoint::new(0.0, 2.0),
            0.1,
        );
        assert!((signed_area(&s).abs() - 0.4).abs() < 1e-12);
        let d = disc_polygon(Xy::new(1.0, 1.0), 2.0);
        let a = signed_area(&d).abs();
        // A 48-gon's area is 0.9971 of the disc's.
        assert!(
            (a / (std::f64::consts::PI * 4.0) - 0.99714).abs() < 1e-4,
            "{a}"
        );
        assert!(signed_area(&d) > 0.0);
    }

    /// The area of an arc paint against the analytic annular sector. A fan
    /// of `n` quads over a sweep `s` has area `(n/2) sin(s/n) (ro² − ri²)`,
    /// so its relative deficit is `1 − sin(t)/t ≈ t²/6 = 4 S / (3 ro)` for
    /// the sagitta `S` of [`ARC_PAINT_SAGITTA_M`]: 4.4e-6 on the toy ring
    /// (ro 3.025 m), under 1e-6 from ro 13.4 m. Every vertex lies on its
    /// circle and every piece is a counter-clockwise convex quad.
    fn check_arc_paint(band: &ArcBand, tol_rel: f64) {
        let pieces = arc_pieces(band);
        assert_eq!(pieces.len(), arc_piece_count(band));
        let (ro, ri) = (band.outer_radius_m(), band.inner_radius_m());
        let want = 0.5 * band.sweep_rad * (ro * ro - ri * ri);
        let mut area = 0.0;
        for p in &pieces {
            let a = signed_area(p);
            assert!(a > 0.0, "piece is not counter-clockwise: {p:?}");
            assert!(Quad::new([p[0], p[1], p[2], p[3]]).is_some(), "{p:?}");
            area += a;
            for (k, v) in p.iter().enumerate() {
                let r = (v.x - band.centre.x).hypot(v.y - band.centre.y);
                let on = if k < 2 { ro } else { ri };
                assert!(
                    (r - on).abs() <= 1e-12 * on,
                    "vertex {k} off its circle by {}",
                    r - on
                );
            }
        }
        let rel = (area - want) / want;
        let bound = 4.0 * ARC_PAINT_SAGITTA_M / (3.0 * ro);
        assert!(
            rel <= 0.0 && -rel <= bound * 1.01 + 1e-12,
            "area {area} vs {want}: relative {rel:e}, bound {bound:e}"
        );
        assert!(-rel <= tol_rel, "relative {rel:e} exceeds {tol_rel:e}");
        // The outer chord's sagitta is within the constant.
        let (a, b) = (pieces[0][0], pieces[0][1]);
        let mid = Xy::new(0.5 * (a.x + b.x), 0.5 * (a.y + b.y));
        let sag = ro - (mid.x - band.centre.x).hypot(mid.y - band.centre.y);
        assert!(sag <= ARC_PAINT_SAGITTA_M * (1.0 + 1e-9), "{sag}");
        // Adjacent pieces share their radial edge exactly.
        for w in pieces.windows(2) {
            assert_eq!(w[0][1], w[1][0]);
            assert_eq!(w[0][2], w[1][3]);
        }
    }

    #[test]
    fn arc_paint_area_of_the_toy_rings() {
        use std::f64::consts::{FRAC_PI_2, PI, TAU};
        // The toy sport's full centre ring and end half circle.
        let ring = ArcBand::new(SurfacePoint::new(0.0, 0.0), 3.0, 0.0, TAU, 0.05).unwrap();
        check_arc_paint(&ring, 1e-5);
        let pieces = arc_pieces(&ring);
        // Exactly closed: the last piece ends on the first piece's vertices.
        let (first, last) = (&pieces[0], &pieces[pieces.len() - 1]);
        assert_eq!(last[1], first[0]);
        assert_eq!(last[2], first[3]);
        let half = ArcBand::new(SurfacePoint::new(-20.0, 0.0), 2.5, -FRAC_PI_2, PI, 0.05).unwrap();
        check_arc_paint(&half, 1e-5);
        let pieces = arc_pieces(&half);
        let end = &pieces[pieces.len() - 1];
        assert!((end[1].x - (-20.0)).abs() < 1e-12 && (end[1].y - 2.525).abs() < 1e-12);
        // A large ring meets the 1e-6 relative figure outright.
        let big = ArcBand::new(SurfacePoint::new(1.0, -2.0), 20.0, 0.3, TAU, 0.1).unwrap();
        check_arc_paint(&big, 1e-6);
        // A quarter arc of a sport-sized circle.
        let quarter = ArcBand::new(SurfacePoint::new(5.0, 5.0), 1.8, 1.0, FRAC_PI_2, 0.05).unwrap();
        check_arc_paint(&quarter, 1e-5);
    }

    #[test]
    fn arc_paint_coverage_is_one_inside_and_zero_in_the_hole() {
        use std::f64::consts::TAU;
        let band = ArcBand::new(SurfacePoint::new(0.0, 0.0), 3.0, 0.0, TAU, 0.2).unwrap();
        let paint = Paint::new(
            "ring".into(),
            PaintSource::Marking(0),
            PaintLayer::White,
            [1.0; 3],
            arc_pieces(&band)
                .into_iter()
                .map(|v| PaintPart::new(v, 1.0))
                .collect(),
        );
        let mut cl = Clipper::default();
        // A 2 cm pixel well inside the band at angle 1 rad.
        let (c, s) = (1.0_f64.cos(), 1.0_f64.sin());
        let q = |cx: f64, cy: f64| {
            quad([
                (cx - 0.01, cy - 0.01),
                (cx + 0.01, cy - 0.01),
                (cx + 0.01, cy + 0.01),
                (cx - 0.01, cy + 0.01),
            ])
        };
        let inside = paint.coverage(&mut cl, &q(3.0 * c, 3.0 * s));
        assert!((inside - 1.0).abs() < 1e-9, "{inside}");
        assert_eq!(paint.coverage(&mut cl, &q(2.0 * c, 2.0 * s)), 0.0);
        assert_eq!(paint.coverage(&mut cl, &q(0.0, 0.0)), 0.0);
        // Straddling the outer edge: about half.
        let half = paint.coverage(&mut cl, &q(3.1 * c, 3.1 * s));
        assert!((half - 0.5).abs() < 0.02, "{half}");
        assert_eq!(paint.contains(Xy::new(3.0 * c, 3.0 * s)), 1.0);
        assert_eq!(paint.contains(Xy::new(2.0, 0.0)), 0.0);
    }

    #[test]
    fn axis_rect_detection() {
        assert!(axis_rect(&sq(0.0, 0.0, 1.0, 2.0)).is_some());
        let mut r = sq(0.0, 0.0, 1.0, 2.0);
        r.reverse();
        assert!(axis_rect(&r).is_some());
        let tri = vec![Xy::new(0.0, 0.0), Xy::new(1.0, 0.0), Xy::new(0.0, 1.0)];
        assert!(axis_rect(&tri).is_none());
        let rot = vec![
            Xy::new(0.0, 0.0),
            Xy::new(1.0, 1.0),
            Xy::new(0.0, 2.0),
            Xy::new(-1.0, 1.0),
        ];
        assert!(axis_rect(&rot).is_none());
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

    /// Card MB-01: the generator paints ground markings (verified or not)
    /// and never a marking on a plane.
    #[test]
    fn plane_markings_are_not_painted_on_the_ground() {
        let dressing = crate::synth::shot::DressingSpec {
            end_zones: false,
            end_zone_rgb: [0.0; 3],
            logos: Vec::new(),
            numeral_stroke_fraction: 0.1,
        };
        let field = mb01_field();
        let paints = build_paints(&field, &dressing, None);
        let mut ground_only = field.clone();
        ground_only.markings.pop();
        assert_eq!(paints, build_paints(&ground_only, &dressing, None));
        assert!(!paints.is_empty());
    }
}
