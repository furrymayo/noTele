//! Sport schema 2 (card MB-01; docs/SPEC.md §4.1, §4.2, §9.3.1): surface
//! planes, families and graphics on them, `verify`, the outline shape, the
//! per-graphic limit and the frame convention, and the located errors for
//! each. Invented geometry, generic names.

use super::golden::{TOY_SCHEMA1, digest, graphics_digest};
use super::*;
use crate::field::digest::field_digest;
use crate::field::{MarkingGeometry, PlaneId, SurfaceRef};
use crate::scene::{Anchor, Plane, Shape};
use crate::sport::graphics::GraphicsFile;
use std::collections::BTreeSet;

const IN: f64 = 0.0254;

/// A schema-2 sport with a wall, a raised level face and a ramp, markings
/// on each, a ground family that is not verified, and rule graphics of
/// every shape on the planes.
const SPORT: &str = r#"
format = "notele-sport"
schema_version = 2
id = "planes-test"
name = "Planes test"

[[source]]
id = "invented"
edition = "invented"

[units]
m = 1.0
cm = 0.01
in = 0.0254

[constants]
half = { value = "10 m", basis = "choice", note = "test" }
wall_x = { value = "-8 m", basis = "choice", note = "test" }
ramp_tilt = { value = "0.157", basis = "choice", note = "about 9 degrees" }

[frame]
extent = { x_min = "-half", x_max = "half", y_min = "-half", y_max = "half" }
convention = "stated"
origin_note = "origin at an invented corner; +x toward the far end"

[gate]
wrong_limit = "4 in"

[[plane]]
id = "wall"
base_a = { x = "wall_x", y = "-3 m" }
base_b = { x = "wall_x", y = "3 m" }
base_z = "0 m"
tilt = "pi / 2"
v_min = "0 m"
v_max = "2 m"

[[plane]]
id = "deck"
base_a = { x = "4 m", y = "1 m" }
base_b = { x = "4 m", y = "-1 m" }
base_z = "25 cm"
tilt = 0
v_min = "0 m"
v_max = "1.5 m"

[[plane]]
id = "ramp"
base_a = { x = "7 m", y = "-1 m" }
base_b = { x = "7 m", y = "1 m" }
base_z = "0 m"
tilt = "ramp_tilt"
v_min = "0 m"
v_max = "1.5 m"

[[family]]
id = "ground_line"
label = "ground_line"
class = "line"
shape = "stripe"
a = { x = "0 m", y = "-half" }
b = { x = "0 m", y = "half" }
width = "5 cm"

[[family]]
id = "worn_box"
label = "worn_box"
class = "line"
verify = false
shape = "rect"
x_min = "1 m"
x_max = "2 m"
y_min = "-1 m"
y_max = "1 m"

[[family]]
id = "wall_edge"
label = "wall_edge"
class = "line"
surface = "wall"
shape = "stripe"
a = { x = "0 m", y = "1.9 m" }
b = { x = "6 m", y = "1.9 m" }
width = "5 cm"

[[family]]
id = "deck_mark"
label = "deck_mark"
class = "short_mark"
surface = "deck"
shape = "rect"
x_min = "0.7 m"
x_max = "1.3 m"
y_min = "0.2 m"
y_max = "0.35 m"

[state.box_height]
type = "length"
min = "0.5 m"
max = "1.8 m"
initial = "1.2 m"

[state.slide]
type = "length"
initial = "0 m"

[[graphic]]
id = 1
name = "wall_box"
plane = "over_all"
visible = true
take_fade_frames = 4
surface = "wall"
shape = "outline"
vertices = [
  { x = "2.5 m", y = "0.1 m" },
  { x = "3.5 m", y = "0.1 m" },
  { x = "3.5 m", y = "box_height" },
  { x = "2.5 m", y = "box_height" },
]
width = "2 cm"
wrong_limit = "2 in"
colour = [1, 1, 1]
opacity = 1
texture_through = 0
edge_px = 1

[[graphic]]
id = 2
name = "deck_stripe"
plane = "over_all"
visible = true
take_fade_frames = 4
surface = "deck"
anchor = { x = "1 m", y = "0.75 m", heading = "pi / 2" }
shape = "stripe"
a = { x = "-0.5 m", y = "0 m" }
b = { x = "0.5 m", y = "0 m" }
width = "4 cm"
colour = [1, 0, 0]
opacity = 1
texture_through = 0
edge_px = 1

