//! Scenario tests of the game rules: state, derived values, actions and the
//! fail-closed graphics build (docs/SPEC.md §9.3).

use super::*;
use crate::scene::{Anchor, Graphic, Plane, Shape};
use std::collections::BTreeSet;

fn len(v: &Value) -> f64 {
    match v {
        Value::Length(x) => *x,
        other => panic!("not a length: {other:?}"),
    }
}

fn num(v: &Value) -> f64 {
    match v {
        Value::Number(x) => *x,
        other => panic!("not a number: {other:?}"),
    }
}

fn graphic(b: &GraphicsBuild, id: u32) -> &Graphic {
    b.graphics
        .iter()
        .find(|g| g.id.0 == id)
        .unwrap_or_else(|| panic!("graphic {id} missing: {b:?}"))
}

fn has(b: &GraphicsBuild, id: u32) -> bool {
    b.graphics.iter().any(|g| g.id.0 == id)
}

fn stripe_x(g: &Graphic) -> f64 {
    match &g.shape {
        Shape::Stripe { a, b, .. } => {
            assert_close(a.x, b.x, "stripe is across the field");
            a.x
        }
        other => panic!("not a stripe: {other:?}"),
    }
}

fn colour(g: &Graphic) -> (f32, f32, f32) {
    (g.style.colour.r, g.style.colour.g, g.style.colour.b)
}

fn none() -> BTreeSet<GraphicId> {
    BTreeSet::new()
}

fn yd(v: f64) -> Value {
    Value::Length(v * YD)
}

#[test]
fn initial_state_and_graphics() {
    let d = ncaa();
    let s = d.initial_state();
    assert_eq!(len(s.get("ball_spot").unwrap()), -25.0 * YD);
    assert_eq!(len(s.get("line_to_gain").unwrap()), -15.0 * YD);
    assert_eq!(num(s.get("down").unwrap()), 1.0);
    assert_eq!(
        s.get("attack").unwrap(),
        &Value::Enum(EnumValue::new("direction", "plus_x"))
    );
    assert_eq!(
        s.iter().map(|(n, _)| n).collect::<Vec<_>>(),
        ["ball_spot", "line_to_gain", "down", "attack"]
    );
    assert_eq!(
        d.state_names().collect::<Vec<_>>(),
        ["ball_spot", "line_to_gain", "down", "attack"]
    );
    assert_eq!(len(&d.derived(&s, "distance").unwrap()), 10.0 * YD);
    assert_eq!(len(&d.derived(&s, "to_goal").unwrap()), 75.0 * YD);
    assert_eq!(d.derived(&s, "goal_to_go").unwrap(), Value::Bool(false));
    assert_eq!(d.derived(&s, "red_zone").unwrap(), Value::Bool(false));
    assert_eq!(
        d.derived(&s, "nothing"),
        Err(EvalError::UnknownDerived("nothing".into()))
    );

    let b = d.graphics(&s, &none());
    assert!(b.failures.is_empty(), "{:?}", b.failures);
    assert_eq!(
        b.graphics.len(),
        2,
        "scrimmage and line to gain, no red zone"
    );
    let los = graphic(&b, 1);
    assert_close(stripe_x(los), -25.0 * YD, "scrimmage x");
    assert_eq!(colour(los), (0.10, 0.35, 0.95));
    assert_eq!(los.plane, Plane::UnderForeground);
    assert_eq!(los.take_fade_frames, 6);
    assert_eq!(los.style.opacity, 0.85);
    assert_eq!(los.style.texture_through, 0.3);
    assert_eq!(los.style.edge_px, 1.0);
    assert!(!los.taken);
    assert_eq!(
        los.anchor,
        Anchor::Field {
            origin: Default::default(),
            heading_rad: 0.0,
            surface: Default::default(),
        }
    );
    match &los.shape {
        Shape::Stripe { a, b, width_m } => {
            assert_close(a.y, -80.0 * FT, "stripe spans the width");
            assert_close(b.y, 80.0 * FT, "stripe spans the width");
            assert_close(*width_m, 6.0 * IN, "stripe width");
        }
        other => panic!("{other:?}"),
    }
    let ltg = graphic(&b, 2);
    assert_close(stripe_x(ltg), -15.0 * YD, "line to gain x");
    assert_eq!(colour(ltg), (1.0, 0.85, 0.0), "yellow on first down");
    assert!(!has(&b, 3));
    assert_eq!(
        d.graphic_templates().collect::<Vec<_>>(),
        [
            (GraphicId(1), "line_of_scrimmage"),
            (GraphicId(2), "line_to_gain"),
            (GraphicId(3), "red_zone_tint")
        ]
    );
}

