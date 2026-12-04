//! The basketball court file (`data/sports/basketball.toml`, card M2-10)
//! against the values of docs/RESEARCH.md §7.2, computed here from inches
//! and feet independently of the TOML constants: every preset's values,
//! the computed three-point junctions, the NFHS semicircle and length
//! range, the logo regions clear of every line, and the citations.
//!
//! Declared from `sport/mod.rs` with `#[path]` so the tests run under
//! `sport::basketball::` (the docs/PLAN.md M2-10 Prove filter) while the file
//! lives under `tests/`, which `lint-sport` skips.

use super::tests::{FT, IN, assert_close, close};
use super::*;
use crate::field::{MarkingClass, MarkingGeometry};
use crate::geometry::SurfacePoint;
use std::collections::BTreeSet;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

const BASKETBALL: &str = include_str!("../../../../../data/sports/basketball.toml");

fn load(preset: &str, overrides: &[(&str, &str)]) -> SportDefinition {
    let mut options = LoadOptions::preset(preset);
    for (k, v) in overrides {
        options = options.with_override(k, v);
    }
    match SportDefinition::from_toml_str_with("basketball.toml", BASKETBALL, &options) {
        Ok(d) => d,
        Err(e) => panic!("basketball.toml --preset {preset} {overrides:?} failed to load:\n{e}"),
    }
}

fn load_errors(preset: Option<&str>, overrides: &[(&str, &str)]) -> Vec<String> {
    let options = LoadOptions {
        preset: preset.map(str::to_owned),
        overrides: overrides
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    };
    match SportDefinition::from_toml_str_with("basketball.toml", BASKETBALL, &options) {
        Ok(_) => panic!("basketball.toml {preset:?} {overrides:?} loaded; expected errors"),
        Err(e) => e.errors.iter().map(ToString::to_string).collect(),
    }
}

fn marking<'a>(d: &'a SportDefinition, id: &str) -> &'a Marking {
    d.markings()
        .iter()
        .find(|m| m.id == id)
        .unwrap_or_else(|| panic!("no marking '{id}' ({})", d.preset().unwrap_or("-")))
}

fn ids(d: &SportDefinition) -> BTreeSet<String> {
    d.markings().iter().map(|m| m.id.clone()).collect()
}

fn stripe(m: &Marking) -> (SurfacePoint, SurfacePoint, f64) {
    match &m.geometry {
        MarkingGeometry::Stripe { a, b, width_m } => (*a, *b, *width_m),
        other => panic!("{} is not a stripe: {other:?}", m.id),
    }
}

/// (centre, radius, start, sweep, width) of an arc marking.
fn arc(m: &Marking) -> (SurfacePoint, f64, f64, f64, f64) {
    match &m.geometry {
        MarkingGeometry::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => (*centre, *radius_m, *start_rad, *sweep_rad, *width_m),
        other => panic!("{} is not an arc: {other:?}", m.id),
    }
}

fn polygon(m: &Marking) -> &[SurfacePoint] {
    match &m.geometry {
        MarkingGeometry::Polygon { vertices } => vertices,
        other => panic!("{} is not a polygon: {other:?}", m.id),
    }
}

/// Bounding box (x_min, x_max, y_min, y_max) of some points.
fn bbox(pts: &[SurfacePoint]) -> (f64, f64, f64, f64) {
    let xs = pts.iter().map(|p| p.x);
    let ys = pts.iter().map(|p| p.y);
    (
        xs.clone().fold(f64::INFINITY, f64::min),
        xs.fold(f64::NEG_INFINITY, f64::max),
        ys.clone().fold(f64::INFINITY, f64::min),
        ys.fold(f64::NEG_INFINITY, f64::max),
    )
}

fn constant(d: &SportDefinition, name: &str) -> f64 {
    let c = d
        .constants()
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no constant '{name}'"));
    match c.value {
        Value::Length(v) | Value::Number(v) => v,
        ref other => panic!("constant {name} is {other:?}, not numeric"),
    }
}

fn parameter(d: &SportDefinition, name: &str) -> f64 {
    let p = d
        .parameters()
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no parameter '{name}'"));
    match p.value {
        Value::Length(v) | Value::Number(v) => v,
        ref other => panic!("parameter {name} is {other:?}, not numeric"),
    }
}

fn constant_info<'a>(d: &'a SportDefinition, name: &str) -> &'a ConstantInfo {
    d.constants()
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no constant '{name}'"))
}

/// A vertical stripe (constant x) with the given x, y range and width.
#[track_caller]
fn assert_vertical(m: &Marking, x: f64, y_lo: f64, y_hi: f64, width: f64) {
    let (a, b, w) = stripe(m);
    assert_close(a.x, x, &format!("{} a.x", m.id));
    assert_close(b.x, x, &format!("{} b.x", m.id));
    assert_close(a.y.min(b.y), y_lo, &format!("{} y low", m.id));
    assert_close(a.y.max(b.y), y_hi, &format!("{} y high", m.id));
    assert_close(w, width, &format!("{} width", m.id));
}

/// A horizontal stripe (constant y).
#[track_caller]
fn assert_horizontal(m: &Marking, y: f64, x_lo: f64, x_hi: f64, width: f64) {
    let (a, b, w) = stripe(m);
    assert_close(a.y, y, &format!("{} a.y", m.id));
    assert_close(b.y, y, &format!("{} b.y", m.id));
    assert_close(a.x.min(b.x), x_lo, &format!("{} x low", m.id));
    assert_close(a.x.max(b.x), x_hi, &format!("{} x high", m.id));
    assert_close(w, width, &format!("{} width", m.id));
}

