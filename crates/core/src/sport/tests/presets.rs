//! The football presets against values computed here from the rule numbers
//! (inches, feet and yards to metres, written independently of the TOML
//! constants), tolerance 1e-9 m. docs/PLAN.md M1-03 "Accept".

use super::*;
use crate::field::{Marking, MarkingClass, MarkingGeometry, SurfaceModel};
use crate::geometry::SurfacePoint;
use std::collections::HashSet;

fn marking<'a>(d: &'a SportDefinition, id: &str) -> &'a Marking {
    d.markings()
        .iter()
        .find(|m| m.id == id)
        .unwrap_or_else(|| panic!("no marking '{id}' in {}", d.id()))
}

fn stripe(m: &Marking) -> (SurfacePoint, SurfacePoint, f64) {
    match &m.geometry {
        MarkingGeometry::Stripe { a, b, width_m } => (*a, *b, *width_m),
        other => panic!("{} is not a stripe: {other:?}", m.id),
    }
}

fn polygon(m: &Marking) -> &[SurfacePoint] {
    match &m.geometry {
        MarkingGeometry::Polygon { vertices } => vertices,
        other => panic!("{} is not a polygon: {other:?}", m.id),
    }
}

/// Bounding box of a polygon: (x_min, x_max, y_min, y_max).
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