#[test]
fn first_down_near_the_goal_is_goal_to_go() {
    let d = nfl();
    let s = d.initial_state();
    let s = d.apply(&s, "set_ball", &[("spot", yd(45.0))]).unwrap();
    let s = d.apply(&s, "first_down", &[]).unwrap();
    assert_eq!(len(s.get("line_to_gain").unwrap()), 50.0 * YD);
    assert_eq!(num(s.get("down").unwrap()), 1.0);
    assert_eq!(d.derived(&s, "goal_to_go").unwrap(), Value::Bool(true));
    assert_close(
        len(&d.derived(&s, "distance").unwrap()),
        5.0 * YD,
        "distance",
    );
    let b = d.graphics(&s, &none());
    assert!(b.failures.is_empty(), "{:?}", b.failures);
    assert!(
        has(&b, 1) && !has(&b, 2),
        "line to gain omitted on goal to go: {b:?}"
    );
    assert!(has(&b, 3), "inside the 20: red zone tint");
    // A normal first down from midfield: ten yards.
    let s = d
        .apply(&d.initial_state(), "set_ball", &[("spot", yd(0.0))])
        .unwrap();
    let s = d.apply(&s, "first_down", &[]).unwrap();
    assert_eq!(len(s.get("line_to_gain").unwrap()), 10.0 * YD);
}

#[test]
fn fourth_down_turns_the_line_red() {
    let d = ncaa();
    let mut s = d.initial_state();
    for want in [2.0, 3.0, 4.0] {
        s = d.apply(&s, "next_down", &[]).unwrap();
        assert_eq!(num(s.get("down").unwrap()), want);
    }
    assert_eq!(d.derived(&s, "fourth_down").unwrap(), Value::Bool(true));
    let b = d.graphics(&s, &none());
    assert_eq!(colour(graphic(&b, 2)), (0.90, 0.10, 0.10));
    // next_down on fourth down is refused and the state is unchanged.
    let r = d.apply(&s, "next_down", &[]);
    assert_eq!(
        r,
        Err(ActionError::Refused {
            action: "next_down".into()
        })
    );
    assert_eq!(num(s.get("down").unwrap()), 4.0);
    // set_down checks its parameter.
    let s2 = d
        .apply(&s, "set_down", &[("value", Value::Number(2.0))])
        .unwrap();
    assert_eq!(num(s2.get("down").unwrap()), 2.0);
    assert_eq!(
        colour(graphic(&d.graphics(&s2, &none()), 2)),
        (1.0, 0.85, 0.0)
    );
    assert!(matches!(
        d.apply(&s, "set_down", &[("value", Value::Number(2.5))]),
        Err(ActionError::Parameter {
            error: StateError::NotInteger { .. },
            ..
        })
    ));
    assert!(matches!(
        d.apply(&s, "set_down", &[("value", Value::Number(5.0))]),
        Err(ActionError::Parameter {
            error: StateError::OutOfRange { .. },
            ..
        })
    ));
    assert!(matches!(
        d.apply(&s, "set_down", &[("value", yd(2.0))]),
        Err(ActionError::Parameter {
            error: StateError::Type { .. },
            ..
        })
    ));
}