[[graphic]]
id = 3
name = "ramp_arc"
plane = "over_all"
visible = true
take_fade_frames = 4
surface = "ramp"
shape = "arc"
centre = { x = "1 m", y = "0.7 m" }
radius = "0.4 m"
start = 0
sweep = "pi"
width = "5 cm"
colour = [0, 1, 0]
opacity = 1
texture_through = 0
edge_px = 1

[[graphic]]
id = 4
name = "ramp_area"
plane = "over_all"
visible = true
take_fade_frames = 4
surface = "ramp"
anchor = { x = "slide" }
shape = "area"
vertices = [
  { x = "0.2 m", y = "0.1 m" },
  { x = "0.6 m", y = "0.1 m" },
  { x = "0.6 m", y = "0.3 m" },
]
colour = [0, 0, 1]
opacity = 1
texture_through = 0
edge_px = 1

[[action]]
name = "slide_by"
params = { amount = { type = "length" } }
set = { slide = "slide + amount" }
"#;

fn sport() -> SportDefinition {
    load("planes.toml", SPORT)
}

fn errs(text: &str) -> Vec<String> {
    match SportDefinition::from_toml_str("planes.toml", text) {
        Ok(_) => Vec::new(),
        Err(e) => e.errors.iter().map(|x| x.to_string()).collect(),
    }
}

#[track_caller]
fn has(e: &[String], needle: &str) {
    assert!(
        e.iter().any(|m| m.contains(needle)),
        "no '{needle}' in {e:#?}"
    );
}

fn plane_id(s: &str) -> PlaneId {
    PlaneId::new(s).unwrap()
}

#[test]
fn a_schema2_file_carries_planes_frame_and_flags() {
    let d = sport();
    assert_eq!(d.schema_version(), 2);
    assert!(matches!(
        d.frame_convention(),
        FrameConvention::Stated { origin_note } if origin_note.contains("invented corner")
    ));
    let ids: Vec<&str> = d.planes().iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["wall", "deck", "ramp"]);
    let wall = d.plane(&plane_id("wall")).unwrap();
    assert!((wall.tilt_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-15);
    assert!((wall.length_m() - 6.0).abs() < 1e-12);
    assert_eq!(d.plane(&plane_id("deck")).unwrap().base_z_m, 0.25);
    // Ground markings only in `markings`; plane markings apart.
    let ground: Vec<&str> = d.markings().iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ground, ["ground_line", "worn_box"]);
    assert!(d.markings().iter().all(|m| m.surface.is_ground()));
    let worn = &d.markings()[1];
    assert!(!worn.verify && d.markings()[0].verify);
    let on_planes: Vec<(&str, SurfaceRef)> = d
        .plane_markings()
        .iter()
        .map(|m| (m.id.as_str(), m.surface))
        .collect();
    assert_eq!(
        on_planes,
        [
            ("wall_edge", SurfaceRef::Plane(plane_id("wall"))),
            ("deck_mark", SurfaceRef::Plane(plane_id("deck"))),
        ]
    );
    let MarkingGeometry::Stripe { a, .. } = &d.plane_markings()[0].geometry else {
        panic!("stripe");
    };
    assert_eq!((a.x, a.y), (0.0, 1.9), "plane (u, v), not field (x, y)");
    let fams: Vec<(&str, bool, bool)> = d
        .families()
        .iter()
        .map(|f| (f.id.as_str(), f.surface.is_ground(), f.verify))
        .collect();
    assert_eq!(
        fams,
        [
            ("ground_line", true, true),
            ("worn_box", true, false),
            ("wall_edge", false, true),
            ("deck_mark", false, true),
        ]
    );
    let field = d.field_model(crate::field::SurfaceModel::Flat, 3);
    assert_eq!(field.planes.len(), 3);
    assert_eq!(field.plane_markings.len(), 2);
    assert_eq!(field.markings.len(), 2);
    assert!(crate::field::Surface::plane(&field, &plane_id("ramp")).is_some());
}