/// Signs of the two ends (-x, +x) with the family index that produces them.
const ENDS: [(usize, f64); 2] = [(0, -1.0), (1, 1.0)];
const SIDES: [(usize, f64); 2] = [(0, -1.0), (1, 1.0)];

/// The court values of one preset as the tests compute them (inches and
/// feet to metres, docs/RESEARCH.md §7.2).
struct Court {
    half_length: f64,
    half_width: f64,
    lw: f64,
    basket_from_end: f64,
    board_face_from_end: f64,
    lane_half_width: f64,
    free_throw_from_end: f64,
    circle_radius_outside: f64,
    three_point_radius: f64,
    three_point_corner: f64,
    restricted_area: bool,
    restricted_radius_inside: f64,
    mark_length: f64,
    block: bool,
    restraining_line: bool,
}

impl Court {
    fn common(length_ft: f64) -> Court {
        Court {
            half_length: length_ft * FT / 2.0,
            half_width: 25.0 * FT,
            lw: 2.0 * IN,
            basket_from_end: 63.0 * IN,
            board_face_from_end: 48.0 * IN,
            lane_half_width: 6.0 * FT,
            free_throw_from_end: 19.0 * FT,
            circle_radius_outside: 6.0 * FT,
            three_point_radius: 265.75 * IN,
            three_point_corner: 259.875 * IN,
            restricted_area: true,
            restricted_radius_inside: 4.0 * FT,
            mark_length: 8.0 * IN,
            block: true,
            restraining_line: true,
        }
    }

    fn ncaa() -> Court {
        Court::common(94.0)
    }

    fn nfhs(length_ft: f64) -> Court {
        Court {
            three_point_radius: 237.0 * IN,
            three_point_corner: 237.0 * IN,
            restricted_area: false,
            block: false,
            restraining_line: false,
            ..Court::common(length_ft)
        }
    }

    fn nba() -> Court {
        Court {
            lane_half_width: 8.0 * FT,
            three_point_radius: 285.0 * IN,
            three_point_corner: 264.0 * IN,
            mark_length: 6.0 * IN,
            restraining_line: false,
            ..Court::common(94.0)
        }
    }

    fn basket_x(&self) -> f64 {
        self.half_length - self.basket_from_end
    }

    /// Where the outside edges of the straight and the arc meet, from the
    /// inside edge of the end line.
    fn junction_from_end(&self) -> f64 {
        self.basket_from_end
            + (self.three_point_radius.powi(2) - self.three_point_corner.powi(2)).sqrt()
    }

    fn half_angle(&self) -> f64 {
        (self.three_point_corner / self.three_point_radius).asin()
    }

    /// The x of the free-throw line's centre line at the +x end.
    fn free_throw_x(&self) -> f64 {
        self.half_length - self.free_throw_from_end + self.lw / 2.0
    }
}

