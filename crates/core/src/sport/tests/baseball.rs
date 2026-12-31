//! The baseball file (`data/sports/baseball.toml`, card MB-02) against the
//! values of docs/RESEARCH.md §8.2 and §8.3, computed here from inches and
//! feet independently of the TOML constants: every preset's markings, the
//! computed plate depth, the mound's planes (table, front slope, nominal
//! back slope) with their visible sides, every marking inside the extent,
//! the zone box's corners over a sweep of heights and trims, its limit and
//! its visibility, and the citations.
//!
//! Declared from `sport/mod.rs` with `#[path]` so the tests run under
//! `sport::baseball::` (the docs/PLAN.md MB-02 Prove filter) while the file
//! lives under `tests/`, which `lint-sport` skips.

use super::tests::{FT, IN, assert_close};
use super::*;
use crate::field::{MarkingGeometry, stripe_band};
use crate::geometry::{FieldPoint, SurfacePoint};
use crate::scene::{Plane, Shape};
use std::collections::BTreeSet;

const BASEBALL: &str = include_str!("../../../../../data/sports/baseball.toml");

const PRESETS: [&str; 3] = ["ncaa", "nfhs", "mlb"];

fn load(preset: &str, overrides: &[(&str, &str)]) -> SportDefinition {
    let mut options = LoadOptions::preset(preset);
    for (k, v) in overrides {
        options = options.with_override(k, v);
    }
    match SportDefinition::from_toml_str_with("baseball.toml", BASEBALL, &options) {
        Ok(d) => d,
        Err(e) => panic!("baseball.toml --preset {preset} {overrides:?} failed to load:\n{e}"),
    }
}

fn load_errors(preset: &str, overrides: &[(&str, &str)]) -> Vec<String> {
    let mut options = LoadOptions::preset(preset);
    for (k, v) in overrides {
        options = options.with_override(k, v);
    }
    match SportDefinition::from_toml_str_with("baseball.toml", BASEBALL, &options) {
        Ok(_) => panic!("baseball.toml --preset {preset} {overrides:?} loaded; expected errors"),
        Err(e) => e.errors.iter().map(ToString::to_string).collect(),
    }
}

/// The preset's values as the tests state them (docs/RESEARCH.md §8.2).
struct Book {
    base: f64,
    double_first_base: bool,
    /// Catcher's box (outside width, back line's outside edge behind the
    /// plate's back point); `None` when the book does not dimension it.
    catchers_box: Option<(f64, f64)>,
}

fn book(preset: &str) -> Book {
    match preset {
        "ncaa" => Book {
            base: 15.0 * IN,
            double_first_base: true,
            catchers_box: None,
        },
        "nfhs" => Book {
            base: 15.0 * IN,
            double_first_base: false,
            catchers_box: Some((43.0 * IN, 8.0 * FT)),
        },
        "mlb" => Book {
            base: 18.0 * IN,
            double_first_base: false,
            catchers_box: Some((43.0 * IN, 8.0 * FT)),
        },
        other => panic!("no preset {other}"),
    }
}

/// The nominal line width (2 1/2 in) and the closeness the tests ask of
/// computed positions (rounding of sqrt 2 and trig only).
const LINE: f64 = 2.5 * IN;
const TOL: f64 = 1e-9;

#[track_caller]
fn near(a: f64, b: f64, tol: f64, what: &str) {
    assert!(
        (a - b).abs() <= tol,
        "{what}: {a} != {b} (diff {:e})",
        (a - b).abs()
    );
}

fn marking<'a>(d: &'a SportDefinition, id: &str) -> &'a Marking {
    d.markings()
        .iter()
        .chain(d.plane_markings())
        .find(|m| m.id == id)
        .unwrap_or_else(|| panic!("no marking '{id}' ({})", d.preset().unwrap_or("-")))
}

fn has_marking(d: &SportDefinition, id: &str) -> bool {
    d.markings().iter().any(|m| m.id == id)
}

fn polygon(m: &Marking) -> &[SurfacePoint] {
    match &m.geometry {
        MarkingGeometry::Polygon { vertices } => vertices,
        other => panic!("{} is not a polygon: {other:?}", m.id),
    }
}

fn stripe(m: &Marking) -> (SurfacePoint, SurfacePoint, f64) {
    match &m.geometry {
        MarkingGeometry::Stripe { a, b, width_m } => (*a, *b, *width_m),
        other => panic!("{} is not a stripe: {other:?}", m.id),
    }
}