#[test]
fn rule_graphics_on_planes_keep_their_surface_and_limit() {
    let d = sport();
    let b = d.graphics(&d.initial_state(), &BTreeSet::new());
    assert!(b.failures.is_empty(), "{:?}", b.failures);
    assert_eq!(b.graphics.len(), 4);
    let surfaces: Vec<Option<SurfaceRef>> = b.graphics.iter().map(|g| g.surface()).collect();
    assert_eq!(
        surfaces,
        [
            Some(SurfaceRef::Plane(plane_id("wall"))),
            Some(SurfaceRef::Plane(plane_id("deck"))),
            Some(SurfaceRef::Plane(plane_id("ramp"))),
            Some(SurfaceRef::Plane(plane_id("ramp"))),
        ]
    );
    let boxg = &b.graphics[0];
    assert_eq!(boxg.plane, Plane::OverAll);
    assert_eq!(boxg.wrong_limit_m, Some(2.0 * IN));
    assert_eq!(boxg.effective_limit_m(d.wrong_limit_m()), 2.0 * IN);
    assert_eq!(b.graphics[1].wrong_limit_m, None);
    assert_eq!(b.graphics[1].effective_limit_m(d.wrong_limit_m()), 4.0 * IN);
    let Shape::Outline { vertices, width_m } = &boxg.shape else {
        panic!("outline");
    };
    assert_eq!(vertices.len(), 4);
    assert!((width_m - 0.02).abs() < 1e-15);
    assert!((vertices[2].y - 1.2).abs() < 1e-15);
    let Anchor::Field { heading_rad, .. } = b.graphics[1].anchor else {
        panic!("field");
    };
    assert!((heading_rad - std::f64::consts::FRAC_PI_2).abs() < 1e-15);
}

/// A rule graphic that leaves its plane in some state is left out of the
/// scene at run time (fail closed), named in the failures.
#[test]
fn a_state_that_moves_a_graphic_off_its_plane_is_a_failure_at_run_time() {
    let d = sport();
    let s = d
        .apply(
            &d.initial_state(),
            "slide_by",
            &[("amount", Value::Length(5.0))],
        )
        .unwrap();
    let b = d.graphics(&s, &BTreeSet::new());
    assert_eq!(b.graphics.len(), 3);
    assert_eq!(b.failures.len(), 1);
    assert_eq!(b.failures[0].name, "ramp_area");
    assert!(
        b.failures[0].message.contains("leaves plane 'ramp'"),
        "{}",
        b.failures[0].message
    );
}

#[test]
fn a_graphic_off_its_plane_at_a_declared_state_corner_is_a_load_error() {
    // At the declared maximum height (1.995 m) the box's band (1 cm half
    // width) reaches 2.005 m, above the 2 m wall; the initial 1.2 m fits.
    let t = SPORT.replacen("max = \"1.8 m\"", "max = \"1.995 m\"", 1);
    let e = errs(&t);
    assert_eq!(e.len(), 1, "{e:#?}");
    has(&e, "graphic[0]: graphic 'wall_box' leaves plane 'wall'");
    has(&e, "box_height = 1.995 m");
    // Off the plane at the initial state.
    let t = SPORT.replace(
        "anchor = { x = \"1 m\", y = \"0.75 m\"",
        "anchor = { x = \"1.99 m\", y = \"0.75 m\"",
    );
    let e = errs(&t);
    has(&e, "graphic[1]: graphic 'deck_stripe' leaves plane 'deck'");
    // An arc whose band crosses the ramp's top edge.
    let t = SPORT.replace(
        "centre = { x = \"1 m\", y = \"0.7 m\" }",
        "centre = { x = \"1 m\", y = \"1.2 m\" }",
    );
    has(&errs(&t), "graphic 'ramp_arc' leaves plane 'ramp'");
}

#[test]
fn markings_off_their_plane_are_located_errors() {
    let t = SPORT.replace(
        "b = { x = \"6 m\", y = \"1.9 m\" }",
        "b = { x = \"6.5 m\", y = \"1.9 m\" }",
    );
    let e = errs(&t);
    assert_eq!(e.len(), 1, "{e:#?}");
    has(
        &e,
        "family[2].b: marking 'wall_edge' has a point (6.5000, 1.9000) outside plane 'wall' (u 0.0000..6.0000, v 0.0000..2.0000)",
    );
}