/// Every marking of the common court that the three presets share, checked
/// against `c`. Preset-specific families are checked by their own tests.
fn check_common(d: &SportDefinition, c: &Court) {
    let lw = c.lw;
    let ext = d.extent();
    assert_close(ext.x_max_m, c.half_length + lw + 6.0 * FT + lw, "extent x");
    assert_close(ext.x_min_m, -ext.x_max_m, "extent x symmetric");
    assert_close(ext.y_max_m, c.half_width + lw + 6.0 * FT, "extent y");
    assert_close(ext.y_min_m, -ext.y_max_m, "extent y symmetric");

    for (i, s) in ENDS {
        assert_horizontal(
            marking(d, &format!("sideline#{i}")),
            s * (c.half_width + lw / 2.0),
            -(c.half_length + lw),
            c.half_length + lw,
            lw,
        );
        assert_vertical(
            marking(d, &format!("end_line#{i}")),
            s * (c.half_length + lw / 2.0),
            -c.half_width,
            c.half_width,
            lw,
        );
        // Free-throw line: far edge 19 ft from the end line, spanning the lane.
        assert_vertical(
            marking(d, &format!("free_throw_line#{i}")),
            s * c.free_throw_x(),
            -c.lane_half_width,
            c.lane_half_width,
            lw,
        );
        for (j, t) in SIDES {
            // Lane lines: outside edges lane_width apart, end line to the
            // free-throw line's far edge.
            let lane_end_x = s * c.half_length;
            let lane_far_x = s * (c.half_length - c.free_throw_from_end);
            assert_horizontal(
                marking(d, &format!("lane_line#{i}.{j}")),
                t * (c.lane_half_width - lw / 2.0),
                lane_end_x.min(lane_far_x),
                lane_end_x.max(lane_far_x),
                lw,
            );
            // Three-point straights: outside edge at the corner offset from
            // the basket centre line, end line to the computed junction.
            let junction_x = c.half_length - c.junction_from_end();
            let m = marking(d, &format!("three_point_straight#{i}.{j}"));
            assert_horizontal(
                m,
                t * (c.three_point_corner - lw / 2.0),
                (s * c.half_length).min(s * junction_x),
                (s * c.half_length).max(s * junction_x),
                lw,
            );
            // Sideline marks: 28 ft from the end line, outside the sideline.
            assert_vertical(
                marking(d, &format!("sideline_mark#{i}.{j}")),
                s * (c.half_length - 28.0 * FT - lw / 2.0),
                (t * (c.half_width + lw)).min(t * (c.half_width + lw + 24.0 * IN)),
                (t * (c.half_width + lw)).max(t * (c.half_width + lw + 24.0 * IN)),
                lw,
            );
        }
        // Three-point arc about the basket centre, opening to the court
        // centre, its outside edge meeting the straights' outside edges.
        let (centre, r, start, sweep, w) = arc(marking(d, &format!("three_point_arc#{i}")));
        assert_close(centre.x, s * c.basket_x(), "three-point arc centre x");
        assert_close(centre.y, 0.0, "three-point arc centre y");
        assert_close(r, c.three_point_radius - lw / 2.0, "three-point arc radius");
        assert_close(w, lw, "three-point arc width");
        assert_close(sweep, 2.0 * c.half_angle(), "three-point arc sweep");
        let expected_start = if i == 0 {
            -c.half_angle()
        } else {
            PI - c.half_angle()
        };
        assert_close(start, expected_start, "three-point arc start");
        for end_angle in [start, start + sweep] {
            let outer = SurfacePoint {
                x: centre.x + c.three_point_radius * end_angle.cos(),
                y: centre.y + c.three_point_radius * end_angle.sin(),
            };
            assert_close(
                outer.x,
                s * (c.half_length - c.junction_from_end()),
                "arc outer edge meets the straight (x)",
            );
            assert_close(
                outer.y.abs(),
                c.three_point_corner,
                "arc outer edge meets the straight (y)",
            );
        }
        // Free-throw circle centred on the free-throw line's centre line.
        let (centre, r, _, _, w) = arc(marking(d, &format!("free_throw_circle#{i}")));
        assert_close(centre.x, s * c.free_throw_x(), "free-throw circle centre x");
        assert_close(centre.y, 0.0, "free-throw circle centre y");
        assert_close(
            r,
            c.circle_radius_outside - lw / 2.0,
            "free-throw circle radius",
        );
        assert_close(w, lw, "free-throw circle width");
    }
    let m = marking(d, "division_line");
    assert_vertical(m, 0.0, -c.half_width, c.half_width, lw);
    let (centre, r, start, sweep, w) = arc(marking(d, "centre_circle"));
    assert_close(centre.x, 0.0, "centre circle x");
    assert_close(centre.y, 0.0, "centre circle y");
    assert_close(
        r,
        c.circle_radius_outside - lw / 2.0,
        "centre circle radius",
    );
    assert_close(start, 0.0, "centre circle start");
    assert_close(sweep, TAU, "centre circle sweep");
    assert_close(w, lw, "centre circle width");

    // Restricted area: 4 ft to the inside edge, straights to the board face.
    let has = ids(d);
    assert_eq!(
        has.contains("restricted_area_arc#0"),
        c.restricted_area,
        "restricted area present"
    );
    if c.restricted_area {
        for (i, s) in ENDS {
            let (centre, r, start, sweep, w) = arc(marking(d, &format!("restricted_area_arc#{i}")));
            assert_close(centre.x, s * c.basket_x(), "restricted arc centre x");
            assert_close(centre.y, 0.0, "restricted arc centre y");
            assert_close(
                r,
                c.restricted_radius_inside + lw / 2.0,
                "restricted arc radius",
            );
            assert_close(sweep, PI, "restricted arc sweep");
            assert_close(
                start,
                if i == 0 { -FRAC_PI_2 } else { FRAC_PI_2 },
                "restricted arc start",
            );
            assert_close(w, lw, "restricted arc width");
            for (j, t) in SIDES {
                let board_x = c.half_length - c.board_face_from_end;
                assert_horizontal(
                    marking(d, &format!("restricted_area_straight#{i}.{j}")),
                    t * (c.restricted_radius_inside + lw / 2.0),
                    (s * c.basket_x()).min(s * board_x),
                    (s * c.basket_x()).max(s * board_x),
                    lw,
                );
                assert_close(
                    board_x - c.basket_x(),
                    15.0 * IN,
                    "restricted straight length (board face to ring centre)",
                );
            }
        }
    } else {
        assert!(!has.iter().any(|id| id.starts_with("restricted_area")));
    }

    // Lane-space marks: block (12 in along the lane) at 7 ft, then marks
    // 2 in wide separated by 36 in spaces, all reaching mark_length out
    // from the lane line's outside edge. Without a block the first mark sits
    // where the block's far edge would be (7 ft 10 in from the end line).
    let block_near = 7.0 * FT;
    let block_far = 8.0 * FT;
    assert_eq!(
        has.contains("lane_space_block#0.0"),
        c.block,
        "block present"
    );
    for (i, s) in ENDS {
        for (j, t) in SIDES {
            let y_lo = (t * c.lane_half_width).min(t * (c.lane_half_width + c.mark_length));
            let y_hi = (t * c.lane_half_width).max(t * (c.lane_half_width + c.mark_length));
            if c.block {
                let bb = bbox(polygon(marking(d, &format!("lane_space_block#{i}.{j}"))));
                let x_near = s * (c.half_length - block_near);
                let x_far = s * (c.half_length - block_far);
                assert_close(bb.0, x_near.min(x_far), "block x min");
                assert_close(bb.1, x_near.max(x_far), "block x max");
                assert_close(bb.2, y_lo, "block y min");
                assert_close(bb.3, y_hi, "block y max");
                assert_close(bb.1 - bb.0, 12.0 * IN, "block 12 in along the lane");
                assert_close(bb.3 - bb.2, c.mark_length, "block depth = mark length");
            }
            // Near edges from the end line: 7 ft 10 in (no block only), then
            // 11 ft 0 in, 14 ft 2 in, 17 ft 4 in.
            let k = 2 * i + j;
            let expected: Vec<f64> = [94.0, 132.0, 170.0, 208.0]
                .iter()
                .map(|inches| inches * IN)
                .collect();
            let mut prev_far = if c.block { Some(block_far) } else { None };
            for (n, near) in expected.iter().enumerate() {
                let id = format!("lane_space_mark#{n}.{k}");
                if n == 0 && c.block {
                    assert!(!has.contains(&id), "{id} is painted beside a block");
                    continue;
                }
                let m = marking(d, &id);
                assert_eq!(m.class, MarkingClass::ShortMark);
                assert_vertical(m, s * (c.half_length - near - IN), y_lo, y_hi, 2.0 * IN);
                if let Some(far) = prev_far {
                    assert_close(near - far, 36.0 * IN, "36 in lane space");
                }
                prev_far = Some(near + 2.0 * IN);
            }
            // The last mark ends 18 in short of the free-throw line's far edge.
            assert_close(
                c.free_throw_from_end - (208.0 + 2.0) * IN,
                18.0 * IN,
                "last lane space",
            );
        }
    }

    // Restraining line 6 ft behind the end line (outside edge to near edge).
    assert_eq!(has.contains("restraining_line#0"), c.restraining_line);
    if c.restraining_line {
        for (i, s) in ENDS {
            assert_vertical(
                marking(d, &format!("restraining_line#{i}")),
                s * (c.half_length + lw + 6.0 * FT + lw / 2.0),
                -(c.half_width + lw),
                c.half_width + lw,
                lw,
            );
        }
    }

    // Every line is 2 in wide; every marking lies inside the extent.
    for m in d.markings() {
        match &m.geometry {
            MarkingGeometry::Stripe { width_m, .. } | MarkingGeometry::Arc { width_m, .. } => {
                assert_close(*width_m, lw, &format!("{} width", m.id));
            }
            MarkingGeometry::Polygon { .. } => {}
        }
        assert_inside_extent(d, m);
    }
    assert_close(d.wrong_limit_m(), 3.0 * IN, "wrong_limit");
    let g = d.gate_thresholds();
    assert_close(g.show_e95_m, 1.0 * IN, "show");
    assert_close(g.fade_e95_m, 1.5 * IN, "fade");
    assert_close(g.cut_e95_m, 2.0 * IN, "cut");
}