/// Every point a marking paints (polygon vertices or a stripe's band).
fn footprint(m: &Marking) -> Vec<SurfacePoint> {
    match &m.geometry {
        MarkingGeometry::Polygon { vertices } => vertices.clone(),
        MarkingGeometry::Stripe { a, b, width_m } => stripe_band(*a, *b, *width_m)
            .unwrap_or_else(|| panic!("{} has no band", m.id))
            .to_vec(),
        MarkingGeometry::Arc { .. } => panic!("{}: no arcs in this file", m.id),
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

fn constant_info<'a>(d: &'a SportDefinition, name: &str) -> &'a ConstantInfo {
    d.constants()
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no constant '{name}'"))
}

fn constant(d: &SportDefinition, name: &str) -> f64 {
    match constant_info(d, name).value {
        Value::Length(v) | Value::Number(v) => v,
        ref other => panic!("constant {name} is {other:?}, not numeric"),
    }
}

fn plane<'a>(d: &'a SportDefinition, id: &str) -> &'a SurfacePlane {
    d.plane(&PlaneId::new(id).unwrap())
        .unwrap_or_else(|| panic!("no plane '{id}'"))
}

#[track_caller]
fn assert_point(p: FieldPoint, x: f64, y: f64, z: f64, what: &str) {
    near(p.x, x, TOL, &format!("{what} x"));
    near(p.y, y, TOL, &format!("{what} y"));
    near(p.z, z, TOL, &format!("{what} z"));
}

#[test]
fn every_preset_loads_with_its_book_values() {
    for preset in PRESETS {
        let d = load(preset, &[]);
        let b = book(preset);
        assert_eq!(d.preset(), Some(preset));
        assert_eq!(d.schema_version(), 2);
        assert!(matches!(
            d.frame_convention(),
            FrameConvention::Stated { origin_note } if origin_note.contains("back point of home plate")
        ));
        let p = |n: &str| {
            d.parameters()
                .iter()
                .find(|p| p.name == n)
                .unwrap()
                .value
                .clone()
        };
        assert_eq!(p("base_size"), Value::Length(b.base), "{preset}");
        assert_eq!(
            p("double_first_base"),
            Value::Bool(b.double_first_base),
            "{preset}"
        );
        assert_eq!(p("line_width"), Value::Length(LINE), "{preset}");
        // The logo limit (3 in) is the sport's.
        assert_close(d.wrong_limit_m(), 3.0 * IN, preset);
    }
}

/// Home plate: 17 in front edge, 8 1/2 in sides, back edges on the foul
/// lines meeting at the origin; depth 17 in (computed), back edges 12.02 in
/// (the books' 12 in).
#[test]
fn home_plate_is_the_rule_pentagon_with_a_17_inch_depth() {
    for preset in PRESETS {
        let d = load(preset, &[]);
        let m = marking(&d, "home_plate");
        assert!(m.verify, "the plate is not chalk");
        let v = polygon(m);
        assert_eq!(v.len(), 5);
        let want = [
            (0.0, 0.0),
            (8.5 * IN, -8.5 * IN),
            (17.0 * IN, -8.5 * IN),
            (17.0 * IN, 8.5 * IN),
            (8.5 * IN, 8.5 * IN),
        ];
        for (x, y) in want {
            assert!(
                v.iter()
                    .any(|p| (p.x - x).abs() < TOL && (p.y - y).abs() < TOL),
                "{preset}: no plate vertex at ({x}, {y}) in {v:?}"
            );
        }
        // Depth: back point to front edge, 17 in within 0.01 in.
        let (x_min, x_max, y_min, y_max) = bbox(v);
        near(x_max - x_min, 17.0 * IN, 0.01 * IN, "plate depth");
        near(
            constant(&d, "plate_depth"),
            17.0 * IN,
            0.01 * IN,
            "plate_depth",
        );
        near(y_max - y_min, 17.0 * IN, TOL, "front edge");
        // Back edges: 12.02 in, which rounds to the books' 12 in.
        let back = constant(&d, "plate_back_edge");
        near(back, 8.5 * IN * 2f64.sqrt(), TOL, "back edge");
        near(
            back,
            12.0 * IN,
            0.05 * IN,
            "back edge as the books round it",
        );
        // ... and lie on the foul lines (|y| = x).
        for p in v.iter().filter(|p| p.x <= 8.5 * IN + TOL) {
            near(p.y.abs(), p.x, TOL, "back edge on a foul line");
        }
    }
}