#[test]
fn red_zone_tint_in_both_directions() {
    let d = nfhs();
    let s = d.initial_state();
    assert!(!has(&d.graphics(&s, &none()), 3));
    let s = d.apply(&s, "set_ball", &[("spot", yd(31.0))]).unwrap();
    assert_eq!(d.derived(&s, "red_zone").unwrap(), Value::Bool(true));
    let b = d.graphics(&s, &none());
    let tint = graphic(&b, 3);
    assert_eq!(colour(tint), (0.90, 0.10, 0.10));
    assert_eq!(tint.style.opacity, 0.25);
    match &tint.shape {
        Shape::Area { vertices, .. } => {
            assert_eq!(vertices.len(), 4);
            let xs: Vec<f64> = vertices.iter().map(|p| p.x).collect();
            assert!(
                xs.iter().any(|x| close(*x, 30.0 * YD)) && xs.iter().any(|x| close(*x, 50.0 * YD))
            );
            assert!(crate::sport::layout::signed_area_x2(vertices) > 0.0, "CCW");
        }
        other => panic!("{other:?}"),
    }
    // Exactly at the 20: still red zone (<=).
    let s20 = d.apply(&s, "set_ball", &[("spot", yd(30.0))]).unwrap();
    assert!(has(&d.graphics(&s20, &none()), 3));
    let s21 = d.apply(&s, "set_ball", &[("spot", yd(29.0))]).unwrap();
    assert!(!has(&d.graphics(&s21, &none()), 3));

    // Flip the direction of attack: the goal is now at -x.
    let s = d.apply(&s, "flip_direction", &[]).unwrap();
    assert_eq!(
        s.get("attack").unwrap(),
        &Value::Enum(EnumValue::new("direction", "minus_x"))
    );
    assert_eq!(num(&d.derived(&s, "sign").unwrap()), -1.0);
    assert_eq!(len(&d.derived(&s, "goal_x").unwrap()), -50.0 * YD);
    assert!(
        !has(&d.graphics(&s, &none()), 3),
        "31 yd attacking -x is 81 yd out"
    );
    let s = d.apply(&s, "set_ball", &[("spot", yd(-35.0))]).unwrap();
    let b = d.graphics(&s, &none());
    let tint = graphic(&b, 3);
    match &tint.shape {
        Shape::Area { vertices, .. } => {
            let xs: Vec<f64> = vertices.iter().map(|p| p.x).collect();
            assert!(
                xs.iter().any(|x| close(*x, -30.0 * YD))
                    && xs.iter().any(|x| close(*x, -50.0 * YD))
            );
            assert!(
                crate::sport::layout::signed_area_x2(vertices) > 0.0,
                "CCW after mirroring"
            );
        }
        other => panic!("{other:?}"),
    }
    // Flip back.
    let s = d.apply(&s, "flip_direction", &[]).unwrap();
    assert_eq!(num(&d.derived(&s, "sign").unwrap()), 1.0);
}