/// Samples of an arc marking's centre line, `n` per full turn at least.
fn arc_samples(centre: SurfacePoint, r: f64, start: f64, sweep: f64) -> Vec<SurfacePoint> {
    let n = ((sweep / TAU) * 20_000.0).ceil().max(2.0) as usize;
    (0..=n)
        .map(|k| {
            let a = start + sweep * (k as f64) / (n as f64);
            SurfacePoint {
                x: centre.x + r * a.cos(),
                y: centre.y + r * a.sin(),
            }
        })
        .collect()
}

fn assert_inside_extent(d: &SportDefinition, m: &Marking) {
    let e = d.extent();
    let inside = |p: SurfacePoint, pad: f64| {
        p.x - pad >= e.x_min_m - 1e-9
            && p.x + pad <= e.x_max_m + 1e-9
            && p.y - pad >= e.y_min_m - 1e-9
            && p.y + pad <= e.y_max_m + 1e-9
    };
    match &m.geometry {
        MarkingGeometry::Stripe { a, b, width_m } => {
            // A stripe along x or y: its corners are the ends padded by w/2
            // across; pad both ways (conservative).
            for p in [a, b] {
                assert!(inside(*p, width_m / 2.0), "{} outside the extent", m.id);
            }
        }
        MarkingGeometry::Polygon { vertices } => {
            for p in vertices {
                assert!(inside(*p, 0.0), "{} outside the extent", m.id);
            }
        }
        MarkingGeometry::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => {
            for p in arc_samples(*centre, *radius_m, *start_rad, *sweep_rad) {
                assert!(inside(p, width_m / 2.0), "{} outside the extent", m.id);
            }
        }
    }
}

/// An axis-aligned region (x_min, x_max, y_min, y_max).
#[derive(Clone, Copy, Debug)]
struct Rect {
    x0: f64,
    x1: f64,
    y0: f64,
    y1: f64,
}

impl Rect {
    fn from_constants(d: &SportDefinition, prefix: &str) -> Rect {
        Rect {
            x0: constant(d, &format!("{prefix}_x_min")),
            x1: constant(d, &format!("{prefix}_x_max")),
            y0: constant(d, &format!("{prefix}_y_min")),
            y1: constant(d, &format!("{prefix}_y_max")),
        }
    }

    fn mirror_x(self) -> Rect {
        Rect {
            x0: -self.x1,
            x1: -self.x0,
            ..self
        }
    }

    fn mirror_y(self) -> Rect {
        Rect {
            y0: -self.y1,
            y1: -self.y0,
            ..self
        }
    }