#[test]
fn bases_form_the_90_foot_square() {
    let s2 = 2f64.sqrt();
    for preset in PRESETS {
        let d = load(preset, &[]);
        let b = book(preset).base;
        let path = 90.0 * FT;
        // In the square's axes (along to first, across to third): x =
        // (along + across) / sqrt 2, y = (across - along) / sqrt 2.
        let pt = |along: f64, across: f64| {
            SurfacePoint::new((along + across) / s2, (across - along) / s2)
        };
        let firsts = [
            pt(path - b, 0.0),
            pt(path, 0.0),
            pt(path, b),
            pt(path - b, b),
        ];
        let seconds = [
            pt(path - b / 2.0, path - b / 2.0),
            pt(path + b / 2.0, path - b / 2.0),
            pt(path + b / 2.0, path + b / 2.0),
            pt(path - b / 2.0, path + b / 2.0),
        ];
        let thirds = [
            pt(0.0, path - b),
            pt(b, path - b),
            pt(b, path),
            pt(0.0, path),
        ];
        for (id, want) in [("base#0", firsts), ("base#1", seconds), ("base#2", thirds)] {
            let m = marking(&d, id);
            assert_eq!(m.label, "base");
            let v = polygon(m);
            assert_eq!(v.len(), 4, "{preset} {id}");
            for w in want {
                assert!(
                    v.iter()
                        .any(|p| (p.x - w.x).abs() < TOL && (p.y - w.y).abs() < TOL),
                    "{preset} {id}: no vertex at {w:?} in {v:?}"
                );
            }
        }
        assert_eq!(marking(&d, "base#0").ordinal, Some(1));
        assert_eq!(marking(&d, "base#2").ordinal, Some(3));
        // Home to second, back point to the centre of second: 127 ft 3 3/8 in
        // (the books' rounding of 90 sqrt 2 ft).
        let c = bbox(polygon(marking(&d, "base#1")));
        let centre = (c.0 + c.1) / 2.0;
        near(
            centre,
            127.0 * FT + 3.375 * IN,
            1.0 / 16.0 * IN,
            "home to second",
        );
        // The first- and third-base corners on the foul lines.
        assert_close(firsts[1].x, path / s2, "first corner x");
        assert_close(firsts[1].y, -path / s2, "first corner y");
        // NCAA's double first base: the foul-territory half, unverified.
        assert_eq!(
            has_marking(&d, "first_base_foul"),
            book(preset).double_first_base,
            "{preset}"
        );
        if book(preset).double_first_base {
            let m = marking(&d, "first_base_foul");
            assert!(!m.verify);
            let v = polygon(m);
            for w in [
                pt(path - b, -b),
                pt(path, -b),
                pt(path, 0.0),
                pt(path - b, 0.0),
            ] {
                assert!(
                    v.iter()
                        .any(|p| (p.x - w.x).abs() < TOL && (p.y - w.y).abs() < TOL),
                    "{preset} first_base_foul: no vertex at {w:?}"
                );
            }
        }
    }
    // An 18 in base on the NCAA preset (permitted from 2027-28).
    let d = load("ncaa", &[("base_size", "18 in")]);
    let v = bbox(polygon(marking(&d, "base#0")));
    near(
        v.1 - v.0,
        18.0 * IN * 2f64.sqrt(),
        TOL,
        "18 in base diagonal",
    );
}

/// Batter's boxes: 4 x 6 ft outside, 6 in from the plate's sides, centred
/// along the axis on the line through the plate's side corners (inferred),
/// all lines unverified.
#[test]
fn batters_boxes_are_4_by_6_feet_six_inches_from_the_plate() {
    for preset in PRESETS {
        let d = load(preset, &[]);
        let front = 8.5 * IN + 3.0 * FT;
        let back = front - 6.0 * FT;
        near(
            front,
            17.0 * IN + 27.5 * IN,
            TOL,
            "front 27 1/2 in ahead of the plate",
        );
        let inner = 8.5 * IN + 6.0 * IN;
        let outer = inner + 4.0 * FT;
        for (i, sign) in [(0, -1.0), (1, 1.0)] {
            let mut pts = Vec::new();
            for j in 0..2 {
                for fam in ["batters_box_side", "batters_box_end"] {
                    let m = marking(&d, &format!("{fam}#{i}.{j}"));
                    assert!(!m.verify, "{} is chalk", m.id);
                    assert_eq!(m.ordinal, Some(2 * i + j));
                    assert_close(stripe(m).2, LINE, &m.id);
                    pts.extend(footprint(m));
                }
            }
            let (x0, x1, y0, y1) = bbox(&pts);
            near(x0, back, TOL, "box back");
            near(x1, front, TOL, "box front");
            let (lo, hi) = if sign < 0.0 {
                (-outer, -inner)
            } else {
                (inner, outer)
            };
            near(y0, lo, TOL, "box y low");
            near(y1, hi, TOL, "box y high");
            // Each line is inside the box outline: the inside line's band
            // starts at the 6 in gap, the outside line's ends at 4 ft.
            let side_in = marking(&d, &format!("batters_box_side#{i}.0"));
            let (b0, b1) = {
                let b = bbox(&footprint(side_in));
                (b.2.abs().min(b.3.abs()), b.2.abs().max(b.3.abs()))
            };
            near(b0, inner, TOL, "inside line's near edge");
            near(b1, inner + LINE, TOL, "inside line's far edge");
        }
    }
}