#[test]
fn bad_planes_and_references_are_located_errors() {
    let dup = SPORT.replacen("id = \"deck\"", "id = \"wall\"", 1);
    has(&errs(&dup), "plane[1].id: plane id 'wall' is already used");
    let bad = SPORT.replacen("id = \"deck\"", "id = \"Deck-1\"", 1);
    has(&errs(&bad), "plane[1].id: 'Deck-1' is not a plane id");
    let flat = SPORT.replacen(
        "base_b = { x = \"4 m\", y = \"-1 m\" }",
        "base_b = { x = \"4 m\", y = \"1.0001 m\" }",
        1,
    );
    has(
        &errs(&flat),
        "plane[1]: plane 'deck': plane base is shorter than",
    );
    let tilt = SPORT.replacen("tilt = \"pi / 2\"", "tilt = \"pi / 2 + 0.01\"", 1);
    has(
        &errs(&tilt),
        "plane[0]: plane 'wall': plane tilt must be within 0..=pi/2",
    );
    let ext = SPORT.replacen("v_max = \"2 m\"", "v_max = \"0 m\"", 1);
    has(
        &errs(&ext),
        "plane[0]: plane 'wall': plane v_min must be less than v_max",
    );
    let unit = SPORT.replacen("base_z = \"25 cm\"", "base_z = 0.25", 1);
    has(
        &errs(&unit),
        "plane[1].base_z: expected a length, found a number",
    );
    let unknown = SPORT.replacen("surface = \"deck\"", "surface = \"roof\"", 1);
    has(
        &errs(&unknown),
        "family[3].surface: no [[plane]] has id 'roof'; declared: wall, deck, ramp",
    );
    let extra = SPORT.replacen("v_max = \"1.5 m\"", "v_max = \"1.5 m\"\ncolour = 1", 1);
    has(&errs(&extra), "plane[1].colour");
}

#[test]
fn graphic_limits_are_checked_against_one_inch_and_the_sports() {
    let above = SPORT.replace("wrong_limit = \"2 in\"", "wrong_limit = \"5 in\"");
    let e = errs(&above);
    assert_eq!(e.len(), 1, "{e:#?}");
    has(&e, "graphic[0].wrong_limit: wrong_limit ");
    has(&e, "is outside [0.0254 m, 0.1016 m]");
    let below = SPORT.replace("wrong_limit = \"2 in\"", "wrong_limit = \"0.5 in\"");
    has(&errs(&below), "m is outside [0.0254 m, 0.1016 m]");
    let equal = SPORT.replace("wrong_limit = \"2 in\"", "wrong_limit = \"4 in\"");
    assert!(errs(&equal).is_empty());
    let state = SPORT.replace("wrong_limit = \"2 in\"", "wrong_limit = \"box_height\"");
    has(&errs(&state), "graphic[0].wrong_limit");
}

#[test]
fn frame_convention_rules() {
    let no_note = SPORT.replace(
        "origin_note = \"origin at an invented corner; +x toward the far end\"\n",
        "",
    );
    has(
        &errs(&no_note),
        "frame.convention: convention \"stated\" needs origin_note",
    );
    let centre = SPORT.replace("convention = \"stated\"", "convention = \"centre-lines\"");
    has(
        &errs(&centre),
        "frame.origin_note: origin_note is only for convention = \"stated\"",
    );
    let plain = centre.replace(
        "origin_note = \"origin at an invented corner; +x toward the far end\"\n",
        "",
    );
    assert_eq!(
        load("p.toml", &plain).frame_convention(),
        &FrameConvention::CentreLines
    );
    let other = SPORT.replace("convention = \"stated\"", "convention = \"corner\"");
    has(&errs(&other), "frame.convention");
}

#[test]
fn outline_values_are_checked_when_evaluated() {
    let bow = SPORT.replace(
        "  { x = \"3.5 m\", y = \"box_height\" },\n  { x = \"2.5 m\", y = \"box_height\" },",
        "  { x = \"2.5 m\", y = \"box_height\" },\n  { x = \"3.5 m\", y = \"box_height\" },",
    );
    let d = load("bow.toml", &bow);
    let b = d.graphics(&d.initial_state(), &BTreeSet::new());
    assert_eq!(b.failures.len(), 1);
    assert!(
        b.failures[0].message.contains("must be simple"),
        "{:?}",
        b.failures
    );
    let two = SPORT.replace(
        "  { x = \"3.5 m\", y = \"box_height\" },\n  { x = \"2.5 m\", y = \"box_height\" },\n",
        "",
    );
    has(
        &errs(&two),
        "graphic[0].vertices: a polygon needs 3 to 64 vertices, found 2",
    );
}

