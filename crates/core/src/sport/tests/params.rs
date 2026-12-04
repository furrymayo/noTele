//! `[parameter.*]`, `[preset.*]` and `[gate] wrong_limit` (docs/SPEC.md
//! §9.3.1, §8.4; docs/PLAN.md M2-09): values flow default -> preset ->
//! overrides, every value is checked against its declaration, and the
//! limit is carried on the loaded sport.

use super::*;
use crate::gate::{GateThresholds, WRONG_LINE_LIMIT_M};
use crate::sport::{LoadOptions, ParameterSource, Value};

/// A parametric field: lane pitch and lane count set the lane lines, a
/// bool parameter switches a family, an enum parameter is carried through.
/// Shared with the fuzz tests.
pub(crate) const PARAMETRIC: &str = r#"
format = "notele-sport"
schema_version = 1
id = "param-test"
name = "parameters"
[[source]]
id = "rules"
edition = "test rules"
[units]
m = 1.0
cm = 0.01
ft = 0.3048
in = 0.0254
[enums]
level = ["college", "school", "pro"]

[parameter.lane_pitch]
type = "length"
min = "0.5 m"
max = "10 m"
default = "4 m"
basis = "documented"
source = "rules"
rule = "1-1"

[parameter.lanes]
type = "number"
integer = true
min = 1
max = 9
default = 3
basis = "choice"
note = "test"

[parameter.rings]
type = "bool"
default = "false"
basis = "choice"
note = "test"

[parameter.rules_level]
type = "enum"
enum = "level"
default = "level.college"
basis = "choice"
note = "test"

[preset.a]
lane_pitch = "3 m"
lanes = 2
[preset.b]
lane_pitch = "6 ft"
lanes = 4
rings = "true"
rules_level = "level.pro"

[constants]
half_length = { value = "20 m", basis = "choice", note = "test" }
half_width = { value = "10 m", basis = "choice", note = "test" }
line_width = { value = "5 cm", basis = "choice", note = "test" }
# A constant that uses a parameter: not a literal, so no basis needed.
first_lane = "-half_length + lane_pitch"

[gate]
# Follows the parameters (SPEC §9.3.1): 3 in for preset a (3 m x 0.0254).
wrong_limit = "lane_pitch * 0.0254 + (if rings then 1 in else 0 in)"

[frame]
extent = { x_min = "-(half_length + line_width)", x_max = "half_length + line_width", y_min = "-(half_width + line_width)", y_max = "half_width + line_width" }

[[family]]
id = "lane"
label = "lane"
class = "line"
count = 9
when = "i < lanes"
ordinal = "i + 1"
shape = "stripe"
a = { x = "first_lane + lane_pitch * i", y = "-half_width" }
b = { x = "first_lane + lane_pitch * i", y = "half_width" }
width = "line_width"

[[family]]
id = "ring"
label = "ring"
class = "line"
when = "rings"
shape = "arc"
centre = { x = "0 m", y = "0 m" }
radius = "2 m"
start = "0"
sweep = "2 * pi"
width = "line_width"
"#;

fn with(options: &LoadOptions) -> SportDefinition {
    match SportDefinition::from_toml_str_with("param.toml", PARAMETRIC, options) {
        Ok(d) => d,
        Err(e) => panic!("param.toml failed to load:\n{e}"),
    }
}

fn errors(text: &str, options: &LoadOptions) -> Vec<String> {
    match SportDefinition::from_toml_str_with("param.toml", text, options) {
        Ok(_) => panic!("param.toml loaded; expected errors"),
        Err(e) => e.errors.iter().map(ToString::to_string).collect(),
    }
}

fn lane_count(d: &SportDefinition) -> usize {
    d.markings().iter().filter(|m| m.label == "lane").count()
}

fn param<'a>(d: &'a SportDefinition, name: &str) -> &'a crate::sport::ParameterInfo {
    d.parameters()
        .iter()
        .find(|p| p.name == name)
        .unwrap_or_else(|| panic!("no parameter {name}"))
}