/// The catcher's box: none on NCAA unless set (no borrowed default); 43 in
/// x 8 ft on NFHS and MLB, from the batter's boxes' back line to a back
/// line 8 ft behind the plate's back point.
#[test]
fn catchers_box_per_book_and_a_parameter_on_ncaa() {
    let bb_back = 8.5 * IN + 3.0 * FT - 6.0 * FT;
    for preset in PRESETS {
        let d = load(preset, &[]);
        let ids: Vec<&str> = d
            .markings()
            .iter()
            .filter(|m| m.label == "catchers_box")
            .map(|m| m.id.as_str())
            .collect();
        match book(preset).catchers_box {
            None => assert!(ids.is_empty(), "{preset}: {ids:?}"),
            Some((width, length)) => {
                assert_eq!(ids, ["catchers_box#0", "catchers_box#1", "catchers_box#2"]);
                let mut pts = Vec::new();
                for id in ids {
                    let m = marking(&d, id);
                    assert!(!m.verify);
                    pts.extend(footprint(m));
                }
                let (x0, x1, y0, y1) = bbox(&pts);
                near(x0, -length, TOL, "catcher's box back");
                near(
                    x1,
                    bb_back,
                    TOL,
                    "catcher's box front at the batter's boxes' back line",
                );
                near(y0, -width / 2.0, TOL, "catcher's box y low");
                near(y1, width / 2.0, TOL, "catcher's box y high");
            }
        }
    }
    // NCAA has no default: both parameters are 0 (not drawn) and a choice.
    let d = load("ncaa", &[]);
    for name in ["catchers_box_width", "catchers_box_length"] {
        let p = d.parameters().iter().find(|p| p.name == name).unwrap();
        assert_eq!(p.value, Value::Length(0.0), "{name}");
        assert_eq!(p.basis, Some(Basis::Choice), "{name}");
    }
    // A venue sets it on NCAA; both dimensions or neither.
    let d = load(
        "ncaa",
        &[
            ("catchers_box_width", "42 in"),
            ("catchers_box_length", "7 ft"),
        ],
    );
    let back = bbox(&footprint(marking(&d, "catchers_box#2")));
    near(back.0, -7.0 * FT, TOL, "venue catcher's box back");
    near(back.3 - back.2, 42.0 * IN, TOL, "venue catcher's box width");
    let e = load_errors("ncaa", &[("catchers_box_width", "43 in")]);
    assert!(
        e.iter()
            .any(|m| m.contains("family[") && m.contains("width")),
        "{e:#?}"
    );
}

/// Foul lines: chalk in fair territory with its outside edge on the 45
/// degree lines from the back point, from the batter's boxes' front line.
#[test]
fn foul_lines_lie_inside_fair_territory_on_the_45_degree_lines() {
    let s2 = 2f64.sqrt();
    for preset in PRESETS {
        for (length, lw) in [("330 ft", "2.5 in"), ("400 ft", "3 in")] {
            let d = load(preset, &[("foul_line_length", length), ("line_width", lw)]);
            let len: f64 = length.trim_end_matches(" ft").parse::<f64>().unwrap() * FT;
            let lw: f64 = lw.trim_end_matches(" in").parse::<f64>().unwrap() * IN;
            for (i, sign) in [(0, -1.0), (1, 1.0)] {
                let m = marking(&d, &format!("foul_line#{i}"));
                assert!(m.verify);
                let (a, b, w) = stripe(m);
                assert_close(w, lw, "foul line width");
                // Signed distance from the geometric line y = sign x,
                // positive into fair territory: (x - sign y) / sqrt 2 ... of
                // the centre line, half a width.
                for p in [a, b] {
                    let into_fair = (p.x - sign * p.y) / s2;
                    near(into_fair, lw / 2.0, TOL, "centre half a width inside");
                }
                // Starts level with the batter's boxes' front line, runs the
                // set length along the line.
                near(a.x, 8.5 * IN + 3.0 * FT, TOL, "starts at the box front");
                let along_end = (b.x + sign * b.y) / s2;
                near(along_end, len, TOL, "foul line length");
                // Outside edge on the geometric line.
                let band = stripe_band(a, b, w).unwrap();
                let min_in = band
                    .iter()
                    .map(|p| (p.x - sign * p.y) / s2)
                    .fold(f64::INFINITY, f64::min);
                near(min_in, 0.0, TOL, "outside edge on the line");
            }
        }
    }
}