/// Every schema-2 key in a schema-1 file is a located error naming the key
/// and the file's schema.
#[test]
fn schema2_keys_are_refused_in_a_schema1_file() {
    let one = SPORT.replace("schema_version = 2", "schema_version = 1");
    let e = errs(&one);
    let need = "needs schema_version 2 (this file is schema_version 1)";
    for key in [
        "frame.convention",
        "frame.origin_note",
        "plane",
        "family[1].verify",
        "family[2].surface",
        "family[3].surface",
        "graphic[0].shape",
        "graphic[0].surface",
        "graphic[0].wrong_limit",
        "graphic[1].surface",
    ] {
        has(&e, &format!("{key}: {need}"));
    }
}

/// A schema-2 file with exactly the schema-1 toy's content loads to the
/// same model, graphics and field digest.
#[test]
fn schema1_content_at_schema2_is_the_same_model() {
    let one = load("toy-schema1.toml", TOY_SCHEMA1);
    let two = load(
        "toy-as-2.toml",
        &TOY_SCHEMA1.replace("schema_version = 1", "schema_version = 2"),
    );
    assert_eq!(one.schema_version(), 1);
    assert_eq!(two.schema_version(), 2);
    assert_eq!(digest(&one), digest(&two));
    assert_eq!(graphics_digest(&one), graphics_digest(&two));
    let flat = crate::field::SurfaceModel::Flat;
    assert_eq!(
        field_digest(&one.field_model(flat.clone(), 0)),
        field_digest(&two.field_model(flat, 0))
    );
}

#[test]
fn the_field_digest_names_planes_plane_markings_and_unverified_markings() {
    let d = sport();
    let text =
        crate::field::digest::field_text(&d.field_model(crate::field::SurfaceModel::Flat, 0));
    assert!(text.contains("\nplane deck 4.000000 1.000000 4.000000 -1.000000 0.250000 0.000000 0.000000 1.500000\n"), "{text}");
    assert!(
        text.contains("marking wall_edge line wall_edge - on wall stripe"),
        "{text}"
    );
    assert!(
        text.contains("marking worn_box line worn_box - noverify polygon"),
        "{text}"
    );
    assert!(
        text.contains("marking ground_line line ground_line - stripe"),
        "{text}"
    );
}

const GRAPHICS: &str = r#"
format = "notele-graphics"
schema_version = 2
sport = "planes-test"

[[image]]
id = "pic"
path = "pic.png"
sha256 = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"

[[graphic]]
id = 100
name = "wall_logo"
plane = "over_all"
visible = true
take_fade_frames = 10
surface = "wall"
shape = "area"
vertices = [
  { x = "0.5 m", y = "0.2 m" },
  { x = "2.0 m", y = "0.2 m" },
  { x = "2.0 m", y = "1.2 m" },
  { x = "0.5 m", y = "1.2 m" },
]
image = { id = "pic", x_min = "0.5 m", x_max = "2.0 m", y_min = "0.2 m", y_max = "1.2 m" }
wrong_limit = "3 in"
colour = [0, 0, 0]
opacity = 1
texture_through = 0
edge_px = 1
"#;

fn graphics_errs(text: &str) -> Vec<String> {
    match GraphicsFile::from_toml_str("g.toml", text, &sport()) {
        Ok(_) => Vec::new(),
        Err(e) => e.errors.iter().map(|x| x.to_string()).collect(),
    }
}

#[test]
fn graphics_files_put_image_areas_on_planes_with_their_own_limit() {
    let f = GraphicsFile::from_toml_str("g.toml", GRAPHICS, &sport()).unwrap();
    let g = &f.graphics()[0];
    assert_eq!(g.surface(), Some(SurfaceRef::Plane(plane_id("wall"))));
    assert_eq!(g.wrong_limit_m, Some(3.0 * IN));
    assert!(g.shape.image().is_some());
    let off = GRAPHICS.replace(
        "{ x = \"2.0 m\", y = \"1.2 m\" }",
        "{ x = \"2.0 m\", y = \"2.2 m\" }",
    );
    has(
        &graphics_errs(&off),
        "graphic[0]: graphic 'wall_logo' leaves plane 'wall'",
    );
    let loose = GRAPHICS.replace("wrong_limit = \"3 in\"", "wrong_limit = \"6 in\"");
    has(
        &graphics_errs(&loose),
        "graphic[0].wrong_limit: wrong_limit ",
    );
    let one = GRAPHICS.replace("schema_version = 2", "schema_version = 1");
    let e = graphics_errs(&one);
    has(
        &e,
        "graphic[0].surface: needs schema_version 2 (this file is schema_version 1)",
    );
    has(&e, "graphic[0].wrong_limit: needs schema_version 2");
    let three = GRAPHICS.replace("schema_version = 2", "schema_version = 3");
    has(
        &graphics_errs(&three),
        "unsupported schema_version 3 (this build reads 1 and 2)",
    );
}