    fn contains(&self, p: SurfacePoint) -> bool {
        p.x >= self.x0 && p.x <= self.x1 && p.y >= self.y0 && p.y <= self.y1
    }

    fn corners(&self) -> [SurfacePoint; 4] {
        [
            SurfacePoint {
                x: self.x0,
                y: self.y0,
            },
            SurfacePoint {
                x: self.x1,
                y: self.y0,
            },
            SurfacePoint {
                x: self.x1,
                y: self.y1,
            },
            SurfacePoint {
                x: self.x0,
                y: self.y1,
            },
        ]
    }

    fn point_distance(&self, p: SurfacePoint) -> f64 {
        let dx = (self.x0 - p.x).max(0.0).max(p.x - self.x1);
        let dy = (self.y0 - p.y).max(0.0).max(p.y - self.y1);
        dx.hypot(dy)
    }
}

fn segment_point_distance(a: SurfacePoint, b: SurfacePoint, p: SurfacePoint) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
    };
    (p.x - (a.x + t * dx)).hypot(p.y - (a.y + t * dy))
}

fn segments_cross(a: SurfacePoint, b: SurfacePoint, c: SurfacePoint, d: SurfacePoint) -> bool {
    let orient = |p: SurfacePoint, q: SurfacePoint, r: SurfacePoint| {
        (q.x - p.x) * (r.y - p.y) - (q.y - p.y) * (r.x - p.x)
    };
    let (o1, o2) = (orient(a, b, c), orient(a, b, d));
    let (o3, o4) = (orient(c, d, a), orient(c, d, b));
    (o1 * o2 < 0.0) && (o3 * o4 < 0.0)
}

/// Distance between a rectangle and a segment (0 when they meet).
fn rect_segment_distance(r: &Rect, a: SurfacePoint, b: SurfacePoint) -> f64 {
    if r.contains(a) || r.contains(b) {
        return 0.0;
    }
    let c = r.corners();
    for k in 0..4 {
        if segments_cross(a, b, c[k], c[(k + 1) % 4]) {
            return 0.0;
        }
    }
    let mut best = r.point_distance(a).min(r.point_distance(b));
    for p in c {
        best = best.min(segment_point_distance(a, b, p));
    }
    best
}

/// Distance between a rectangle and a convex polygon (0 when they meet).
fn rect_polygon_distance(r: &Rect, poly: &[SurfacePoint]) -> f64 {
    let mut best = f64::INFINITY;
    for k in 0..poly.len() {
        let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
        best = best.min(rect_segment_distance(r, a, b));
    }
    // A rectangle wholly inside the polygon has no edge contact: test one
    // corner against the polygon (counter-clockwise winding).
    let c = r.corners()[0];
    let inside = (0..poly.len()).all(|k| {
        let (a, b) = (poly[k], poly[(k + 1) % poly.len()]);
        (b.x - a.x) * (c.y - a.y) - (b.y - a.y) * (c.x - a.x) >= 0.0
    });
    if inside { 0.0 } else { best }
}

/// The corners of a stripe (a rectangle with square ends), counter-clockwise.
fn stripe_corners(a: SurfacePoint, b: SurfacePoint, width: f64) -> [SurfacePoint; 4] {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len = dx.hypot(dy);
    let (nx, ny) = (-dy / len * width / 2.0, dx / len * width / 2.0);
    [
        SurfacePoint {
            x: a.x - nx,
            y: a.y - ny,
        },
        SurfacePoint {
            x: b.x - nx,
            y: b.y - ny,
        },
        SurfacePoint {
            x: b.x + nx,
            y: b.y + ny,
        },
        SurfacePoint {
            x: a.x + nx,
            y: a.y + ny,
        },
    ]
}

/// Smallest distance from the region to the paint of any marking.
fn clearance(d: &SportDefinition, r: &Rect) -> (f64, String) {
    let mut best = (f64::INFINITY, String::new());
    for m in d.markings() {
        let dist = match &m.geometry {
            MarkingGeometry::Stripe { a, b, width_m } => {
                rect_polygon_distance(r, &stripe_corners(*a, *b, *width_m))
            }
            MarkingGeometry::Polygon { vertices } => rect_polygon_distance(r, vertices),
            MarkingGeometry::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            } => {
                arc_samples(*centre, *radius_m, *start_rad, *sweep_rad)
                    .iter()
                    .map(|p| r.point_distance(*p))
                    .fold(f64::INFINITY, f64::min)
                    - width_m / 2.0
            }
        };
        if dist < best.0 {
            best = (dist, m.id.clone());
        }
    }
    best
}

#[test]
fn ncaa_men_is_the_first_use_court() {
    let d = load("ncaa", &[]);
    assert_eq!(d.id(), "basketball");
    assert_eq!(d.preset(), Some("ncaa"));
    let c = Court::ncaa();
    check_common(&d, &c);
    assert_close(parameter(&d, "court_length"), 94.0 * FT, "court length");
    assert_close(parameter(&d, "lane_width_outside"), 12.0 * FT, "lane width");
    // Accept: NCAA 118.57 in from the end line within 0.01 in.
    let junction = constant(&d, "three_point_junction_from_end_line");
    assert!(
        (junction - 118.57 * IN).abs() <= 0.01 * IN,
        "junction {} in",
        junction / IN
    );
    // 40 1/8 in from the inside edge of the sideline to the outside edge of
    // the straight.
    assert_close(
        c.half_width - c.three_point_corner,
        40.125 * IN,
        "straight from the sideline",
    );
    // No NBA-only families, and the free-throw circles are whole.
    let has = ids(&d);
    assert!(!has.contains("centre_circle_inner"));
    assert!(
        !has.iter()
            .any(|id| id.starts_with("free_throw_circle_dash"))
    );
    for i in 0..2 {
        let (_, _, _, sweep, _) = arc(marking(&d, &format!("free_throw_circle#{i}")));
        assert_close(sweep, TAU, "whole free-throw circle");
    }
    assert_eq!(d.markings().len(), 48);
}