#[test]
fn preset_a_sets_pitch_and_count_and_the_rest_default() {
    let d = with(&LoadOptions::preset("a"));
    assert_eq!(d.preset(), Some("a"));
    let p = param(&d, "lane_pitch");
    assert_eq!(p.value, Value::Length(3.0));
    assert_eq!(p.default, Value::Length(4.0));
    assert_eq!(p.set_by, ParameterSource::Preset);
    assert_eq!(p.min, Some(Value::Length(0.5)));
    assert_eq!(p.max, Some(Value::Length(10.0)));
    assert_eq!(p.basis, Some(Basis::Documented));
    assert_eq!(p.cite.as_ref().map(|c| c.rule.as_str()), Some("1-1"));
    let n = param(&d, "lanes");
    assert_eq!(n.value, Value::Number(2.0));
    assert!(n.integer);
    assert_eq!(n.set_by, ParameterSource::Preset);
    assert_eq!(param(&d, "rings").value, Value::Bool(false));
    assert_eq!(param(&d, "rings").set_by, ParameterSource::Default);
    assert_eq!(lane_count(&d), 2);
    assert!(d.markings().iter().all(|m| m.label != "ring"));
    // The constant that uses the parameter moved with it.
    let first = d
        .constants()
        .iter()
        .find(|c| c.name == "first_lane")
        .unwrap();
    assert_eq!(first.value, Value::Length(-17.0));
    assert!(!first.literal);
    // Lane 1 at first_lane, lane 2 one pitch on.
    let lane2 = d.markings().iter().find(|m| m.id == "lane#1").unwrap();
    match &lane2.geometry {
        crate::field::MarkingGeometry::Stripe { a, .. } => assert_close(a.x, -14.0, "lane#1.x"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn preset_b_sets_everything_including_bool_and_enum() {
    let d = with(&LoadOptions::preset("b"));
    assert_eq!(d.preset(), Some("b"));
    assert_eq!(param(&d, "lane_pitch").value, Value::Length(6.0 * FT));
    assert_eq!(param(&d, "lanes").value, Value::Number(4.0));
    assert_eq!(param(&d, "rings").value, Value::Bool(true));
    match &param(&d, "rules_level").value {
        Value::Enum(e) => {
            assert_eq!(e.ty, "level");
            assert_eq!(e.variant, "pro");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(lane_count(&d), 4);
    assert_eq!(d.markings().iter().filter(|m| m.label == "ring").count(), 1);
    // Both presets are listed, with their values, whichever is in force.
    let names: Vec<&str> = d.presets().iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["a", "b"]);
    assert_eq!(d.presets()[0].values.len(), 2);
    assert_eq!(d.presets()[1].values.len(), 4);
    assert_eq!(
        d.presets()[1].values[2],
        ("rings".to_owned(), Value::Bool(true))
    );
}

#[test]
fn overrides_apply_after_the_preset_in_order() {
    let o = LoadOptions::preset("a")
        .with_override("lanes", "5")
        .with_override("lane_pitch", "2 m")
        .with_override("lanes", "6");
    let d = with(&o);
    assert_eq!(param(&d, "lanes").value, Value::Number(6.0));
    assert_eq!(param(&d, "lanes").set_by, ParameterSource::Override);
    assert_eq!(param(&d, "lane_pitch").value, Value::Length(2.0));
    assert_eq!(param(&d, "lane_pitch").set_by, ParameterSource::Override);
    assert_eq!(param(&d, "rings").set_by, ParameterSource::Default);
    assert_eq!(lane_count(&d), 6);
}

#[test]
fn an_override_may_use_units_and_enumerations_but_not_constants() {
    let o = LoadOptions::preset("a")
        .with_override("lane_pitch", "72 in")
        .with_override("rules_level", "level.school");
    let d = with(&o);
    assert_close(
        match param(&d, "lane_pitch").value {
            Value::Length(v) => v,
            _ => unreachable!(),
        },
        72.0 * IN,
        "72 in",
    );
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("lane_pitch", "half_length / 2"),
    );
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].contains("param.lane_pitch"), "{}", e[0]);
    assert!(
        e[0].contains("unknown name 'half_length'; a parameter value may use only"),
        "{}",
        e[0]
    );
}

#[test]
fn a_file_with_presets_needs_one() {
    let e = errors(PARAMETRIC, &LoadOptions::default());
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(
        e[0].contains("this sport has presets; load it with one of: a, b"),
        "{}",
        e[0]
    );
    let e = errors(PARAMETRIC, &LoadOptions::preset("c"));
    assert!(
        e[0].contains("unknown preset 'c'; this sport has: a, b"),
        "{}",
        e[0]
    );
}

#[test]
fn a_file_without_presets_rejects_one_and_the_football_files_too() {
    let e = errors(TOY, &LoadOptions::preset("a"));
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(
        e[0].contains("preset 'a' requested, but this sport declares no presets"),
        "{}",
        e[0]
    );
    let e = errors(
        NCAA,
        &LoadOptions::default().with_override("hash_in", "1 m"),
    );
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(
        e[0].contains("'hash_in' is not a parameter of this sport; declared: none"),
        "{}",
        e[0]
    );
}

#[test]
fn every_value_is_checked_against_the_declaration() {
    // An override out of range, wrong type, not an integer, unknown name.
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("lane_pitch", "11 m"),
    );
    assert!(e[0].contains("11 is above the maximum 10"), "{}", e[0]);
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("lane_pitch", "4"),
    );
    assert!(
        e[0].contains("expected a length, found a number"),
        "{}",
        e[0]
    );
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("lanes", "2.5"),
    );
    assert!(e[0].contains("2.5 is not an integer"), "{}", e[0]);
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("lanes", "0"),
    );
    assert!(e[0].contains("0 is below the minimum 1"), "{}", e[0]);
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("rings", "1"),
    );
    assert!(e[0].contains("expected bool, found number"), "{}", e[0]);
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("nope", "1"),
    );
    assert!(
        e[0].contains("'nope' is not a parameter of this sport; declared: lane_pitch, lanes, rings, rules_level"),
        "{}",
        e[0]
    );
}