#[test]
fn nudges_are_range_checked_and_leave_the_state_unchanged_on_error() {
    let d = ncaa();
    let s = d
        .apply(&d.initial_state(), "set_ball", &[("spot", yd(45.0))])
        .unwrap();
    // 45 + 10 = 55 yd: past the goal line, outside the variable's range.
    let r = d.apply(&s, "nudge_ball", &[("amount", yd(10.0))]);
    assert!(
        matches!(
            &r,
            Err(ActionError::Assign {
                variable,
                error: StateError::OutOfRange { .. }
            }) if variable == "ball_spot"
        ),
        "{r:?}"
    );
    assert_eq!(len(s.get("ball_spot").unwrap()), 45.0 * YD);
    // The parameter's own range.
    assert!(matches!(
        d.apply(&s, "nudge_ball", &[("amount", yd(10.5))]),
        Err(ActionError::Parameter { .. })
    ));
    // A legal nudge.
    let s2 = d.apply(&s, "nudge_ball", &[("amount", yd(-1.5))]).unwrap();
    assert_close(len(s2.get("ball_spot").unwrap()), 43.5 * YD, "nudged");
    assert_eq!(s2.get("line_to_gain"), s.get("line_to_gain"), "line stays");
    let s3 = d.apply(&s2, "nudge_line", &[("amount", yd(2.0))]).unwrap();
    assert_close(
        len(s3.get("line_to_gain").unwrap()),
        -13.0 * YD,
        "line nudged",
    );
    let s4 = d.apply(&s3, "set_line", &[("spot", yd(47.0))]).unwrap();
    assert_close(len(s4.get("line_to_gain").unwrap()), 47.0 * YD, "line set");
    // Parameter plumbing errors.
    assert_eq!(
        d.apply(&s, "nudge_ball", &[]),
        Err(ActionError::MissingParameter {
            action: "nudge_ball".into(),
            param: "amount".into()
        })
    );
    assert_eq!(
        d.apply(
            &s,
            "nudge_ball",
            &[("amount", yd(1.0)), ("amount", yd(1.0))]
        ),
        Err(ActionError::DuplicateParameter {
            action: "nudge_ball".into(),
            param: "amount".into()
        })
    );
    assert_eq!(
        d.apply(&s, "nudge_ball", &[("amount", yd(1.0)), ("x", yd(1.0))]),
        Err(ActionError::UnknownParameter {
            action: "nudge_ball".into(),
            param: "x".into()
        })
    );
    assert_eq!(
        d.apply(&s, "kick", &[]),
        Err(ActionError::UnknownAction("kick".into()))
    );
    // Every error has a message.
    for e in [
        ActionError::UnknownAction("a".into()),
        ActionError::Refused { action: "a".into() },
        ActionError::ForeignState,
        ActionError::Eval(EvalError::NonFinite {
            key: "k".into(),
            col: 3,
        }),
    ] {
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn with_value_checks_type_range_and_integer() {
    let d = nfl();
    let s = d.initial_state();
    let s2 = d.with_value(&s, "ball_spot", yd(12.0)).unwrap();
    assert_eq!(len(s2.get("ball_spot").unwrap()), 12.0 * YD);
    assert_eq!(
        d.with_value(&s, "ball_spot", Value::Number(1.0)),
        Err(StateError::Type {
            name: "ball_spot".into(),
            expected: ValueType::Length,
            found: ValueType::Number
        })
    );
    assert!(matches!(
        d.with_value(&s, "ball_spot", yd(50.5)),
        Err(StateError::OutOfRange { .. })
    ));
    assert!(matches!(
        d.with_value(&s, "down", Value::Number(1.5)),
        Err(StateError::NotInteger { .. })
    ));
    assert!(matches!(
        d.with_value(&s, "down", Value::Number(f64::NAN)),
        Err(StateError::NotFinite { .. })
    ));
    assert_eq!(
        d.with_value(&s, "nope", Value::Bool(true)),
        Err(StateError::UnknownVariable("nope".into()))
    );
    assert_eq!(
        d.with_value(&s, "attack", Value::Enum(EnumValue::new("direction", "up"))),
        Err(StateError::UnknownVariant {
            name: "attack".into(),
            variant: "up".into()
        })
    );
    assert!(matches!(
        d.with_value(
            &s,
            "attack",
            Value::Enum(EnumValue::new("colour", "plus_x"))
        ),
        Err(StateError::Type { .. })
    ));
    let s3 = d
        .with_value(
            &s,
            "attack",
            Value::Enum(EnumValue::new("direction", "minus_x")),
        )
        .unwrap();
    assert_eq!(num(&d.derived(&s3, "sign").unwrap()), -1.0);
    for e in [
        StateError::UnknownVariable("a".into()),
        StateError::OutOfRange {
            name: "a".into(),
            value: 1.0,
            min: None,
            max: Some(0.5),
        },
        StateError::ForeignState,
    ] {
        assert!(!e.to_string().is_empty());
    }
}

#[test]
fn taken_set_is_reflected() {
    let d = ncaa();
    let s = d.initial_state();
    let taken: BTreeSet<GraphicId> = [GraphicId(1)].into_iter().collect();
    let b = d.graphics(&s, &taken);
    assert!(graphic(&b, 1).taken);
    assert!(!graphic(&b, 2).taken);
    let all: BTreeSet<GraphicId> = d.graphic_templates().map(|(id, _)| id).collect();
    let b = d.graphics(&s, &all);
    assert!(b.graphics.iter().all(|g| g.taken));
}

#[test]
fn actions_are_listed_with_their_parameters() {
    let d = nfl();
    let actions: Vec<ActionInfo> = d.actions().collect();
    let names: Vec<&str> = actions.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "first_down",
            "next_down",
            "set_down",
            "set_ball",
            "nudge_ball",
            "set_line",
            "nudge_line",
            "flip_direction"
        ]
    );
    let nudge = &actions[4];
    assert_eq!(nudge.params.len(), 1);
    let p = &nudge.params[0];
    assert_eq!(p.name, "amount");
    assert_eq!(p.ty, ValueType::Length);
    assert!(!p.integer);
    assert_eq!(p.min, Some(yd(-10.0)));
    assert_eq!(p.max, Some(yd(10.0)));
    let set_down = &actions[2];
    assert_eq!(set_down.params[0].ty, ValueType::Number);
    assert!(set_down.params[0].integer);
    assert_eq!(set_down.params[0].min, Some(Value::Number(1.0)));
    assert!(actions[0].params.is_empty());
}