#[test]
fn ncaa_women_turn_the_restricted_area_off() {
    let men = load("ncaa", &[]);
    let women = load("ncaa", &[("restricted_area", "false")]);
    let mut expected = ids(&men);
    expected.retain(|id| !id.starts_with("restricted_area"));
    assert_eq!(ids(&women), expected);
    assert_eq!(women.markings().len(), 48 - 6);
    for m in women.markings() {
        assert_eq!(
            m,
            marking(&men, &m.id),
            "{} differs between men and women",
            m.id
        );
    }
    let p = women
        .parameters()
        .iter()
        .find(|p| p.name == "restricted_area")
        .unwrap();
    assert_eq!(p.value, Value::Bool(false));
    assert_eq!(p.set_by, ParameterSource::Override);
    assert_eq!(women.wrong_limit_m(), men.wrong_limit_m());
}

#[test]
fn nfhs_default_84_ft_with_a_semicircle_at_the_63_in_straights() {
    let d = load("nfhs", &[]);
    assert_eq!(d.preset(), Some("nfhs"));
    let c = Court::nfhs(84.0);
    check_common(&d, &c);
    assert_close(parameter(&d, "court_length"), 84.0 * FT, "court length");
    assert_close(
        constant(&d, "three_point_junction_from_end_line"),
        63.0 * IN,
        "junction at the basket",
    );
    for (i, s) in ENDS {
        let (centre, _, start, sweep, _) = arc(marking(&d, &format!("three_point_arc#{i}")));
        assert_close(sweep, PI, "true semicircle");
        assert_close(
            start,
            if i == 0 { -FRAC_PI_2 } else { FRAC_PI_2 },
            "semicircle starts at the basket line",
        );
        assert_close(centre.x, s * (42.0 * FT - 63.0 * IN), "basket centre");
        for j in 0..2 {
            let (a, b, _) = stripe(marking(&d, &format!("three_point_straight#{i}.{j}")));
            assert_close((a.x - b.x).abs(), 63.0 * IN, "straights 63 in long");
        }
    }
    // Four marks a side, the first 7 ft 10 in from the end line, no block.
    let has = ids(&d);
    assert!(!has.iter().any(|id| id.starts_with("lane_space_block")));
    assert_eq!(
        has.iter()
            .filter(|id| id.starts_with("lane_space_mark#"))
            .count(),
        16
    );
    let (a, _, _) = stripe(marking(&d, "lane_space_mark#0.3"));
    assert_close(
        42.0 * FT - a.x - IN,
        94.0 * IN,
        "first mark 7 ft 10 in from the end line",
    );
    assert!(!has.contains("restraining_line#0"));
    assert_eq!(d.markings().len(), 40);
}

#[test]
fn nfhs_court_length_is_a_parameter_from_74_to_94_ft() {
    for length in [74.0, 80.0, 84.0, 90.0, 94.0] {
        let text = format!("{length} ft");
        let d = load("nfhs", &[("court_length", &text)]);
        check_common(&d, &Court::nfhs(length));
        let p = d
            .parameters()
            .iter()
            .find(|p| p.name == "court_length")
            .unwrap();
        assert_eq!(p.value, Value::Length(length * FT));
        assert_eq!(p.set_by, ParameterSource::Override);
        assert_eq!(d.markings().len(), 40, "{length} ft");
    }
    // The Prove line's spelling.
    let d = load("nfhs", &[("court_length", "94ft")]);
    assert_close(constant(&d, "court_half_length_inside"), 47.0 * FT, "94ft");
    let ncaa = load("ncaa", &[]);
    assert_eq!(marking(&d, "end_line#1"), marking(&ncaa, "end_line#1"));
    for (text, word) in [
        ("95 ft", "above the maximum"),
        ("73 ft", "below the minimum"),
    ] {
        let errs = load_errors(Some("nfhs"), &[("court_length", text)]);
        assert_eq!(errs.len(), 1, "{errs:?}");
        assert!(
            errs[0].contains("param.court_length") && errs[0].contains(word),
            "{}",
            errs[0]
        );
    }
}