/// The four planes of SPEC §21.2: base direction, tilt, height, depth and
/// visible side; the pitcher's plate on the table at 60 ft 6 in.
#[test]
fn mound_and_plate_planes_match_the_rule_geometry() {
    for preset in PRESETS {
        let d = load(preset, &[]);
        let ids: Vec<&str> = d.planes().iter().map(|p| p.id.as_str()).collect();
        assert_eq!(
            ids,
            ["plate_front", "mound_table", "mound_front", "mound_back"]
        );

        // The plate's front plane: along the front edge, +y, vertical, seen
        // from +x (the CF camera).
        let pf = plane(&d, "plate_front");
        near(
            pf.tilt_rad,
            std::f64::consts::FRAC_PI_2,
            TOL,
            "plate plane tilt",
        );
        assert!(pf.base_b.y > pf.base_a.y, "plate plane base runs +y");
        near(pf.base_a.x, 17.0 * IN, TOL, "plate plane at the front edge");
        near(pf.base_z_m, 0.0, TOL, "plate plane base on the ground");
        let n = pf.normal();
        near(n.x, 1.0, TOL, "plate plane seen from +x");

        // The table: 10 in up, tilt 0, from 6 in in front of the pitcher's
        // plate (60 ft 6 in) to 22 in behind it, 18 in beside it; 5 ft x
        // 34 in.
        let pp_front = 60.0 * FT + 6.0 * IN;
        let table_front = pp_front - 6.0 * IN;
        let table_back = pp_front + 6.0 * IN + 22.0 * IN;
        let t = plane(&d, "mound_table");
        near(t.tilt_rad, 0.0, TOL, "table tilt");
        near(t.base_z_m, 10.0 * IN, TOL, "table height");
        assert!(t.base_b.y < t.base_a.y, "table base runs -y");
        assert_point(
            t.point(SurfacePoint::new(0.0, 0.0)),
            table_front,
            30.0 * IN,
            10.0 * IN,
            "table corner",
        );
        assert_point(
            t.point(SurfacePoint::new(t.length_m(), t.v_max_m)),
            table_back,
            -30.0 * IN,
            10.0 * IN,
            "table far corner",
        );
        near(t.length_m(), 5.0 * FT, TOL, "table width");
        near(t.v_max_m - t.v_min_m, 34.0 * IN, TOL, "table depth");
        near(t.normal().z, 1.0, TOL, "table seen from above");

        // The pitcher's plate on the table: 24 x 6 in, front edge 60 ft 6 in
        // from the back point, 10 in up, centred on the axis.
        let pm = marking(&d, "pitchers_plate");
        assert_eq!(
            pm.surface,
            SurfaceRef::Plane(PlaneId::new("mound_table").unwrap())
        );
        let corners: Vec<FieldPoint> = polygon(pm).iter().map(|p| t.point(*p)).collect();
        let xs: Vec<SurfacePoint> = corners
            .iter()
            .map(|p| SurfacePoint::new(p.x, p.y))
            .collect();
        let (x0, x1, y0, y1) = bbox(&xs);
        near(x0, pp_front, TOL, "pitcher's plate front");
        near(x1, pp_front + 6.0 * IN, TOL, "pitcher's plate back");
        near(y0, -12.0 * IN, TOL, "pitcher's plate y low");
        near(y1, 12.0 * IN, TOL, "pitcher's plate y high");
        for c in &corners {
            near(c.z, 10.0 * IN, TOL, "pitcher's plate height");
        }
        // 18 in behind the mound centre (59 ft).
        near(
            pp_front - 59.0 * FT,
            18.0 * IN,
            TOL,
            "pitcher's plate behind centre",
        );

        // The front slope: 1 in per ft over 6 ft toward home, from the
        // table's front edge; falls toward home, seen from above and home.
        let f = plane(&d, "mound_front");
        near(f.tilt_rad, (1.0f64 / 12.0).atan(), TOL, "front slope tilt");
        near(
            f.tilt_rad.to_degrees(),
            4.76,
            0.01,
            "front slope about 4.8 degrees",
        );
        assert!(f.base_b.y < f.base_a.y, "front slope base runs -y");
        assert_point(
            f.point(SurfacePoint::new(0.0, 0.0)),
            table_front - 6.0 * FT,
            30.0 * IN,
            4.0 * IN,
            "front slope foot",
        );
        assert_point(
            f.point(SurfacePoint::new(0.0, f.v_max_m)),
            table_front,
            30.0 * IN,
            10.0 * IN,
            "front slope meets the table",
        );
        let n = f.normal();
        assert!(
            n.z > 0.0 && n.x < 0.0,
            "front slope seen from above and home: {n:?}"
        );

        // The nominal back slope: from the table's back edge down to grade
        // at the circle's back edge (59 + 9 ft); about 9 degrees; falls
        // toward centre field, seen from above and +x.
        let k = plane(&d, "mound_back");
        let run = 68.0 * FT - table_back;
        near(run, 5.0 * FT + 2.0 * IN, TOL, "back slope run about 5.2 ft");
        near(k.tilt_rad, (10.0 * IN).atan2(run), TOL, "back slope tilt");
        let deg = k.tilt_rad.to_degrees();
        assert!(
            (8.5..9.5).contains(&deg),
            "back slope {deg} degrees, about 9"
        );
        assert!(k.base_b.y > k.base_a.y, "back slope base runs +y");
        assert_point(
            k.point(SurfacePoint::new(0.0, 0.0)),
            68.0 * FT,
            -30.0 * IN,
            0.0,
            "back slope foot",
        );
        assert_point(
            k.point(SurfacePoint::new(0.0, k.v_max_m)),
            table_back,
            -30.0 * IN,
            10.0 * IN,
            "back slope meets the table",
        );
        let n = k.normal();
        assert!(
            n.z > 0.0 && n.x > 0.0,
            "back slope seen from above and +x: {n:?}"
        );
    }
}