/// Ground rule graphics in a build (the toy also has plane graphics since
/// card MB-01).
fn ground(b: &GraphicsBuild) -> usize {
    b.graphics
        .iter()
        .filter(|g| g.surface() == Some(crate::field::SurfaceRef::Ground))
        .count()
}

#[test]
fn toy_sport_runs_with_no_code_change() {
    let d = toy();
    let s = d.initial_state();
    assert_eq!(s.get("marker"), Some(&Value::Length(0.0)));
    assert_eq!(s.get("zone_on"), Some(&Value::Bool(false)));
    let b = d.graphics(&s, &none());
    assert_eq!(ground(&b), 2, "marker line and marker arc");
    // Card MB-01: plus the wall outline, the bank stripe and the dais ring.
    assert_eq!(b.graphics.len() - ground(&b), 3, "the three plane graphics");
    assert!(b.failures.is_empty());
    assert_close(stripe_x(graphic(&b, 1)), 0.0, "marker at the centre");
    let (cx, cy, r, start, sweep, w) = arc_shape(graphic(&b, 3));
    assert_eq!((cx, cy, r), (0.0, 0.0, 2.0));
    assert_eq!(start, -std::f64::consts::FRAC_PI_2);
    assert_eq!(sweep, std::f64::consts::PI);
    assert_close(w, 0.1, "marker arc width");
    assert_eq!(colour(graphic(&b, 3)), (0.20, 0.85, 0.40));
    assert_eq!(graphic(&b, 3).plane, Plane::UnderForeground);
    assert_eq!(graphic(&b, 3).take_fade_frames, 4);
    let s = d.apply(&s, "toggle_zone", &[]).unwrap();
    assert_eq!(s.get("zone_on"), Some(&Value::Bool(true)));
    let b = d.graphics(&s, &none());
    assert_eq!(ground(&b), 3);
    match &graphic(&b, 2).shape {
        Shape::Area { vertices, .. } => {
            let (x0, x1) = vertices
                .iter()
                .fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), p| {
                    (lo.min(p.x), hi.max(p.x))
                });
            assert_close(x0, -20.0, "zone from the -x end");
            assert_close(x1, 0.0, "zone to the marker");
        }
        other => panic!("{other:?}"),
    }
    let s = d
        .apply(&s, "move_marker", &[("amount", Value::Length(3.5))])
        .unwrap();
    assert_eq!(s.get("marker"), Some(&Value::Length(3.5)));
    assert_eq!(
        arc_shape(graphic(&d.graphics(&s, &none()), 3)).0,
        3.5,
        "the arc follows the marker"
    );
    assert!(matches!(
        d.apply(&s, "move_marker", &[("amount", Value::Length(5.5))]),
        Err(ActionError::Parameter { .. })
    ));
    // Four moves of -5 m reach -16.5 m; a fifth would leave the range and is
    // refused with the state unchanged.
    let mut s = s;
    for _ in 0..4 {
        s = d
            .apply(&s, "move_marker", &[("amount", Value::Length(-5.0))])
            .unwrap();
    }
    assert_close(len(s.get("marker").unwrap()), -16.5, "marker");
    assert!(matches!(
        d.apply(&s, "move_marker", &[("amount", Value::Length(-5.0))]),
        Err(ActionError::Assign { .. })
    ));
    assert_close(len(s.get("marker").unwrap()), -16.5, "unchanged");
    assert_eq!(
        d.actions().map(|a| a.name).collect::<Vec<_>>(),
        ["move_marker", "toggle_zone"]
    );
}