#[test]
fn nba_is_data_only() {
    let d = load("nba", &[]);
    assert_eq!(d.preset(), Some("nba"));
    let c = Court::nba();
    check_common(&d, &c);
    assert_close(parameter(&d, "lane_width_outside"), 16.0 * FT, "lane width");
    // Accept: NBA junction 170.37 in from the end line within 0.01 in.
    assert!(
        (constant(&d, "three_point_junction_from_end_line") - 170.37 * IN).abs() <= 0.01 * IN,
        "{}",
        constant(&d, "three_point_junction_from_end_line") / IN
    );
    assert_close(
        c.half_width - c.three_point_corner,
        3.0 * FT,
        "straights 3 ft from the sideline",
    );
    // Inner centre circle, 2 ft to the inside edge.
    let (centre, r, _, sweep, w) = arc(marking(&d, "centre_circle_inner"));
    assert_close(centre.x, 0.0, "inner circle x");
    assert_close(centre.y, 0.0, "inner circle y");
    assert_close(r, 2.0 * FT + IN, "inner circle radius");
    assert_close(sweep, TAU, "inner circle sweep");
    assert_close(w, 2.0 * IN, "inner circle width");
    // Free-throw circle: the half away from the basket is solid, the lane
    // half is six dashes of pi/11 with equal gaps (low confidence).
    for (i, _) in ENDS {
        let (_, r, start, sweep, _) = arc(marking(&d, &format!("free_throw_circle#{i}")));
        assert_close(sweep, PI, "solid half");
        assert_close(
            start,
            if i == 0 { -FRAC_PI_2 } else { FRAC_PI_2 },
            "solid half towards the court centre",
        );
        let lane_half_start = if i == 0 { FRAC_PI_2 } else { -FRAC_PI_2 };
        for j in 0..6 {
            let (_, rd, sd, swd, _) = arc(marking(&d, &format!("free_throw_circle_dash#{i}.{j}")));
            assert_close(rd, r, "dash radius");
            assert_close(swd, PI / 11.0, "dash sweep");
            assert_close(
                sd,
                lane_half_start + 2.0 * (j as f64) * PI / 11.0,
                "dash start",
            );
        }
        // First dash begins at the free-throw line, last ends there.
        let (_, _, s_last, sw_last, _) = arc(marking(&d, &format!("free_throw_circle_dash#{i}.5")));
        assert_close(
            s_last + sw_last,
            lane_half_start + PI,
            "last dash ends at the line",
        );
    }
    assert_eq!(d.markings().len(), 59);
}

#[test]
fn presets_in_first_use_order_and_one_is_required() {
    let d = load("ncaa", &[]);
    let names: Vec<&str> = d.presets().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["ncaa", "nfhs", "nba"]);
    assert_eq!(d.parameters().len(), 10);
    for p in d.presets() {
        let set: BTreeSet<&str> = p.values.iter().map(|(n, _)| n.as_str()).collect();
        let declared: BTreeSet<&str> = d.parameters().iter().map(|p| p.name.as_str()).collect();
        assert_eq!(set, declared, "preset {} sets every parameter", p.name);
    }
    let errs = load_errors(None, &[]);
    assert_eq!(errs.len(), 1, "{errs:?}");
    assert!(
        errs[0].contains("ncaa, nfhs, nba"),
        "no-preset error names the choices: {}",
        errs[0]
    );
    let errs = load_errors(Some("fiba"), &[]);
    assert!(errs[0].contains("ncaa, nfhs, nba"), "{}", errs[0]);
    // The corner offset cannot exceed the radius: a located, finite error.
    let errs = load_errors(Some("ncaa"), &[("three_point_corner_outside", "270 in")]);
    assert!(
        errs.iter()
            .any(|e| e.contains("three_point_half_angle") && e.contains("not finite")),
        "{errs:?}"
    );
}