#[test]
fn a_preset_value_is_checked_even_when_another_preset_is_chosen() {
    let text = PARAMETRIC.replace("lane_pitch = \"6 ft\"", "lane_pitch = \"60 ft\"");
    let e = errors(&text, &LoadOptions::preset("a"));
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(e[0].contains("preset.b.lane_pitch"), "{}", e[0]);
    assert!(e[0].contains("is above the maximum 10"), "{}", e[0]);
    let text = PARAMETRIC.replace("lanes = 4\n", "lanes = 4\nwidth = \"1 m\"\n");
    let e = errors(&text, &LoadOptions::preset("a"));
    assert_eq!(e.len(), 1, "{e:?}");
    assert!(
        e[0].contains(
            "'width' is not a parameter; declared: lane_pitch, lanes, rings, rules_level"
        ),
        "{}",
        e[0]
    );
}

#[test]
fn a_default_outside_its_own_bounds_is_an_error() {
    let text = PARAMETRIC.replace("default = \"4 m\"", "default = \"40 m\"");
    let e = errors(&text, &LoadOptions::preset("a"));
    assert!(
        e.iter()
            .any(|m| m.contains("parameter.lane_pitch.default") && m.contains("above the maximum")),
        "{e:?}"
    );
}

#[test]
fn a_parameter_default_may_not_use_a_constant_or_another_parameter() {
    let text = PARAMETRIC.replace("default = \"4 m\"", "default = \"half_length / 5\"");
    let e = errors(&text, &LoadOptions::preset("a"));
    // Constants are declared after parameters, so the name is unknown here.
    assert!(
        e.iter().any(|m| m.contains("parameter.lane_pitch.default")),
        "{e:?}"
    );
    let text = PARAMETRIC.replace("default = 3\n", "default = \"lane_pitch / 1 m\"\n");
    let e = errors(&text, &LoadOptions::preset("a"));
    assert!(
        e.iter().any(|m| m.contains("parameter.lanes.default")
            && m.contains("'lane_pitch' is a parameter; a parameter value may use only")),
        "{e:?}"
    );
}

#[test]
fn a_parameter_needs_a_citation_like_a_literal_constant() {
    let text = PARAMETRIC.replace(
        "basis = \"choice\"\nnote = \"test\"\n\n[parameter.rings]",
        "\n[parameter.rings]",
    );
    let e = errors(&text, &LoadOptions::preset("a"));
    assert!(
        e.iter()
            .any(|m| m.contains("parameter.lanes.basis") && m.contains("missing")),
        "{e:?}"
    );
}

#[test]
fn a_parameter_and_a_constant_may_not_share_a_name() {
    let text = PARAMETRIC.replace("first_lane = ", "lanes = \"1\"\nfirst_lane = ");
    let e = errors(&text, &LoadOptions::preset("a"));
    assert!(
        e.iter()
            .any(|m| m.contains("constants.lanes") && m.contains("already")),
        "{e:?}"
    );
}