#[test]
fn degenerate_area_fails_closed() {
    let d = toy();
    let s = d.initial_state();
    let s = d.apply(&s, "toggle_zone", &[]).unwrap();
    let s = d.with_value(&s, "marker", Value::Length(-20.0)).unwrap();
    let b = d.graphics(&s, &none());
    assert_eq!(ground(&b), 2, "marker line and marker arc only");
    assert!(has(&b, 1) && has(&b, 3) && !has(&b, 2));
    assert_eq!(b.failures.len(), 1);
    assert_eq!(b.failures[0].id, GraphicId(2));
    assert_eq!(b.failures[0].name, "zone");
    assert!(
        b.failures[0].message.contains("degenerate"),
        "{}",
        b.failures[0].message
    );
}

/// A sport with one arc graphic whose centre and radius come from state.
const ARC_SPORT: &str = r#"
format = "notele-sport"
schema_version = 1
id = "arc-rules"
name = "arc rules"

[[source]]
id = "s"
edition = "e"

[units]
m = 1.0

[constants]
w = { value = "0.5 m", basis = "choice", note = "test" }

[frame]
extent = { x_min = "-10 m", x_max = "10 m", y_min = "-5 m", y_max = "5 m" }

[state.cx]
type = "length"
min = "-10 m"
max = "10 m"
initial = "1 m"

[state.rad]
type = "length"
min = "0 m"
max = "5 m"
initial = "2 m"

[state.turns]
type = "number"
initial = 0.5

[[graphic]]
id = 1
name = "ring"
plane = "under_foreground"
visible = true
take_fade_frames = 4
shape = "arc"
centre = { x = "cx", y = "0 m" }
radius = "rad"
start = "pi / 2"
sweep = "-2 * pi * turns"
width = "w"
colour = [1, 1, 1]
opacity = 1
texture_through = 0
edge_px = 1
"#;

fn arc_shape(g: &Graphic) -> (f64, f64, f64, f64, f64, f64) {
    match &g.shape {
        Shape::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => (
            centre.x, centre.y, *radius_m, *start_rad, *sweep_rad, *width_m,
        ),
        other => panic!("not an arc: {other:?}"),
    }
}

#[test]
fn arc_graphic_follows_state_and_keeps_its_signed_sweep() {
    use std::f64::consts::{FRAC_PI_2, PI};
    let d = load("arc.toml", ARC_SPORT);
    let s = d.initial_state();
    let b = d.graphics(&s, &none());
    assert!(b.failures.is_empty(), "{:?}", b.failures);
    assert_eq!(b.graphics.len(), 1);
    let g = graphic(&b, 1);
    let (cx, cy, r, start, sweep, w) = arc_shape(g);
    assert_eq!((cx, cy, r, w), (1.0, 0.0, 2.0, 0.5));
    assert_eq!(start, FRAC_PI_2);
    assert_eq!(sweep, -PI, "the evaluated sign is kept in the scene");
    assert_eq!(
        g.anchor,
        Anchor::Field {
            origin: Default::default(),
            heading_rad: 0.0,
            surface: Default::default(),
        }
    );
    // The band accessor normalises it.
    let band = g.shape.arc_band().unwrap().unwrap();
    assert_eq!((band.start_rad, band.sweep_rad), (-FRAC_PI_2, PI));
    // State moves the centre.
    let s = d.with_value(&s, "cx", Value::Length(-3.0)).unwrap();
    let b = d.graphics(&s, &none());
    assert_eq!(arc_shape(graphic(&b, 1)).0, -3.0);
    // A full turn is allowed; more is not.
    let s1 = d.with_value(&s, "turns", Value::Number(-1.0)).unwrap();
    let b = d.graphics(&s1, &none());
    assert!(b.failures.is_empty(), "{:?}", b.failures);
    assert_eq!(arc_shape(graphic(&b, 1)).4, 2.0 * PI);
}