#[test]
fn every_marking_is_inside_the_extent_or_its_plane() {
    for preset in PRESETS {
        for overrides in [
            &[][..],
            &[
                ("foul_line_length", "450 ft"),
                ("base_size", "18 in"),
                ("line_width", "4 in"),
            ][..],
            &[
                ("foul_line_length", "100 ft"),
                ("catchers_box_width", "60 in"),
                ("catchers_box_length", "12 ft"),
            ][..],
        ] {
            let d = load(preset, overrides);
            let e = d.extent();
            for m in d.markings() {
                assert!(m.surface.is_ground());
                for p in footprint(m) {
                    assert!(
                        e.contains(p),
                        "{preset} {overrides:?}: {} at {p:?} outside {e:?}",
                        m.id
                    );
                }
            }
            for m in d.plane_markings() {
                let pl = d.plane(m.surface.plane().unwrap()).unwrap();
                for p in footprint(m) {
                    assert!(
                        p.x >= -TOL
                            && p.x <= pl.length_m() + TOL
                            && p.y >= pl.v_min_m - TOL
                            && p.y <= pl.v_max_m + TOL,
                        "{preset}: {} at {p:?} off plane {}",
                        m.id,
                        pl.id
                    );
                }
            }
        }
    }
}

/// The verified markings are the plate, the pitcher's plate, the bases and
/// the foul lines; every box line is calibration only (chalk wears).
#[test]
fn chalk_boxes_are_never_verified() {
    let d = load("nfhs", &[]);
    let fams: Vec<(&str, bool)> = d
        .families()
        .iter()
        .map(|f| (f.id.as_str(), f.verify))
        .collect();
    assert_eq!(
        fams,
        [
            ("home_plate", true),
            ("pitchers_plate", true),
            ("base", true),
            ("first_base_foul", false),
            ("foul_line", true),
            ("batters_box_side", false),
            ("batters_box_end", false),
            ("catchers_box", false),
        ]
    );
}

fn zone(d: &SportDefinition, s: &GameState) -> crate::scene::Graphic {
    let b = d.graphics(s, &BTreeSet::new());
    assert!(b.failures.is_empty(), "{:?}", b.failures);
    assert_eq!(b.graphics.len(), 1);
    b.graphics.into_iter().next().unwrap()
}