/// T-ONE-ENGINE (card MB-01): the toy sport carries, purely as data, a
/// wall, a tilted bank and a raised level dais, a marking family on each,
/// a `verify = false` family, an outline with its own limit below the
/// sport's, and (in its graphics file) an image area on every plane.
#[test]
fn the_toy_sport_has_planes_as_data() {
    let d = toy();
    assert_eq!(d.schema_version(), 2);
    assert_eq!(d.frame_convention(), &FrameConvention::CentreLines);
    let tilts: Vec<(&str, f64, f64)> = d
        .planes()
        .iter()
        .map(|p| (p.id.as_str(), p.tilt_rad, p.base_z_m))
        .collect();
    assert_eq!(tilts.len(), 3);
    assert_eq!(tilts[0].0, "end_wall");
    assert!((tilts[0].1 - std::f64::consts::FRAC_PI_2).abs() < 1e-15);
    assert_eq!(tilts[1].0, "bank");
    assert!((tilts[1].1 - 9.0_f64.to_radians()).abs() < 1e-15);
    assert_eq!((tilts[2].0, tilts[2].1), ("dais", 0.0));
    assert!(tilts[2].2 > 0.0, "raised");
    let on: BTreeSet<String> = d
        .plane_markings()
        .iter()
        .filter_map(|m| m.surface.plane().map(|p| p.to_string()))
        .collect();
    assert_eq!(on.len(), 3, "a marking family on every plane: {on:?}");
    assert!(
        d.families()
            .iter()
            .any(|f| !f.verify && !f.surface.is_ground())
    );
    let b = d.graphics(&d.initial_state(), &BTreeSet::new());
    let frame = b.graphics.iter().find(|g| g.id.0 == 4).unwrap();
    assert!(matches!(frame.shape, Shape::Outline { .. }));
    assert_eq!(frame.plane, Plane::OverAll);
    assert!(frame.wrong_limit_m.unwrap() < d.wrong_limit_m());
    for (id, plane) in [(4, "end_wall"), (5, "bank"), (6, "dais")] {
        let g = b.graphics.iter().find(|g| g.id.0 == id).unwrap();
        assert_eq!(g.surface(), Some(SurfaceRef::Plane(plane_id(plane))));
    }
    let file = GraphicsFile::from_toml_str(
        "toy-planes.toml",
        include_str!("../../../../../data/graphics/toy-planes.toml"),
        &d,
    )
    .unwrap();
    let planes: BTreeSet<String> = file
        .graphics()
        .iter()
        .filter(|g| g.shape.image().is_some())
        .filter_map(|g| g.surface().and_then(|s| s.plane().map(|p| p.to_string())))
        .collect();
    assert_eq!(planes.len(), 3, "an image area on every plane: {planes:?}");
}

// ----- round 2 (review B4, B5, docs item 9) ----------------------------------