#[test]
fn logo_regions_inside_the_court_and_clear_of_every_line() {
    type Case = (&'static str, &'static [(&'static str, &'static str)], Court);
    let cases: [Case; 7] = [
        ("ncaa", &[], Court::ncaa()),
        ("ncaa", &[("restricted_area", "false")], Court::ncaa()),
        ("nfhs", &[], Court::nfhs(84.0)),
        ("nfhs", &[("court_length", "74 ft")], Court::nfhs(74.0)),
        ("nfhs", &[("court_length", "80 ft")], Court::nfhs(80.0)),
        ("nfhs", &[("court_length", "94 ft")], Court::nfhs(94.0)),
        ("nba", &[], Court::nba()),
    ];
    for (preset, overrides, c) in cases {
        let d = load(preset, overrides);
        let what = format!("{preset} {overrides:?}");
        let lw = constant(&d, "line_width");
        let half_length = constant(&d, "court_half_length_inside");
        let half_width = constant(&d, "court_half_width_inside");
        assert_close(half_length, c.half_length, "half length");
        let e = d.extent();
        let box1 = Rect::from_constants(&d, "logo_box_1");
        let box2 = Rect::from_constants(&d, "logo_box_2");
        for (name, r) in [("box 1", box1), ("box 2", box2)] {
            assert!(
                r.x0 < r.x1 && r.y0 < r.y1,
                "{what} {name} degenerate: {r:?}"
            );
            assert!(
                r.x0 >= -half_length
                    && r.x1 <= half_length
                    && r.y0 >= -half_width
                    && r.y1 <= half_width,
                "{what} {name} outside the court: {r:?}"
            );
            let (dist, id) = clearance(&d, &r);
            assert!(
                dist >= lw - 1e-9,
                "{what} {name} is {dist:.4} m from '{id}', less than the line width {lw}"
            );
            // The NCAA box: 10 x 10 ft, 8.5 ft from the division line and
            // 4.5 ft from the sideline, at full size on every 84 ft or longer
            // court; the far edge yields to the three-point arc on short
            // NFHS courts.
            assert_close(r.y1 - r.y0, 10.0 * FT, "box height");
            assert_close(r.y1, half_width - 4.5 * FT, "box from the sideline");
            assert_close(
                r.x0.abs().min(r.x1.abs()),
                8.5 * FT,
                "box from the division line",
            );
            // The far edge: 10 ft from the near edge, or where the box's
            // near corner is one line width clear of the arc's outside edge.
            let clear_of_arc = c.basket_x()
                - ((c.three_point_radius + lw).powi(2) - (half_width - 14.5 * FT).powi(2)).sqrt();
            let expected_far = (18.5 * FT).min(clear_of_arc);
            assert_close(r.x1.abs().max(r.x0.abs()), expected_far, "box far edge");
            if half_length >= 42.0 * FT {
                assert_close(r.x1 - r.x0, 10.0 * FT, "box width on 84 ft and longer");
            } else {
                assert!(
                    r.x1 - r.x0 < 10.0 * FT,
                    "{what}: box shortened on a short court"
                );
            }
        }
        assert_eq!(
            box2,
            box1.mirror_x(),
            "box 2 mirrors box 1 across the division line"
        );
        // Ad strips: inside the extent, clear of every line.
        let side = Rect::from_constants(&d, "ad_strip_sideline");
        let end = Rect::from_constants(&d, "ad_strip_end");
        for (name, r) in [
            ("sideline strip +y", side),
            ("sideline strip -y", side.mirror_y()),
            ("end strip +x", end),
            ("end strip -x", end.mirror_x()),
        ] {
            assert!(
                r.x0 < r.x1 && r.y0 < r.y1,
                "{what} {name} degenerate: {r:?}"
            );
            assert!(
                r.x0 >= e.x_min_m && r.x1 <= e.x_max_m && r.y0 >= e.y_min_m && r.y1 <= e.y_max_m,
                "{what} {name} outside the extent: {r:?}"
            );
            // Outside the court proper.
            assert!(
                r.y0 >= half_width
                    || r.y1 <= -half_width
                    || r.x0 >= half_length
                    || r.x1 <= -half_length,
                "{what} {name} is not in the apron: {r:?}"
            );
            let (dist, id) = clearance(&d, &r);
            assert!(
                dist >= lw - 1e-9,
                "{what} {name} is {dist:.4} m from '{id}', less than the line width {lw}"
            );
        }
    }
}

impl PartialEq for Rect {
    fn eq(&self, o: &Rect) -> bool {
        close(self.x0, o.x0) && close(self.x1, o.x1) && close(self.y0, o.y0) && close(self.y1, o.y1)
    }
}

#[test]
fn citations_name_the_books_and_the_decision() {
    let d = load("ncaa", &[]);
    let sources: Vec<&str> = d.sources().iter().map(|s| s.id.as_str()).collect();
    assert_eq!(sources, ["decisions", "ncaa", "nfhs", "nba"]);
    // The wrong-graphic limit cites D-036 a as documented, not a choice.
    let w = constant_info(&d, "wrong_graphic_limit");
    assert_eq!(w.basis, Some(Basis::Documented));
    assert_eq!(
        w.cite,
        Some(Citation {
            source: "decisions".into(),
            rule: "D-036 a".into(),
        })
    );
    assert_eq!(w.value, Value::Length(3.0 * IN));
    // Every literal constant and parameter has a basis; documented and
    // inferred ones cite a declared source and a rule.
    for c in d.constants().iter().filter(|c| c.literal) {
        let basis = c.basis.unwrap_or_else(|| panic!("{} has no basis", c.name));
        match basis {
            Basis::Documented | Basis::Inferred => {
                let cite = c
                    .cite
                    .as_ref()
                    .unwrap_or_else(|| panic!("{} has no citation", c.name));
                assert!(
                    sources.contains(&cite.source.as_str()),
                    "{}: {}",
                    c.name,
                    cite.source
                );
                assert!(!cite.rule.is_empty(), "{}", c.name);
            }
            Basis::Choice => assert!(c.note.is_some(), "{} has no note", c.name),
        }
    }
    for p in d.parameters() {
        assert!(p.basis.is_some(), "parameter {} has no basis", p.name);
    }
    // Low-confidence placements are inferred and say so.
    for name in [
        "lane_block_from_end_line",
        "free_throw_dash_segments",
        "sideline_mark_length",
    ] {
        let c = constant_info(&d, name);
        assert_eq!(c.basis, Some(Basis::Inferred), "{name}");
        assert!(
            c.note
                .as_deref()
                .is_some_and(|n| n.contains("LOW CONFIDENCE")),
            "{name} is not flagged"
        );
    }
    // The logo regions are choices.
    for name in [
        "logo_box_size",
        "logo_box_from_division_line",
        "logo_box_from_sideline",
    ] {
        assert_eq!(constant_info(&d, name).basis, Some(Basis::Choice), "{name}");
    }
    // Only the decision log cites D-036.
    for c in d.constants() {
        if let Some(cite) = &c.cite {
            assert_eq!(
                cite.source == "decisions",
                c.name == "wrong_graphic_limit",
                "{}",
                c.name
            );
        }
    }
    // Book units only: every length constant is a whole number of 1/8 in.
    for c in d.constants().iter().filter(|c| c.literal) {
        if let Value::Length(v) = c.value {
            let eighths = v / (IN / 8.0);
            assert!(
                (eighths - eighths.round()).abs() < 1e-6,
                "{}: {v} m",
                c.name
            );
        }
    }
}