/// The zone's corners equal 27 % and 53.5 % of the height plus the trims,
/// across the plate's front edge plus the margin, over a sweep; the box
/// lies in the plate's front plane at x = 17 in.
#[test]
fn zone_corners_follow_the_percentages_over_heights_and_trims() {
    for preset in PRESETS {
        for (margin, margin_m) in [("0 in", 0.0), ("1.5 in", 1.5 * IN)] {
            let d = load(preset, &[("zone_edge_margin", margin)]);
            let pf = plane(&d, "plate_front").clone();
            let mut checked = 0;
            for h_in in (54..=84).step_by(3) {
                let h = f64::from(h_in) * IN;
                let s0 = d
                    .apply(
                        &d.initial_state(),
                        "set_batter",
                        &[("height", Value::Length(h))],
                    )
                    .unwrap();
                for top_q in -4..=4 {
                    for bottom_q in -4..=4 {
                        let top_trim = f64::from(top_q) * 1.5 * IN;
                        let bottom_trim = f64::from(bottom_q) * 1.5 * IN;
                        let s = d
                            .with_value(&s0, "zone_top_trim", Value::Length(top_trim))
                            .unwrap();
                        let s = d
                            .with_value(&s, "zone_bottom_trim", Value::Length(bottom_trim))
                            .unwrap();
                        let g = zone(&d, &s);
                        let Shape::Outline { vertices, width_m } = &g.shape else {
                            panic!("zone is not an outline: {:?}", g.shape);
                        };
                        assert_close(*width_m, 0.5 * IN, "zone line");
                        let bottom = 0.27 * h + bottom_trim;
                        let top = 0.535 * h + top_trim;
                        assert_close(
                            d.derived(&s, "zone_bottom")
                                .map(|v| match v {
                                    Value::Length(x) => x,
                                    _ => f64::NAN,
                                })
                                .unwrap(),
                            bottom,
                            "zone_bottom",
                        );
                        assert_eq!(vertices.len(), 4);
                        let field: Vec<FieldPoint> =
                            vertices.iter().map(|p| pf.point(*p)).collect();
                        let ys: Vec<f64> = field.iter().map(|p| p.y).collect();
                        let zs: Vec<f64> = field.iter().map(|p| p.z).collect();
                        for p in &field {
                            near(p.x, 17.0 * IN, TOL, "zone in the plate's front plane");
                        }
                        let (y0, y1) =
                            ys.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, y| {
                                (a.0.min(*y), a.1.max(*y))
                            });
                        let (z0, z1) =
                            zs.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, z| {
                                (a.0.min(*z), a.1.max(*z))
                            });
                        near(y0, -8.5 * IN - margin_m, TOL, "zone first-base side");
                        near(y1, 8.5 * IN + margin_m, TOL, "zone third-base side");
                        near(z0, bottom, TOL, "zone bottom");
                        near(z1, top, TOL, "zone top");
                        // The four corners, each one (u, v) pair.
                        for (y, z) in [(y0, z0), (y1, z0), (y1, z1), (y0, z1)] {
                            assert!(
                                field
                                    .iter()
                                    .any(|p| (p.y - y).abs() < TOL && (p.z - z).abs() < TOL),
                                "no corner at ({y}, {z})"
                            );
                        }
                        checked += 1;
                    }
                }
            }
            assert_eq!(checked, 11 * 81);
        }
    }
}

/// The trim actions add, the reset clears, and an out-of-range trim is
/// refused with the state unchanged (the declared ranges are what the
/// loader's corner check covers).
#[test]
fn zone_actions_trim_reset_and_stay_in_range() {
    let d = load("ncaa", &[]);
    let s = d
        .apply(
            &d.initial_state(),
            "set_batter",
            &[("height", Value::Length(74.0 * IN))],
        )
        .unwrap();
    let s = d
        .apply(&s, "trim_top", &[("amount", Value::Length(1.0 * IN))])
        .unwrap();
    let s = d
        .apply(&s, "trim_top", &[("amount", Value::Length(0.5 * IN))])
        .unwrap();
    let s = d
        .apply(&s, "trim_bottom", &[("amount", Value::Length(-2.0 * IN))])
        .unwrap();
    assert_eq!(s.get("zone_top_trim"), Some(&Value::Length(1.5 * IN)));
    assert_eq!(s.get("zone_bottom_trim"), Some(&Value::Length(-2.0 * IN)));
    let s6 = d
        .apply(&s, "trim_top", &[("amount", Value::Length(4.5 * IN))])
        .unwrap();
    assert!(
        d.apply(&s6, "trim_top", &[("amount", Value::Length(0.5 * IN))])
            .is_err()
    );
    let r = d.apply(&s, "reset_trims", &[]).unwrap();
    assert_eq!(r.get("zone_top_trim"), Some(&Value::Length(0.0)));
    assert_eq!(r.get("zone_bottom_trim"), Some(&Value::Length(0.0)));
    assert_eq!(r.get("batter_height"), Some(&Value::Length(74.0 * IN)));
    // A new batter resets the trims.
    let n = d
        .apply(&s, "set_batter", &[("height", Value::Length(70.0 * IN))])
        .unwrap();
    assert_eq!(n.get("zone_top_trim"), Some(&Value::Length(0.0)));
    // Heights outside 54 to 84 in are refused.
    for h in [50.0, 90.0] {
        assert!(
            d.apply(&s, "set_batter", &[("height", Value::Length(h * IN))])
                .is_err(),
            "{h} in"
        );
    }
}