#[test]
fn arc_graphic_fails_closed() {
    let d = load("arc.toml", ARC_SPORT);
    let s = d.initial_state();
    // Radius too small for the width: omitted and listed.
    let s_small = d.with_value(&s, "rad", Value::Length(0.2)).unwrap();
    let b = d.graphics(&s_small, &none());
    assert!(b.graphics.is_empty(), "{b:?}");
    assert_eq!(b.failures.len(), 1);
    assert_eq!(b.failures[0].id, GraphicId(1));
    assert_eq!(b.failures[0].name, "ring");
    assert!(
        b.failures[0].message.contains("radius")
            && b.failures[0]
                .message
                .contains("radius = 0.2 m, sweep = -3.14")
            && b.failures[0].message.contains("graphic[0].radius"),
        "{}",
        b.failures[0].message
    );
    // Exactly half the width is also too small; just above is fine.
    let s_half = d.with_value(&s, "rad", Value::Length(0.25)).unwrap();
    assert_eq!(d.graphics(&s_half, &none()).failures.len(), 1);
    let s_ok = d.with_value(&s, "rad", Value::Length(0.26)).unwrap();
    assert!(d.graphics(&s_ok, &none()).failures.is_empty());
    // Zero sweep and more than a full turn.
    let s_zero = d.with_value(&s, "turns", Value::Number(0.0)).unwrap();
    let b = d.graphics(&s_zero, &none());
    assert!(b.graphics.is_empty());
    assert!(
        b.failures[0].message.contains("sweep"),
        "{}",
        b.failures[0].message
    );
    let s_over = d.with_value(&s, "turns", Value::Number(1.001)).unwrap();
    let b = d.graphics(&s_over, &none());
    assert!(b.graphics.is_empty());
    assert_eq!(b.failures.len(), 1);
}

#[test]
fn foreign_state_is_rejected() {
    let football = ncaa();
    let other = toy();
    let s = other.initial_state();
    assert_eq!(
        football.apply(&s, "first_down", &[]),
        Err(ActionError::ForeignState)
    );
    assert_eq!(
        football.with_value(&s, "down", Value::Number(1.0)),
        Err(StateError::ForeignState)
    );
    assert_eq!(football.derived(&s, "sign"), Err(EvalError::ForeignState));
    let b = football.graphics(&s, &none());
    assert!(b.graphics.is_empty());
    assert_eq!(b.failures.len(), 3);
}

#[test]
fn value_display_and_types() {
    assert_eq!(Value::Number(2.0).to_string(), "2");
    assert_eq!(Value::Length(0.5).to_string(), "0.5 m");
    assert_eq!(Value::Bool(true).to_string(), "true");
    assert_eq!(Value::Enum(EnumValue::new("d", "v")).to_string(), "d.v");
    assert_eq!(
        Value::Enum(EnumValue::new("d", "v")).value_type(),
        ValueType::Enum("d".into())
    );
    assert_eq!(ValueType::Enum("d".into()).to_string(), "enumeration d");
    assert_eq!(Basis::Inferred.to_string(), "inferred");
    assert_eq!(SCHEMA_VERSION, 2);
    assert_eq!(READ_SCHEMA_VERSIONS, [1, 2]);
    let d = toy();
    assert_eq!(d.name(), "Toy lanes (test sport)");
    assert!(d.description().unwrap().contains("T-ONE-ENGINE"));
    assert!(!d.initial_state().is_empty());
    assert_eq!(d.initial_state().len(), 2);
}