fn family_count(d: &SportDefinition, id: &str) -> usize {
    d.families()
        .iter()
        .find(|f| f.id == id)
        .unwrap_or_else(|| panic!("no family '{id}'"))
        .markings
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

/// The layout values of one code, as the tests compute them.
struct Layout {
    goal_line_width: f64,
    boundary_width: f64,
    yard_line_inset: f64,
    /// Near-side numeral box: y of its edge nearer the sideline and its
    /// edge nearer the centre, as distances from the sideline.
    numeral_near_edge: f64,
    numeral_far_edge: f64,
}

const HALF_WIDTH: f64 = 80.0 * FT;
const GOAL_LINE_X: f64 = 50.0 * YD;
const END_LINE_X: f64 = 60.0 * YD;
const DIGIT_WIDTH: f64 = 4.0 * FT;
const NUMERAL_GAP: f64 = 1.0 * FT;

fn common_layout(d: &SportDefinition, l: &Layout) {
    // Extent: outer edges of the boundary stripes.
    let e = d.extent();
    assert_close(e.x_min_m, -(END_LINE_X + l.boundary_width), "x_min");
    assert_close(e.x_max_m, END_LINE_X + l.boundary_width, "x_max");
    assert_close(e.y_min_m, -(HALF_WIDTH + l.boundary_width), "y_min");
    assert_close(e.y_max_m, HALF_WIDTH + l.boundary_width, "y_max");

    // Sidelines: inside edge at y = +-80 ft, painted outward, covering the corners.
    for (i, sign) in [(0, -1.0), (1, 1.0)] {
        let m = marking(d, &format!("sideline#{i}"));
        assert_eq!(m.class, MarkingClass::Line);
        assert_eq!(m.label, "sideline");
        assert_eq!(m.ordinal, Some(i));
        assert_horizontal(
            m,
            sign * (HALF_WIDTH + l.boundary_width / 2.0),
            -(END_LINE_X + l.boundary_width),
            END_LINE_X + l.boundary_width,
            l.boundary_width,
        );
        let m = marking(d, &format!("end_line#{i}"));
        assert_eq!(m.ordinal, Some(i));
        assert_vertical(
            m,
            sign * (END_LINE_X + l.boundary_width / 2.0),
            -HALF_WIDTH,
            HALF_WIDTH,
            l.boundary_width,
        );
        // Goal-line stripe entirely in the end zone: plane at +-50 yd.
        let m = marking(d, &format!("goal_line#{i}"));
        assert_eq!(m.label, "goal_line");
        assert_eq!(m.ordinal, Some(i));
        assert_vertical(
            m,
            sign * (GOAL_LINE_X + l.goal_line_width / 2.0),
            -(HALF_WIDTH - l.yard_line_inset),
            HALF_WIDTH - l.yard_line_inset,
            l.goal_line_width,
        );
    }
    // Yard lines every 5 yd from -45 to 45 yd, ordinal = yards from the -x goal line.
    assert_eq!(family_count(d, "yard_line"), 19);
    for k in 0..19 {
        let m = marking(d, &format!("yard_line#{k}"));
        assert_eq!(m.class, MarkingClass::Line);
        assert_eq!(m.label, "yard_line");
        assert_eq!(m.ordinal, Some(5 * (k + 1)));
        assert_vertical(
            m,
            (-45.0 + 5.0 * f64::from(k)) * YD,
            -(HALF_WIDTH - l.yard_line_inset),
            HALF_WIDTH - l.yard_line_inset,
            4.0 * IN,
        );
    }
    // Numerals: one box per numeral, every 10 yd from -40 to 40 yd.
    assert_eq!(family_count(d, "numeral_near"), 9);
    assert_eq!(family_count(d, "numeral_far"), 9);
    for k in 0..9 {
        let x = (-40.0 + 10.0 * f64::from(k)) * YD;
        let half_span = DIGIT_WIDTH + NUMERAL_GAP / 2.0;
        let near = marking(d, &format!("numeral_near#{k}"));
        assert_eq!(near.class, MarkingClass::Glyph);
        assert_eq!(near.label, "numeral");
        assert_eq!(near.ordinal, Some(10 * (k + 1)));
        let (x0, x1, y0, y1) = bbox(polygon(near));
        assert_close(x0, x - half_span, "numeral x_min");
        assert_close(x1, x + half_span, "numeral x_max");
        assert_close(y0, -HALF_WIDTH + l.numeral_near_edge, "near numeral bottom");
        assert_close(y1, -HALF_WIDTH + l.numeral_far_edge, "near numeral top");
        let far = marking(d, &format!("numeral_far#{k}"));
        let (_, _, y0, y1) = bbox(polygon(far));
        assert_close(y0, HALF_WIDTH - l.numeral_far_edge, "far numeral top");
        assert_close(y1, HALF_WIDTH - l.numeral_near_edge, "far numeral bottom");
        assert!(
            crate::sport::layout::signed_area_x2(polygon(far)) > 0.0,
            "CCW"
        );
    }
    // Every marking inside the extent, ids unique.
    let mut ids = HashSet::new();
    for m in d.markings() {
        assert!(ids.insert(m.id.clone()), "duplicate id {}", m.id);
        let pts: Vec<SurfacePoint> = match &m.geometry {
            MarkingGeometry::Stripe { a, b, .. } => vec![*a, *b],
            MarkingGeometry::Polygon { vertices } => vertices.clone(),
            // M2-08 step C: no preset emits arcs yet; nothing to locate.
            MarkingGeometry::Arc { .. } => Vec::new(),
        };
        for p in pts {
            assert!(
                p.x >= e.x_min_m - 1e-9
                    && p.x <= e.x_max_m + 1e-9
                    && p.y >= e.y_min_m - 1e-9
                    && p.y <= e.y_max_m + 1e-9,
                "{} point {p:?} outside the extent",
                m.id
            );
        }
    }
    // Field model: sport id and revision pass through.
    let fm = d.field_model(SurfaceModel::Flat, 7);
    assert_eq!(fm.sport, d.id());
    assert_eq!(fm.venue_revision, 7);
    assert_eq!(fm.markings.len(), d.markings().len());
    assert_eq!(fm.extent, e);
}

/// One-yard hash marks and sideline ticks (NCAA and NFL): 80 per side, at
/// every yard except multiples of five, as vertical stripes.
fn yard_hashes(d: &SportDefinition, hash_in: f64, hash_len: f64, tick_in: f64, tick_len: f64) {
    for fam in ["hash_near", "hash_far", "tick_near", "tick_far"] {
        assert_eq!(family_count(d, fam), 80, "{fam}");
    }
    let mut yards: Vec<i32> = Vec::new();
    for i in 0..20 {
        for j in 0..4 {
            let yard = 5 * i + j + 1;
            yards.push(yard);
            let x = -GOAL_LINE_X + f64::from(yard) * YD;
            let m = marking(d, &format!("hash_near#{i}.{j}"));
            assert_eq!(m.class, MarkingClass::ShortMark);
            assert_eq!(m.label, "hash");
            assert_eq!(m.ordinal, Some(yard));
            // Inbound edge at hash_in from the sideline, outbound edge hash_len further out.
            assert_vertical(
                m,
                x,
                -HALF_WIDTH + hash_in - hash_len,
                -HALF_WIDTH + hash_in,
                4.0 * IN,
            );
            let m = marking(d, &format!("hash_far#{i}.{j}"));
            assert_vertical(
                m,
                x,
                HALF_WIDTH - hash_in,
                HALF_WIDTH - hash_in + hash_len,
                4.0 * IN,
            );
            let m = marking(d, &format!("tick_near#{i}.{j}"));
            assert_eq!(m.label, "sideline_tick");
            assert_eq!(m.ordinal, Some(yard));
            assert_vertical(
                m,
                x,
                -HALF_WIDTH + tick_in,
                -HALF_WIDTH + tick_in + tick_len,
                4.0 * IN,
            );
            let m = marking(d, &format!("tick_far#{i}.{j}"));
            assert_vertical(
                m,
                x,
                HALF_WIDTH - tick_in - tick_len,
                HALF_WIDTH - tick_in,
                4.0 * IN,
            );
        }
    }
    assert!(yards.iter().all(|y| y % 5 != 0 && (1..=99).contains(y)));
    assert_eq!(yards.len(), 80);
}

#[test]
fn ncaa_layout() {
    let d = ncaa();
    assert_eq!(d.id(), "football-ncaa");
    assert_eq!(d.sources().len(), 1);
    assert_eq!(d.sources()[0].id, "ncaa-2026");
    let l = Layout {
        goal_line_width: 4.0 * IN,
        boundary_width: 4.0 * IN,
        yard_line_inset: 0.0,
        // Tops 9 yd from the sideline, 6 ft tall: the box spans 21..27 ft.
        numeral_near_edge: 9.0 * YD - 6.0 * FT,
        numeral_far_edge: 9.0 * YD,
    };
    common_layout(&d, &l);
    // Hash marks: inbound edge 60 ft from the sideline, 24 in long; ticks 24 in
    // from 4 in inside the sideline.
    yard_hashes(&d, 60.0 * FT, 24.0 * IN, 4.0 * IN, 24.0 * IN);
    assert_eq!(d.markings().len(), 363);
    assert_eq!(d.families().len(), 10);
    assert!(
        d.markings()
            .iter()
            .all(|m| m.label != "arrow" && m.label != "try_mark")
    );
    // 40 ft between the inbound edges of the two hashes.
    let (a, _, _) = stripe(marking(&d, "hash_near#0.0"));
    let (c, _, _) = stripe(marking(&d, "hash_far#0.0"));
    let near_in = a.y.max(stripe(marking(&d, "hash_near#0.0")).1.y);
    let far_in = c.y.min(stripe(marking(&d, "hash_far#0.0")).1.y);
    assert_close(far_in - near_in, 40.0 * FT, "hash gap");
}

#[test]
fn nfl_layout() {
    let d = nfl();
    assert_eq!(d.id(), "football-nfl");
    let l = Layout {
        goal_line_width: 8.0 * IN,
        boundary_width: 6.0 * FT,
        yard_line_inset: 8.0 * IN,
        // Bottoms 12 yd from the sideline, 2 yd tall: the box spans 36..42 ft.
        numeral_near_edge: 12.0 * YD,
        numeral_far_edge: 12.0 * YD + 2.0 * YD,
    };
    common_layout(&d, &l);
    // Hashes: inbound edge 70 ft 9 in from the sideline, 2 ft long; ticks 2 ft
    // starting 8 in from the border.
    yard_hashes(&d, 70.0 * FT + 9.0 * IN, 2.0 * FT, 8.0 * IN, 2.0 * FT);
    // 18 ft 6 in between the inbound edges.
    let near_in = stripe(marking(&d, "hash_near#3.1")).1.y;
    let far_in = stripe(marking(&d, "hash_far#3.1")).0.y;
    assert_close(far_in - near_in, 18.0 * FT + 6.0 * IN, "hash gap");
    // Try marks: 1 yd along y centred on y = 0, 2 yd into the field from each goal line.
    assert_eq!(family_count(&d, "try_mark"), 2);
    for (i, sign) in [(0, -1.0), (1, 1.0)] {
        let m = marking(&d, &format!("try_mark#{i}"));
        assert_eq!(m.class, MarkingClass::ShortMark);
        assert_eq!(m.ordinal, Some(i));
        assert_vertical(
            m,
            sign * (GOAL_LINE_X - 2.0 * YD),
            -0.5 * YD,
            0.5 * YD,
            4.0 * IN,
        );
    }
    // Arrows: 8 per side (none at the 50).
    assert_eq!(family_count(&d, "arrow_near"), 8);
    assert_eq!(family_count(&d, "arrow_far"), 8);
    assert!(d.markings().iter().all(|m| m.id != "arrow_near#4"));
    // One hand-computed arrow: near side, the 10 at x = -40 yd, pointing to -x.
    let m = marking(&d, "arrow_near#0");
    assert_eq!(m.class, MarkingClass::Glyph);
    assert_eq!(m.label, "arrow");
    assert_eq!(m.ordinal, Some(10));
    let pts = polygon(m);
    assert_eq!(pts.len(), 3);
    let x_line = -40.0 * YD;
    let numeral_top = -HALF_WIDTH + 12.0 * YD + 2.0 * YD;
    // Base: 6 in goalward of the box's goalward edge (box half-span 4 ft + 6 in: two digits, one 1 ft gap),
    // 18 in long, starting 15 in below the top (toward the near sideline).
    let base_x = x_line - (DIGIT_WIDTH + NUMERAL_GAP / 2.0 + 6.0 * IN);
    let base_hi = numeral_top - 15.0 * IN;
    let base_lo = base_hi - 18.0 * IN;
    let apex = SurfacePoint {
        x: base_x - (36.0f64 * 36.0 - 9.0 * 9.0).sqrt() * IN,
        y: (base_hi + base_lo) / 2.0,
    };
    let want = [
        SurfacePoint {
            x: base_x,
            y: base_hi,
        },
        SurfacePoint {
            x: base_x,
            y: base_lo,
        },
        apex,
    ];
    for w in &want {
        assert!(
            pts.iter().any(|p| close(p.x, w.x) && close(p.y, w.y)),
            "arrow vertex {w:?} missing from {pts:?}"
        );
    }
    assert!(
        crate::sport::layout::signed_area_x2(pts) > 0.0,
        "arrow is CCW"
    );
    // Both 36 in sides.
    for p in pts.iter().filter(|p| close(p.x, base_x)) {
        let side = ((p.x - apex.x).powi(2) + (p.y - apex.y).powi(2)).sqrt();
        assert_close(side, 36.0 * IN, "arrow side");
    }
    // A far-side arrow on the +x half points to +x.
    let far = polygon(marking(&d, "arrow_far#8"));
    let (x0, x1, y0, y1) = bbox(far);
    let x_line = 40.0 * YD;
    assert_close(
        x0,
        x_line + DIGIT_WIDTH + NUMERAL_GAP / 2.0 + 6.0 * IN,
        "far arrow base x",
    );
    assert_close(
        x1,
        x0 + (36.0f64 * 36.0 - 9.0 * 9.0).sqrt() * IN,
        "far arrow apex x",
    );
    assert_close(
        y0,
        HALF_WIDTH - 14.0 * YD + 15.0 * IN,
        "far arrow base start",
    );
    assert_close(y1, y0 + 18.0 * IN, "far arrow base end");
    assert_eq!(d.markings().len(), 381);
    assert_eq!(d.families().len(), 13);
}

#[test]
fn nfhs_layout() {
    let d = nfhs();
    assert_eq!(d.id(), "football-nfhs");
    let l = Layout {
        goal_line_width: 4.0 * IN,
        boundary_width: 4.0 * IN,
        yard_line_inset: 4.0 * IN,
        numeral_near_edge: 9.0 * YD - 6.0 * FT,
        numeral_far_edge: 9.0 * YD,
    };
    common_layout(&d, &l);
    // Hash marks 53 ft 4 in from each sideline, 24 in along x bisected by
    // each five-yard line, 4 in wide; no one-yard hashes, no ticks.
    assert_eq!(family_count(&d, "hash_near"), 19);
    assert_eq!(family_count(&d, "hash_far"), 19);
    assert!(d.families().iter().all(|f| !f.id.starts_with("tick")));
    assert!(
        d.markings()
            .iter()
            .all(|m| m.label != "sideline_tick" && m.label != "arrow")
    );
    let hash_y = 53.0 * FT + 4.0 * IN;
    for k in 0..19 {
        let x = (-45.0 + 5.0 * f64::from(k)) * YD;
        let m = marking(&d, &format!("hash_near#{k}"));
        assert_eq!(m.class, MarkingClass::ShortMark);
        assert_eq!(m.label, "hash");
        assert_eq!(m.ordinal, Some(5 * (k + 1)));
        assert_horizontal(
            m,
            -HALF_WIDTH + hash_y,
            x - 12.0 * IN,
            x + 12.0 * IN,
            4.0 * IN,
        );
        let m = marking(&d, &format!("hash_far#{k}"));
        assert_horizontal(
            m,
            HALF_WIDTH - hash_y,
            x - 12.0 * IN,
            x + 12.0 * IN,
            4.0 * IN,
        );
    }
    // The hashes divide the width in thirds.
    assert_close(
        HALF_WIDTH - hash_y - (-HALF_WIDTH + hash_y),
        hash_y,
        "thirds",
    );
    // Try marks: 24 in along y, 3 yd from each goal line.
    for (i, sign) in [(0, -1.0), (1, 1.0)] {
        let m = marking(&d, &format!("try_mark#{i}"));
        assert_vertical(
            m,
            sign * (GOAL_LINE_X - 3.0 * YD),
            -12.0 * IN,
            12.0 * IN,
            4.0 * IN,
        );
    }
    assert_eq!(d.markings().len(), 83);
    assert_eq!(d.families().len(), 9);
}

#[test]
fn football_rules_sections_are_identical() {
    let marker = "# ---- game rules (identical in every football preset; a test checks it) ----\n";
    let tail = |text: &str| -> String {
        let at = text.find(marker).expect("rules marker");
        text[at..].to_owned()
    };
    let t = tail(NCAA);
    assert!(t.contains("[enums]") && t.contains("[state.") && t.contains("[derived]"));
    assert!(t.contains("[[graphic]]") && t.contains("[[action]]"));
    assert_eq!(tail(NFL), t, "NFL rules differ from NCAA");
    assert_eq!(tail(NFHS), t, "NFHS rules differ from NCAA");
    // Nothing rule-like before the marker.
    for text in [NCAA, NFL, NFHS] {
        let head = &text[..text.find(marker).unwrap()];
        assert!(
            !head.contains("[[graphic]]")
                && !head.contains("[derived]")
                && !head.contains("[state.")
        );
    }
    // The three loaded definitions agree on the rules too.
    let (a, b, c) = (ncaa(), nfl(), nfhs());
    type Names = (Vec<String>, Vec<String>, Vec<String>, Vec<(u32, String)>);
    let names = |d: &SportDefinition| -> Names {
        (
            d.state_names().map(str::to_owned).collect(),
            d.derived_names().map(str::to_owned).collect(),
            d.actions().map(|a| a.name).collect(),
            d.graphic_templates()
                .map(|(i, n)| (i.0, n.to_owned()))
                .collect(),
        )
    };
    assert_eq!(names(&a), names(&b));
    assert_eq!(names(&a), names(&c));
    assert_eq!(a.initial_state(), b.initial_state());
    assert_eq!(a.initial_state(), c.initial_state());
}

#[test]
fn constants_carry_their_basis_and_citations() {
    for d in [ncaa(), nfl(), nfhs()] {
        let literal: Vec<&ConstantInfo> = d.constants().iter().filter(|c| c.literal).collect();
        assert!(
            literal.len() >= 15,
            "{}: {} literal constants",
            d.id(),
            literal.len()
        );
        for c in &literal {
            let basis = c
                .basis
                .unwrap_or_else(|| panic!("{}: {} has no basis", d.id(), c.name));
            match basis {
                Basis::Choice => assert!(c.note.is_some(), "{}: choice without note", c.name),
                _ => {
                    let cite = c
                        .cite
                        .as_ref()
                        .unwrap_or_else(|| panic!("{} has no citation", c.name));
                    assert_eq!(cite.source, d.sources()[0].id);
                    assert!(!cite.rule.is_empty());
                }
            }
        }
        // Derived constants have no basis of their own.
        let derived: Vec<&ConstantInfo> = d.constants().iter().filter(|c| !c.literal).collect();
        assert!(derived.iter().any(|c| c.name == "end_line_x"));
        assert!(derived.iter().all(|c| c.basis.is_none()));
        let gl = d
            .constants()
            .iter()
            .find(|c| c.name == "goal_line_x")
            .unwrap();
        assert_eq!(gl.value, Value::Length(50.0 * YD));
        assert_eq!(
            d.units(),
            &[
                ("yd".to_owned(), 0.9144),
                ("ft".to_owned(), 0.3048),
                ("in".to_owned(), 0.0254)
            ]
        );
    }
    // numeral_gap is the inferred placeholder in all three.
    for d in [ncaa(), nfl(), nfhs()] {
        let g = d
            .constants()
            .iter()
            .find(|c| c.name == "numeral_gap")
            .unwrap();
        assert_eq!(g.basis, Some(Basis::Inferred));
        assert_eq!(g.value, Value::Length(1.0 * FT));
    }
}

#[test]
fn toy_layout() {
    let d = toy();
    assert_eq!(d.id(), "toy-lanes");
    assert_eq!(d.markings().len(), 15);
    assert_eq!(family_count(&d, "lane_line"), 9);
    assert_eq!(family_count(&d, "boundary"), 4);
    assert_eq!(family_count(&d, "ring"), 2);
    for k in 0..9 {
        let m = marking(&d, &format!("lane_line#{k}"));
        assert_vertical(m, -20.0 + 4.0 * f64::from(k + 1), -10.0, 10.0, 0.05);
        assert_eq!(m.ordinal, Some(k + 1));
    }
    assert_horizontal(marking(&d, "boundary#0"), -10.025, -20.05, 20.05, 0.05);
    assert_horizontal(marking(&d, "boundary#1"), 10.025, -20.05, 20.05, 0.05);
    assert_vertical(marking(&d, "boundary#2"), -20.025, -10.0, 10.0, 0.05);
    assert_vertical(marking(&d, "boundary#3"), 20.025, -10.0, 10.0, 0.05);
    // The centre ring and the end half circle (M2-08), stored normalised.
    let ring = marking(&d, "ring#0");
    assert_eq!(ring.class, MarkingClass::Line);
    assert_eq!(ring.label, "ring");
    assert_eq!(ring.ordinal, Some(1));
    match &ring.geometry {
        MarkingGeometry::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => {
            assert_eq!((centre.x, centre.y), (0.0, 0.0));
            assert_eq!(*radius_m, 3.0);
            assert_eq!(*start_rad, 0.0);
            assert_eq!(*sweep_rad, std::f64::consts::TAU);
            assert_close(*width_m, 0.05, "ring width");
        }
        other => panic!("ring#0 is not an arc: {other:?}"),
    }
    let band = ring.geometry.arc_band().unwrap().unwrap();
    assert!(band.is_full());
    let half = marking(&d, "ring#1");
    assert_eq!(half.ordinal, Some(2));
    let band = half.geometry.arc_band().unwrap().unwrap();
    assert_eq!((band.centre.x, band.centre.y), (-20.0, 0.0));
    assert_eq!(band.radius_m, 2.5);
    assert_eq!(band.start_rad, -std::f64::consts::FRAC_PI_2);
    assert_eq!(band.sweep_rad, std::f64::consts::PI);
    assert!(!band.is_full());
    // It opens into the field: the +x axis is inside, the -x axis is not.
    assert!(band.contains_angle(0.0));
    assert!(!band.contains_angle(std::f64::consts::PI));
    let b = band.bounds();
    assert_close(b.x_min_m, -20.0, "half circle x_min: the end caps");
    assert_close(b.y_min_m, -2.525, "half circle y_min");
    assert_close(b.y_max_m, 2.525, "half circle y_max");
    assert_close(b.x_max_m, -17.475, "half circle x_max");
    let e = d.extent();
    assert_close(e.x_min_m, -20.05, "toy x_min");
    assert_close(e.y_max_m, 10.05, "toy y_max");
    assert_eq!(d.enums().count(), 0);
}

/// FNV-1a 64-bit over the canonical byte encoding of a [`FieldModel`]
/// (M2-08 micro-step A1). Any change to a preset's field model changes the
/// digest and must be reviewed as an intentional spec change.
struct Fnv(u64);

impl Fnv {
    fn bytes(&mut self, b: &[u8]) {
        for &x in b {
            self.0 ^= u64::from(x);
            self.0 = self.0.wrapping_mul(0x1000_0000_01b3);
        }
    }

    fn f(&mut self, v: f64) {
        self.bytes(&v.to_bits().to_le_bytes());
    }
}

fn field_model_digest(d: &SportDefinition) -> u64 {
    let fm = d.field_model(SurfaceModel::Flat, 0);
    let mut h = Fnv(0xcbf2_9ce4_8422_2325);
    h.bytes(fm.sport.as_bytes());
    h.bytes(&[0xFF]);
    h.bytes(&fm.venue_revision.to_le_bytes());
    h.f(fm.extent.x_min_m);
    h.f(fm.extent.x_max_m);
    h.f(fm.extent.y_min_m);
    h.f(fm.extent.y_max_m);
    match &fm.surface {
        SurfaceModel::Flat => h.bytes(&[0]),
        SurfaceModel::Crown(c) => {
            h.bytes(&[1]);
            h.f(c.crown_height_m);
            h.f(c.half_width_m);
        }
        SurfaceModel::Grid(g) => {
            h.bytes(&[2]);
            h.f(g.origin.x);
            h.f(g.origin.y);
            h.f(g.spacing_x_m);
            h.f(g.spacing_y_m);
            h.bytes(&g.nodes_x.to_le_bytes());
            h.bytes(&g.nodes_y.to_le_bytes());
            for &z in &g.heights_m {
                h.f(z);
            }
        }
    }
    h.bytes(&(fm.markings.len() as u64).to_le_bytes());
    for m in &fm.markings {
        h.bytes(m.id.as_bytes());
        h.bytes(&[0xFF]);
        let class = match m.class {
            MarkingClass::Line => 0u8,
            MarkingClass::ShortMark => 1,
            MarkingClass::Glyph => 2,
            MarkingClass::Region => 3,
        };
        h.bytes(&[class]);
        h.bytes(m.label.as_bytes());
        h.bytes(&[0xFF]);
        match m.ordinal {
            None => h.bytes(&[0]),
            Some(o) => {
                h.bytes(&[1]);
                h.bytes(&o.to_le_bytes());
            }
        }
        match &m.geometry {
            MarkingGeometry::Stripe { a, b, width_m } => {
                h.bytes(&[0]);
                h.f(a.x);
                h.f(a.y);
                h.f(b.x);
                h.f(b.y);
                h.f(*width_m);
            }
            MarkingGeometry::Polygon { vertices } => {
                h.bytes(&[1]);
                h.bytes(&(vertices.len() as u64).to_le_bytes());
                for p in vertices {
                    h.f(p.x);
                    h.f(p.y);
                }
            }
            // M2-08 step C: presets emit no arcs, so the golden digests are unchanged.
            MarkingGeometry::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            } => {
                h.bytes(&[2]);
                h.f(centre.x);
                h.f(centre.y);
                h.f(*radius_m);
                h.f(*start_rad);
                h.f(*sweep_rad);
                h.f(*width_m);
            }
        }
    }
    h.0
}

const GOLDEN_NCAA: u64 = 0x5395_c6fd_4b1c_4867;
const GOLDEN_NFL: u64 = 0x4c17_4e8b_6f83_0578;
const GOLDEN_NFHS: u64 = 0x7da7_57a8_40d7_3103;

#[test]
fn football_presets_field_models_are_golden() {
    let digest = field_model_digest(&ncaa());
    assert_eq!(
        digest, GOLDEN_NCAA,
        "football-ncaa field model digest {digest:#018x}"
    );
    let digest = field_model_digest(&nfl());
    assert_eq!(
        digest, GOLDEN_NFL,
        "football-nfl field model digest {digest:#018x}"
    );
    let digest = field_model_digest(&nfhs());
    assert_eq!(
        digest, GOLDEN_NFHS,
        "football-nfhs field model digest {digest:#018x}"
    );
}