/// Hidden until a batter is set and after clearing; drawn over everything
/// on the plate's front plane, gated at its own limit: 3 in, the sport's
/// (Caleb's answer to revised Q22, D-078), for every preset.
#[test]
fn the_zone_shows_only_with_a_batter_over_everything_at_its_limit() {
    for preset in PRESETS {
        let d = load(preset, &[]);
        let b = d.graphics(&d.initial_state(), &BTreeSet::new());
        assert!(b.graphics.is_empty() && b.failures.is_empty(), "{preset}");
        let s = d
            .apply(
                &d.initial_state(),
                "set_batter",
                &[("height", Value::Length(72.0 * IN))],
            )
            .unwrap();
        let g = zone(&d, &s);
        assert_eq!(g.plane, Plane::OverAll);
        assert_eq!(
            g.surface(),
            Some(SurfaceRef::Plane(PlaneId::new("plate_front").unwrap()))
        );
        assert_eq!(g.wrong_limit_m, Some(3.0 * IN), "{preset}");
        assert_close(
            g.effective_limit_m(d.wrong_limit_m()),
            3.0 * IN,
            "zone limit",
        );
        let c = d.apply(&s, "clear_batter", &[]).unwrap();
        assert!(d.graphics(&c, &BTreeSet::new()).graphics.is_empty());
        let names: Vec<(GraphicId, &str)> = d.graphic_templates().collect();
        assert_eq!(names.len(), 1);
        assert_eq!(names[0].1, "zone");
    }
}

/// D-072 c: the zone is sized from operator state only. The state is the
/// batter flag, the entered height and two trims: nothing else (no image
/// measure, no ball position, no verdict).
#[test]
fn zone_state_is_operator_presets_only() {
    let d = load("ncaa", &[]);
    let state: Vec<&str> = d.state_names().collect();
    assert_eq!(
        state,
        [
            "batter_set",
            "batter_height",
            "zone_top_trim",
            "zone_bottom_trim"
        ]
    );
    let derived: Vec<&str> = d.derived_names().collect();
    assert_eq!(derived, ["zone_bottom", "zone_top"]);
    let actions: Vec<String> = d.actions().map(|a| a.name).collect();
    assert_eq!(
        actions,
        [
            "set_batter",
            "trim_top",
            "trim_bottom",
            "reset_trims",
            "clear_batter"
        ]
    );
    assert_close(constant(&d, "zone_bottom_fraction"), 0.27, "27 %");
    assert_close(constant(&d, "zone_top_fraction"), 0.535, "53.5 %");
}

#[test]
fn citations_name_the_books_and_flag_the_low_confidence_values() {
    let d = load("ncaa", &[]);
    let sources: Vec<&str> = d.sources().iter().map(|s| s.id.as_str()).collect();
    assert_eq!(sources, ["decisions", "ncaa", "nfhs", "mlb"]);
    for (name, value, rule) in [
        ("wrong_graphic_limit", 3.0 * IN, "D-072 k (Q22)"),
        ("zone_wrong_limit", 3.0 * IN, "D-078 (revised Q22)"),
    ] {
        let c = constant_info(&d, name);
        assert_eq!(c.basis, Some(Basis::Documented), "{name}");
        assert_eq!(
            c.cite,
            Some(Citation {
                source: "decisions".into(),
                rule: rule.into(),
            }),
            "{name}"
        );
        assert_eq!(c.value, Value::Length(value), "{name}");
    }
    let note = constant_info(&d, "zone_wrong_limit")
        .note
        .as_deref()
        .unwrap_or_default();
    assert!(
        note.contains("Caleb's answer to revised Q22")
            && note.contains("deployment clips")
            && !note.contains("PENDING"),
        "the zone limit cites Caleb's answer and the deployment review: {note}"
    );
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
    // The NCAA mound centre, the back slope and the batter's-box position
    // are inferred and flagged.
    for name in [
        "mound_centre_from_plate",
        "back_slope_foot_beyond_circle",
        "batters_box_ahead_of_plate_corners",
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
    assert_close(constant(&d, "mound_centre_from_plate"), 59.0 * FT, "59 ft");
    // Book units only: every literal length is a whole number of 1/8 in.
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

/// Venue values are not sport data (D-072 f, m; Q25): no backstop, pad,
/// net, grass or fence in the planes, markings or constants.
#[test]
fn no_venue_values_in_the_sport_data() {
    let d = load("ncaa", &[]);
    let names: Vec<String> = d
        .planes()
        .iter()
        .map(|p| p.id.to_string())
        .chain(d.families().iter().map(|f| f.id.clone()))
        .chain(d.constants().iter().map(|c| c.name.clone()))
        .chain(d.parameters().iter().map(|p| p.name.clone()))
        .collect();
    for word in ["backstop", "pad", "net", "grass", "fence", "cut"] {
        for n in &names {
            assert!(
                !n.split('_').any(|w| w == word),
                "'{n}' names a venue item ({word})"
            );
        }
    }
}