#[test]
fn the_gate_limit_is_carried_and_sets_the_thresholds() {
    let d = with(&LoadOptions::preset("a"));
    assert_close(d.wrong_limit_m(), 3.0 * IN, "wrong_limit");
    let t = d.gate_thresholds();
    assert_eq!(t, GateThresholds::for_limit(3.0 * IN));
    assert_close(t.show_e95_m, IN, "show");
    assert_close(t.fade_e95_m, 1.5 * IN, "fade");
    assert_close(t.cut_e95_m, 2.0 * IN, "cut");
    // The limit is an expression over constants and parameters, so it
    // follows the preset: b has rings on and a 6 ft pitch.
    let d = with(&LoadOptions::preset("b"));
    assert_close(d.wrong_limit_m(), 6.0 * FT * 0.0254 + IN, "wrong_limit b");
    // Absent: the football limit.
    assert_eq!(toy().wrong_limit_m(), WRONG_LINE_LIMIT_M);
    assert_eq!(toy().gate_thresholds(), GateThresholds::DEFAULT);
    assert_eq!(ncaa().wrong_limit_m(), WRONG_LINE_LIMIT_M);
}

const GATE_LINE: &str = "wrong_limit = \"lane_pitch * 0.0254 + (if rings then 1 in else 0 in)\"";
const GATE_COMMENT: &str =
    "# Follows the parameters (SPEC §9.3.1): 3 in for preset a (3 m x 0.0254).\n";

#[test]
fn the_gate_limit_must_be_a_length_within_one_to_twelve_inches() {
    for (bad, msg) in [
        ("\"0.5 in\"", "outside"),
        ("\"13 in\"", "outside"),
        ("\"half_length\"", "outside"),
        ("\"3\"", "expected a length"),
        ("\"lanes\"", "expected a length"),
        ("\"nope\"", "nope"),
    ] {
        let text = PARAMETRIC.replace(GATE_LINE, &format!("wrong_limit = {bad}"));
        assert_ne!(text, PARAMETRIC);
        let e = errors(&text, &LoadOptions::preset("a"));
        assert!(
            e.iter()
                .any(|m| m.contains("gate.wrong_limit") && m.contains(msg)),
            "{bad}: {e:?}"
        );
    }
    // A preset or override may push a valid expression out of range; the
    // error sits on the expression.
    let e = errors(
        PARAMETRIC,
        &LoadOptions::preset("a").with_override("lane_pitch", "0.5 m"),
    );
    assert!(
        e.iter()
            .any(|m| m.contains("gate.wrong_limit") && m.contains("0.0127 m is outside")),
        "{e:?}"
    );
    let text = PARAMETRIC.replace(GATE_LINE, &format!("{GATE_LINE}\nextra = 1"));
    let e = errors(&text, &LoadOptions::preset("a"));
    assert!(e.iter().any(|m| m.contains("gate.extra")), "{e:?}");
    let text = PARAMETRIC.replace(&format!("{GATE_LINE}\n"), "");
    assert_ne!(text, PARAMETRIC);
    let e = errors(&text, &LoadOptions::preset("a"));
    assert!(
        e.iter()
            .any(|m| m.contains("gate.wrong_limit") && m.contains("missing")),
        "{e:?}"
    );
    // The range ends are allowed, and `[gate]` may be left out entirely.
    for ok in ["\"1 in\"", "\"12 in\"", "\"0.3048 m\"", "\"0.0254 m\""] {
        let text = PARAMETRIC.replace(GATE_LINE, &format!("wrong_limit = {ok}"));
        SportDefinition::from_toml_str_with("param.toml", &text, &LoadOptions::preset("a"))
            .unwrap_or_else(|e| panic!("{ok}:\n{e}"));
    }
    let text = PARAMETRIC.replace(GATE_COMMENT, "");
    let text = text.replace(&format!("[gate]\n{GATE_LINE}\n"), "");
    assert!(!text.contains("[gate]"));
    let d = SportDefinition::from_toml_str_with("param.toml", &text, &LoadOptions::preset("a"))
        .unwrap_or_else(|e| panic!("no gate:\n{e}"));
    assert_eq!(d.wrong_limit_m(), WRONG_LINE_LIMIT_M);
}

#[test]
fn parameters_are_listed_in_declaration_order_with_their_source() {
    let d = with(&LoadOptions::preset("a").with_override("rings", "true"));
    let listed: Vec<(&str, ParameterSource)> = d
        .parameters()
        .iter()
        .map(|p| (p.name.as_str(), p.set_by))
        .collect();
    assert_eq!(
        listed,
        [
            ("lane_pitch", ParameterSource::Preset),
            ("lanes", ParameterSource::Preset),
            ("rings", ParameterSource::Override),
            ("rules_level", ParameterSource::Default),
        ]
    );
    assert_eq!(ParameterSource::Override.to_string(), "override");
}