/// B4: a stripe family on a plane is checked over its painted width (its
/// four width-offset corners), on v and u boundaries and diagonally; a
/// zero-length plane stripe is an error; the ground keeps its endpoint rule.
#[test]
fn plane_stripe_markings_are_checked_over_their_width() {
    // The review's case: the wall cap's centre line on v_max (2.5 m).
    let t = TOY.replace("y = \"2.4 m\"", "y = \"2.5 m\"");
    has(&errs_of("cap.toml", &t), "family[3]");
    // Centre line on u = 0 of the wall, running up the face.
    let t = TOY.replace(
        "a = { x = \"0.2 m\", y = \"2.4 m\" }\nb = { x = \"11.8 m\", y = \"2.4 m\" }",
        "a = { x = \"0 m\", y = \"0.5 m\" }\nb = { x = \"0 m\", y = \"2 m\" }",
    );
    has(&errs_of("u0.toml", &t), "family[3]");
    // A diagonal stripe whose end fits and whose corner does not.
    let t = TOY.replace(
        "a = { x = \"0.2 m\", y = \"0.1 m\" }\nb = { x = \"3.8 m\", y = \"0.1 m\" }",
        "a = { x = \"0.2 m\", y = \"0.2 m\" }\nb = { x = \"4 m\", y = \"2.9 m\" }",
    );
    has(&errs_of("diag.toml", &t), "family[5]");
    // Zero length on a plane.
    let t = TOY.replace(
        "a = { x = \"0.2 m\", y = \"0.1 m\" }\nb = { x = \"3.8 m\", y = \"0.1 m\" }",
        "a = { x = \"1 m\", y = \"1 m\" }\nb = { x = \"1 m\", y = \"1 m\" }",
    );
    has(&errs_of("zero.toml", &t), "zero length");
    // The ground's boundary lines are painted half outside the extent and
    // load as before.
    assert!(SportDefinition::from_toml_str("toy.toml", TOY).is_ok());
}

fn errs_of(origin: &str, text: &str) -> Vec<String> {
    match SportDefinition::from_toml_str(origin, text) {
        Ok(_) => Vec::new(),
        Err(e) => e.errors.iter().map(|x| x.to_string()).collect(),
    }
}

/// B5: matte on surface planes is not built (SPEC §21.6, card MB-08): any
/// graphic on a plane drawn under the foreground is a located load error,
/// for every shape, in sport files and graphics files.
#[test]
fn matted_graphics_on_planes_are_refused() {
    for (id, shape) in [(4, "outline"), (5, "stripe"), (6, "arc")] {
        let name = ["wall_frame", "bank_marker", "dais_ring"][id - 4];
        let start = TOY.find(&format!("name = \"{name}\"")).unwrap();
        let end = start + TOY[start..].find("\n\n").unwrap();
        let block = &TOY[start..end];
        let t = TOY.replacen(
            block,
            &block.replace("plane = \"over_all\"", "plane = \"under_foreground\""),
            1,
        );
        let e = errs_of("matted.toml", &t);
        assert!(
            e.iter()
                .any(|m| m.contains(&format!("graphic[{}].plane", id - 1))
                    && m.contains("matte on surface planes is not built yet")),
            "{shape}: {e:#?}"
        );
    }
    // An area on a plane in a graphics file.
    let toy = toy();
    let text = include_str!("../../../../../data/graphics/toy-planes.toml");
    let matted = text.replacen("plane = \"over_all\"", "plane = \"under_foreground\"", 1);
    let e = match GraphicsFile::from_toml_str("g.toml", &matted, &toy) {
        Ok(_) => Vec::new(),
        Err(e) => e.errors.iter().map(|x| x.to_string()).collect(),
    };
    has(&e, "graphic[0].plane");
    has(&e, "matte on surface planes is not built yet");
    // A ground graphic under the foreground stays fine.
    assert!(
        toy.graphics(&toy.initial_state(), &BTreeSet::new())
            .graphics
            .iter()
            .any(|g| {
                g.surface() == Some(SurfaceRef::Ground) && g.plane == Plane::UnderForeground
            })
    );
}

/// Docs item 9 (review): the load-time check samples the initial state and
/// the range ends, not the whole range. A non-monotonic graphic that fits
/// there loads, and at a state where it leaves its plane the runtime omits
/// it with a named failure (fail closed).
#[test]
fn a_non_monotonic_graphic_is_omitted_at_run_time_where_it_leaves() {
    let t = TOY.replace(
        "4 m + 0.15 * marker",
        "4 m + 10 m * sin(marker / (20 m) * pi)",
    );
    let d = load("nonmonotonic.toml", &t);
    let s = d
        .with_value(&d.initial_state(), "marker", Value::Length(10.0))
        .unwrap();
    let b = d.graphics(&s, &BTreeSet::new());
    assert!(!b.graphics.iter().any(|g| g.id.0 == 5), "never returned");
    assert_eq!(b.failures.len(), 1);
    assert_eq!(b.failures[0].name, "bank_marker");
    assert!(
        b.failures[0].message.contains("leaves plane 'bank'"),
        "{:?}",
        b.failures
    );
}
