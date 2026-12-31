//! Located errors (docs/SPEC.md §9.3 "error format"): every case asserts
//! the exact line, column and key and a message substring.

use super::*;

/// A minimal valid file, 15 lines, ending in a newline, so appended text
/// starts on line 16.
const BASE: &str = "\
format = \"notele-sport\"
schema_version = 1
id = \"err-test\"
name = \"errors\"
[[source]]
id = \"s\"
edition = \"e\"
[units]
m = 1.0
[enums]
kind = [\"a\", \"b\"]
[constants]
w = { value = \"1 m\", basis = \"choice\", note = \"n\" }
[frame]
extent = { x_min = \"-10 m\", x_max = \"10 m\", y_min = \"-5 m\", y_max = \"5 m\" }
";

const FAMILY: &str = "\
[[family]]
id = \"f\"
label = \"f\"
class = \"line\"
shape = \"stripe\"
a = { x = \"0 m\", y = \"0 m\" }
b = { x = \"1 m\", y = \"0 m\" }
width = \"w\"
";

const GRAPHIC: &str = "\
[[graphic]]
id = 1
name = \"g\"
plane = \"over_all\"
visible = true
take_fade_frames = 6
shape = \"stripe\"
a = { x = \"0 m\", y = \"0 m\" }
b = { x = \"1 m\", y = \"0 m\" }
width = \"w\"
colour = [1, 1, 1]
opacity = 1
texture_through = 0
edge_px = 1
";

/// An arc family after `BASE`: lines 16 to 25. Radius 3 m, width 1 m: the
/// band's outer edge reaches 3.5 m, inside the 10 m x 5 m half-extent.
const ARC_FAMILY: &str = "\
[[family]]
id = \"f\"
label = \"f\"
class = \"line\"
shape = \"arc\"
centre = { x = \"0 m\", y = \"0 m\" }
radius = \"3 m\"
start = 0
sweep = \"pi\"
width = \"w\"
";

/// An arc graphic after `BASE`: lines 16 to 31.
const ARC_GRAPHIC: &str = "\
[[graphic]]
id = 1
name = \"g\"
plane = \"over_all\"
visible = true
take_fade_frames = 6
shape = \"arc\"
centre = { x = \"0 m\", y = \"0 m\" }
radius = \"3 m\"
start = 0
sweep = \"pi\"
width = \"w\"
colour = [1, 1, 1]
opacity = 1
texture_through = 0
edge_px = 1
";

fn errs(text: &str) -> Vec<LoadError> {
    match SportDefinition::from_toml_str("t.toml", text) {
        Ok(_) => panic!("loaded without errors:\n{text}"),
        Err(e) => {
            for e in &e.errors {
                assert_eq!(e.origin, "t.toml");
                assert!(e.line >= 1 && e.col >= 1);
            }
            e.errors
        }
    }
}

/// 1-based column of the first `needle` on 1-based `line` of `text`.
fn col_of(text: &str, line: u32, needle: &str) -> u32 {
    let l = text
        .lines()
        .nth((line - 1) as usize)
        .unwrap_or_else(|| panic!("no line {line}"));
    let byte = l
        .find(needle)
        .unwrap_or_else(|| panic!("{needle:?} not on line {line}: {l:?}"));
    (l[..byte].chars().count() + 1) as u32
}

#[track_caller]
fn expect(errs: &[LoadError], line: u32, col: u32, key: &str, msg: &str) {
    let hit = errs
        .iter()
        .find(|e| e.line == line && e.col == col && e.key == key);
    match hit {
        Some(e) => assert!(
            e.message.contains(msg),
            "{e}\n  message should contain {msg:?}"
        ),
        None => panic!(
            "no error at {line}:{col} with key {key:?}; got:\n{}",
            show(errs)
        ),
    }
}

fn show(errs: &[LoadError]) -> String {
    errs.iter()
        .map(|e| format!("  {e}"))
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn valid_base_loads() {
    load("base", BASE);
    load("base+family", &format!("{BASE}{FAMILY}"));
    load("base+graphic", &format!("{BASE}{GRAPHIC}"));
}

#[test]
fn toml_syntax_error() {
    let text = format!("{BASE}[[family]]\nid = \n");
    let e = errs(&text);
    assert_eq!(e.len(), 1);
    expect(&e, 17, 6, "toml", "TOML syntax");
    let text = format!("{BASE}x = 1\nx = 2\n");
    expect(&errs(&text), 17, 1, "toml", "duplicate key");
}

#[test]
fn unknown_keys_everywhere() {
    let text = BASE.replace("[[source]]", "bogus = 1\n[[source]]");
    expect(&errs(&text), 5, 1, "bogus", "unknown key");
    let e = errs(&format!("{BASE}bogus = 1\n"));
    expect(&e, 16, 1, "frame.bogus", "unknown key");
    let e = errs(&format!("{BASE}{FAMILY}colour = 1\n"));
    expect(&e, 24, 1, "family[0].colour", "unknown key");
    let e = errs(&format!("{BASE}{GRAPHIC}foo = 1\n"));
    expect(&e, 30, 1, "graphic[0].foo", "unknown key");
    let text = format!("{BASE}{FAMILY}").replace(
        "a = { x = \"0 m\", y = \"0 m\" }",
        "a = { x = \"0 m\", y = \"0 m\", z = 1 }",
    );
    let e = errs(&text);
    expect(
        &e,
        21,
        col_of(&text, 21, "z"),
        "family[0].a.z",
        "unknown key",
    );
    let text = BASE.replace("note = \"n\" }", "note = \"n\", extra = 1 }");
    let e = errs(&text);
    expect(
        &e,
        13,
        col_of(&text, 13, "extra"),
        "constants.w.extra",
        "unknown key",
    );
}

#[test]
fn missing_required_keys() {
    let text = format!("{BASE}{}", FAMILY.replace("label = \"f\"\n", ""));
    let e = errs(&text);
    assert_eq!(e.len(), 1, "{}", show(&e));
    expect(&e, 16, 1, "family[0].label", "missing required key");
    let text = BASE.replace("name = \"errors\"\n", "");
    expect(&errs(&text), 1, 1, "name", "missing required key");
    let text = format!("{BASE}{}", GRAPHIC.replace("opacity = 1\n", ""));
    expect(
        &errs(&text),
        16,
        1,
        "graphic[0].opacity",
        "missing required key",
    );
}

#[test]
fn wrong_toml_types() {
    let text = format!("{BASE}{FAMILY}count = \"3\"\n");
    let e = errs(&text);
    expect(
        &e,
        24,
        9,
        "family[0].count",
        "expected an integer, found string",
    );
    let text = BASE.replace("name = \"errors\"", "name = 7");
    expect(
        &errs(&text),
        4,
        8,
        "name",
        "expected a string, found integer",
    );
    let text = BASE.replace("m = 1.0", "m = \"one\"");
    expect(
        &errs(&text),
        9,
        5,
        "units.m",
        "expected a number, found string",
    );
    let text = format!("{BASE}{FAMILY}count = 0\n");
    expect(
        &errs(&text),
        24,
        9,
        "family[0].count",
        "0 is outside 1..=1000",
    );
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("a = { x = \"0 m\", y = \"0 m\" }", "a = 1979-05-27")
    );
    expect(
        &errs(&text),
        21,
        5,
        "family[0].a",
        "expected a table, found date-time",
    );
}

#[test]
fn unsupported_schema_version_and_format() {
    // Schema 2 is read since card MB-01; 3 is not.
    let text = BASE.replace("schema_version = 1", "schema_version = 3");
    let e = errs(&text);
    assert_eq!(e.len(), 1);
    expect(
        &e,
        2,
        18,
        "schema_version",
        "unsupported schema_version 3 (this build reads 1 and 2)",
    );
    let text = BASE.replace("format = \"notele-sport\"", "format = \"foo\"");
    let e = errs(&text);
    assert_eq!(e.len(), 1);
    expect(
        &e,
        1,
        10,
        "format",
        "expected \"notele-sport\", found \"foo\"",
    );
    let text = BASE.replace("schema_version = 1", "schema_version = \"1\"");
    expect(
        &errs(&text),
        2,
        18,
        "schema_version",
        "expected an integer, found string",
    );
    let text = BASE.replace("format = \"notele-sport\"\n", "");
    expect(&errs(&text), 1, 1, "format", "missing required key");
}

#[test]
fn length_without_unit() {
    let text = format!("{BASE}{}", FAMILY.replace("width = \"w\"", "width = 4"));
    let e = errs(&text);
    expect(
        &e,
        23,
        9,
        "family[0].width",
        "a length needs a unit (for example 4 in)",
    );
    // For a quoted expression the position is its first token.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"2 * 3\"")
    );
    expect(&errs(&text), 23, 10, "family[0].width", "needs a unit");
    let text = BASE.replace("x_min = \"-10 m\"", "x_min = -10");
    expect(
        &errs(&text),
        15,
        col_of(&text, 15, "-10"),
        "frame.extent.x_min",
        "needs a unit",
    );
}

#[test]
fn expression_errors_point_at_the_token() {
    // Type error at the operator's column.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"w + 1\"")
    );
    let e = errs(&text);
    expect(
        &e,
        23,
        12,
        "family[0].width",
        "'+' cannot combine length and number",
    );
    // Unknown name.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"w * q\"")
    );
    expect(&errs(&text), 23, 14, "family[0].width", "unknown name 'q'");
    // Unknown unit.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"3 ft\"")
    );
    expect(&errs(&text), 23, 12, "family[0].width", "unknown unit 'ft'");
    // Syntax error inside the expression.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"w +\"")
    );
    expect(
        &errs(&text),
        23,
        13,
        "family[0].width",
        "expected a value, found end of expression",
    );
    // A literal string gets the same treatment.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = 'w * q'")
    );
    expect(&errs(&text), 23, 14, "family[0].width", "unknown name 'q'");
    // A string with an escape points at the string start.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"w\\t* q\"")
    );
    expect(&errs(&text), 23, 9, "family[0].width", "unknown name 'q'");
    // Nesting too deep: the 33rd parenthesis.
    let deep = format!("width = \"{}w{}\"", "(".repeat(33), ")".repeat(33));
    let text = format!("{BASE}{}", FAMILY.replace("width = \"w\"", &deep));
    expect(
        &errs(&text),
        23,
        9 + 1 + 33,
        "family[0].width",
        "nested deeper than 32 levels",
    );
    // Too long.
    let long = format!("width = \"w{}\"", " ".repeat(1024));
    let text = format!("{BASE}{}", FAMILY.replace("width = \"w\"", &long));
    expect(&errs(&text), 23, 10, "family[0].width", "1025 bytes");
    // Loop variable outside a counted family.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"w * i\"")
    );
    expect(
        &errs(&text),
        23,
        14,
        "family[0].width",
        "loop variable 'i' is only defined in a family with count",
    );
    // Bool expression wanted.
    let text = format!("{BASE}{FAMILY}count = 2\nwhen = \"i\"\n");
    expect(
        &errs(&text),
        25,
        9,
        "family[0].when",
        "expected bool, found number",
    );
}

#[test]
fn cycles() {
    let text = format!(
        "{BASE}[state.s]\ntype = \"number\"\ninitial = 1\n[derived]\na = \"b + 1\"\nb = \"a + 1\"\nc = \"a\"\n"
    );
    let e = errs(&text);
    assert_eq!(e.len(), 1, "no cascade onto c:\n{}", show(&e));
    expect(&e, 20, 1, "derived.a", "derived cycle: a -> b -> a");
    let text = BASE.replace(
        "w = { value = \"1 m\", basis = \"choice\", note = \"n\" }",
        "p = \"q + 1\"\nq = \"p * 2\"\nr = \"p\"",
    );
    let e = errs(&text);
    assert_eq!(e.len(), 1, "{}", show(&e));
    expect(&e, 13, 1, "constants.p", "constant cycle: p -> q -> p");
    let text = BASE.replace("w = { value = \"1 m\"", "w = { value = \"w + 1 m\"");
    expect(&errs(&text), 13, 1, "constants.w", "constant cycle: w -> w");
}

#[test]
fn duplicate_ids_and_names() {
    let text = format!("{BASE}{FAMILY}{FAMILY}");
    let e = errs(&text);
    assert_eq!(e.len(), 1, "{}", show(&e));
    expect(&e, 25, 6, "family[1].id", "family id 'f' is already used");
    let text = format!(
        "{BASE}{GRAPHIC}{}",
        GRAPHIC.replace("name = \"g\"", "name = \"h\"")
    );
    expect(
        &errs(&text),
        31,
        6,
        "graphic[1].id",
        "graphic id 1 is already used",
    );
    let text = format!("{BASE}{GRAPHIC}{}", GRAPHIC.replace("id = 1", "id = 2"));
    expect(
        &errs(&text),
        32,
        8,
        "graphic[1].name",
        "graphic name 'g' is already used",
    );
    let text = format!(
        "{BASE}[[action]]\nname = \"a\"\nset = {{}}\n[[action]]\nname = \"a\"\nset = {{}}\n"
    );
    expect(
        &errs(&text),
        20,
        8,
        "action[1].name",
        "action name 'a' is already used",
    );
    let text = BASE.replace(
        "[[source]]\nid = \"s\"\nedition = \"e\"\n",
        "[[source]]\nid = \"s\"\nedition = \"e\"\n[[source]]\nid = \"s\"\nedition = \"e2\"\n",
    );
    expect(
        &errs(&text),
        8,
        1,
        "source[1]",
        "source id 's' is already used",
    );
}

#[test]
fn enum_errors() {
    let text =
        format!("{BASE}[state.k]\ntype = \"enum\"\nenum = \"kind\"\ninitial = \"kind.zz\"\n");
    expect(
        &errs(&text),
        19,
        17,
        "state.k.initial",
        "enumeration 'kind' has no variant 'zz'",
    );
    let text = format!("{BASE}[state.k]\ntype = \"enum\"\nenum = \"nope\"\ninitial = \"kind.a\"\n");
    expect(
        &errs(&text),
        18,
        8,
        "state.k.enum",
        "unknown enumeration type 'nope'",
    );
    let text = format!("{BASE}[state.k]\ntype = \"enum\"\ninitial = \"kind.a\"\n");
    expect(
        &errs(&text),
        16,
        1,
        "state.k.enum",
        "type = \"enum\" needs an enum type name",
    );
    let text = format!("{BASE}[state.k]\ntype = \"number\"\nenum = \"kind\"\ninitial = 1\n");
    expect(
        &errs(&text),
        18,
        8,
        "state.k.enum",
        "'enum' is only allowed with type = \"enum\"",
    );
    let text = BASE.replace("kind = [\"a\", \"b\"]", "kind = [\"a\", \"a\"]");
    expect(
        &errs(&text),
        11,
        14,
        "enums.kind[1]",
        "variant 'a' is listed twice",
    );
    let text = BASE.replace("kind = [\"a\", \"b\"]", "kind = []");
    expect(&errs(&text), 11, 8, "enums.kind", "at least one variant");
}

#[test]
fn constant_basis_rules() {
    let text = BASE.replace(
        "w = { value = \"1 m\", basis = \"choice\", note = \"n\" }",
        "w = \"1 m\"",
    );
    let e = errs(&text);
    expect(
        &e,
        13,
        5,
        "constants.w",
        "a literal constant needs the table form with a basis",
    );
    let text = BASE.replace("basis = \"choice\", note = \"n\"", "basis = \"documented\"");
    let e = errs(&text);
    expect(
        &e,
        13,
        col_of(&text, 13, "\"documented\""),
        "constants.w.basis",
        "basis \"documented\" needs a source and a rule",
    );
    let text = BASE.replace(
        "basis = \"choice\", note = \"n\"",
        "basis = \"inferred\", rule = \"1\"",
    );
    expect(
        &errs(&text),
        13,
        col_of(&text, 13, "\"inferred\""),
        "constants.w.basis",
        "basis \"inferred\" needs a source and a rule",
    );
    let text = BASE.replace(
        "basis = \"choice\", note = \"n\"",
        "basis = \"documented\", source = \"nope\", rule = \"1\"",
    );
    expect(
        &errs(&text),
        13,
        col_of(&text, 13, "\"nope\""),
        "constants.w.source",
        "unknown source id 'nope'; declared: s",
    );
    let text = BASE.replace("basis = \"choice\", note = \"n\"", "basis = \"choice\"");
    expect(
        &errs(&text),
        13,
        col_of(&text, 13, "\"choice\""),
        "constants.w.basis",
        "basis \"choice\" needs a note",
    );
    let text = BASE.replace(
        "basis = \"choice\", note = \"n\"",
        "basis = \"guess\", note = \"n\"",
    );
    expect(
        &errs(&text),
        13,
        col_of(&text, 13, "\"guess\""),
        "constants.w.basis",
        "'guess' is not one of documented, inferred, choice",
    );
    let text = BASE.replace(
        "w = { value = \"1 m\", basis = \"choice\", note = \"n\" }",
        "w = { basis = \"choice\", note = \"n\" }",
    );
    expect(
        &errs(&text),
        13,
        5,
        "constants.w.value",
        "missing required key",
    );
    // A non-literal constant may use the plain form.
    let text = BASE.replace("[frame]", "v = \"w * 2\"\n[frame]");
    load("plain derived constant", &text);
}

#[test]
fn state_declaration_errors() {
    let text = format!("{BASE}[state.s]\ntype = \"number\"\nmin = 0\nmax = 4\ninitial = 5\n");
    expect(
        &errs(&text),
        20,
        11,
        "state.s.initial",
        "5 is above the maximum 4",
    );
    let text = format!("{BASE}[state.s]\ntype = \"number\"\nmin = 0\ninitial = -1\n");
    expect(
        &errs(&text),
        19,
        11,
        "state.s.initial",
        "-1 is below the minimum 0",
    );
    let text = format!("{BASE}[state.s]\ntype = \"number\"\ninteger = true\ninitial = 1.5\n");
    expect(
        &errs(&text),
        19,
        11,
        "state.s.initial",
        "1.5 is not an integer",
    );
    let text = format!("{BASE}[state.s]\ntype = \"number\"\nmin = 4\nmax = 0\ninitial = 2\n");
    expect(
        &errs(&text),
        16,
        1,
        "state.s.min",
        "min (4) is greater than max (0)",
    );
    let text = format!("{BASE}[state.s]\ntype = \"length\"\ninitial = 2\n");
    expect(&errs(&text), 18, 11, "state.s.initial", "needs a unit");
    let text = format!("{BASE}[state.s]\ntype = \"bool\"\ninitial = 1\n");
    expect(
        &errs(&text),
        18,
        11,
        "state.s.initial",
        "expected bool, found number",
    );
    let text = format!("{BASE}[state.s]\ntype = \"bool\"\ninteger = true\ninitial = true\n");
    expect(
        &errs(&text),
        18,
        11,
        "state.s.integer",
        "'integer' is only allowed with type = \"number\"",
    );
    let text = format!("{BASE}[state.s]\ntype = \"bool\"\nmin = 0\ninitial = true\n");
    expect(
        &errs(&text),
        18,
        7,
        "state.s.min",
        "'min' is only allowed with type = \"number\" or \"length\"",
    );
    let text = format!("{BASE}[state.s]\ntype = \"number\"\n");
    expect(
        &errs(&text),
        16,
        1,
        "state.s.initial",
        "missing required key",
    );
    let text = format!("{BASE}[state.s]\ntype = \"text\"\ninitial = 1\n");
    expect(
        &errs(&text),
        17,
        8,
        "state.s.type",
        "'text' is not one of length, number, bool, enum",
    );
    // Initial that depends on state is not a constant expression.
    let text = format!(
        "{BASE}[state.s]\ntype = \"number\"\ninitial = 1\n[state.t]\ntype = \"number\"\ninitial = \"s\"\n"
    );
    expect(
        &errs(&text),
        21,
        12,
        "state.t.initial",
        "state variable 's' cannot be used here",
    );
}

#[test]
fn layout_errors() {
    // A point outside the extent.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace(
            "a = { x = \"0 m\", y = \"0 m\" }",
            "a = { x = \"20 m\", y = \"0 m\" }"
        )
    );
    let e = errs(&text);
    expect(
        &e,
        21,
        5,
        "family[0].a",
        "marking 'f' has a point (20.0000, 0.0000) outside the extent",
    );
    // Reported once per family even with many instances.
    let text = format!("{BASE}{FAMILY}count = 5\n").replace(
        "a = { x = \"0 m\", y = \"0 m\" }",
        "a = { x = \"20 m\", y = \"0 m\" }",
    );
    assert_eq!(errs(&text).len(), 1);
    // Degenerate polygon.
    let poly = FAMILY.replace(
        "shape = \"stripe\"\na = { x = \"0 m\", y = \"0 m\" }\nb = { x = \"1 m\", y = \"0 m\" }\nwidth = \"w\"\n",
        "shape = \"polygon\"\nvertices = [{ x = \"0 m\", y = \"0 m\" }, { x = \"1 m\", y = \"0 m\" }, { x = \"2 m\", y = \"0 m\" }]\n",
    );
    let text = format!("{BASE}{poly}");
    expect(
        &errs(&text),
        21,
        12,
        "family[0].vertices",
        "polygon is degenerate",
    );
    // Too few vertices.
    let text = text.replace(", { x = \"2 m\", y = \"0 m\" }", "");
    expect(
        &errs(&text),
        21,
        12,
        "family[0].vertices",
        "a polygon needs 3 to 64 vertices, found 2",
    );
    // Non-integral ordinal.
    let text = format!("{BASE}{FAMILY}count = 2\nordinal = \"i + 0.5\"\n");
    expect(
        &errs(&text),
        25,
        11,
        "family[0].ordinal",
        "ordinal evaluates to 0.5 for i=0: not an integer within i32",
    );
    // count_j without count.
    let text = format!("{BASE}{FAMILY}count_j = 2\n");
    expect(
        &errs(&text),
        24,
        11,
        "family[0].count_j",
        "count_j needs count",
    );
    // Zero stripe width.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"0 m\"")
    );
    expect(
        &errs(&text),
        23,
        9,
        "family[0].width",
        "stripe width evaluates to 0 m : must be > 0",
    );
    // Empty rect.
    let rect = FAMILY.replace(
        "shape = \"stripe\"\na = { x = \"0 m\", y = \"0 m\" }\nb = { x = \"1 m\", y = \"0 m\" }\nwidth = \"w\"\n",
        "shape = \"rect\"\nx_min = \"1 m\"\nx_max = \"1 m\"\ny_min = \"0 m\"\ny_max = \"1 m\"\n",
    );
    let text = format!("{BASE}{rect}");
    expect(&errs(&text), 21, 9, "family[0].x_min", "rect is empty");
    // Extent inverted.
    let text = BASE.replace("x_max = \"10 m\"", "x_max = \"-20 m\"");
    expect(
        &errs(&text),
        15,
        10,
        "frame.extent",
        "x_min (-10 m) must be less than x_max (-20 m)",
    );
    // Division by zero at load time, located at the operator.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("width = \"w\"", "width = \"w / 0\"")
    );
    expect(
        &errs(&text),
        23,
        12,
        "family[0].width",
        "result is not finite",
    );
    // Too many markings.
    let text = format!("{BASE}{FAMILY}count = 1000\ncount_j = 11\n");
    expect(&errs(&text), 16, 1, "family[0]", "more than 10000 markings");
    // Bad class and shape words.
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("class = \"line\"", "class = \"dot\"")
    );
    expect(
        &errs(&text),
        19,
        9,
        "family[0].class",
        "'dot' is not one of line, short_mark, glyph, region",
    );
    let text = format!(
        "{BASE}{}",
        FAMILY.replace("id = \"f\"\nlabel", "id = \"F-1\"\nlabel")
    );
    expect(
        &errs(&text),
        17,
        6,
        "family[0].id",
        "'F-1' is not an identifier",
    );
}

fn arc_of(m: &crate::field::Marking) -> crate::field::ArcBand {
    match &m.geometry {
        crate::field::MarkingGeometry::Arc {
            centre,
            radius_m,
            start_rad,
            sweep_rad,
            width_m,
        } => {
            let band =
                crate::field::ArcBand::new(*centre, *radius_m, *start_rad, *sweep_rad, *width_m)
                    .unwrap_or_else(|e| panic!("{}: stored arc is not a valid band: {e}", m.id));
            assert_eq!(
                (band.start_rad, band.sweep_rad),
                (*start_rad, *sweep_rad),
                "{}: stored arc is normalised",
                m.id
            );
            band
        }
        other => panic!("{} is not an arc: {other:?}", m.id),
    }
}

#[test]
fn arc_families_load_normalised() {
    use std::f64::consts::{FRAC_PI_2, PI, TAU};
    // One normalised arc per count.
    let text = format!("{BASE}{ARC_FAMILY}count = 2\n").replace(
        "centre = { x = \"0 m\", y = \"0 m\" }",
        "centre = { x = \"i * 2 m\", y = \"0 m\" }",
    );
    let d = load("arc family", &text);
    assert_eq!(d.markings().len(), 2);
    assert_eq!(d.families()[0].markings, 2);
    for (k, m) in d.markings().iter().enumerate() {
        assert_eq!(m.id, format!("f#{k}"));
        assert_eq!(m.ordinal, Some(k as i32));
        assert_eq!(m.class, MarkingClass::Line);
        let band = arc_of(m);
        assert_eq!(band.centre.x, 2.0 * k as f64);
        assert_eq!(band.centre.y, 0.0);
        assert_eq!(band.radius_m, 3.0);
        assert_eq!(band.start_rad, 0.0);
        assert_eq!(band.sweep_rad, PI);
        assert_eq!(band.width_m, 1.0);
        assert!(!band.is_full());
    }
    // A negative sweep is normalised: start += sweep, sweep = -sweep.
    let text = format!("{BASE}{ARC_FAMILY}")
        .replace("start = 0", "start = \"pi / 2\"")
        .replace("sweep = \"pi\"", "sweep = \"-pi\"");
    let d = load("negative sweep", &text);
    let band = arc_of(&d.markings()[0]);
    assert_eq!(band.start_rad, -FRAC_PI_2);
    assert_eq!(band.sweep_rad, PI);
    // A full circle.
    let text = format!("{BASE}{ARC_FAMILY}").replace("sweep = \"pi\"", "sweep = \"2 * pi\"");
    let band = arc_of(&load("full circle", &text).markings()[0]);
    assert_eq!(band.sweep_rad, TAU);
    assert!(band.is_full());
    // The band may touch the extent: outer edge exactly at y = 5 m.
    let text = format!("{BASE}{ARC_FAMILY}").replace("radius = \"3 m\"", "radius = \"4.5 m\"");
    load("touching the extent", &text);
    // Through the field model and the shape accessor.
    let fm = d.field_model(crate::field::SurfaceModel::Flat, 1);
    assert!(
        fm.markings[0]
            .geometry
            .arc_band()
            .is_some_and(|r| r.is_ok())
    );
    // An arc graphic loads too.
    load("base+arc graphic", &format!("{BASE}{ARC_GRAPHIC}"));
}

#[test]
fn arc_family_errors() {
    // Width <= 0, at `width`.
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("width = \"w\"", "width = \"0 m\"")
    );
    expect(
        &errs(&text),
        25,
        9,
        "family[0].width",
        "arc width evaluates to 0 m : must be > 0",
    );
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("width = \"w\"", "width = \"-w\"")
    );
    expect(
        &errs(&text),
        25,
        9,
        "family[0].width",
        "arc width evaluates to -1 m : must be > 0",
    );
    // Radius <= width / 2, at `radius`.
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("radius = \"3 m\"", "radius = \"0.4 m\"")
    );
    expect(
        &errs(&text),
        22,
        10,
        "family[0].radius",
        "arc radius evaluates to 0.4 m : must be greater than half the width (0.5 m)",
    );
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("radius = \"3 m\"", "radius = \"w / 2\"")
    );
    expect(
        &errs(&text),
        22,
        10,
        "family[0].radius",
        "arc radius evaluates to 0.5 m",
    );
    // Sweep zero or beyond a full turn, at `sweep`.
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("sweep = \"pi\"", "sweep = 0")
    );
    expect(
        &errs(&text),
        24,
        9,
        "family[0].sweep",
        "arc sweep evaluates to 0 rad : must be non-zero and at most 2 pi in magnitude",
    );
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("sweep = \"pi\"", "sweep = \"3 * pi\"")
    );
    expect(
        &errs(&text),
        24,
        9,
        "family[0].sweep",
        "must be non-zero and at most 2 pi",
    );
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("sweep = \"pi\"", "sweep = \"-2 * pi - 0.001\"")
    );
    expect(
        &errs(&text),
        24,
        9,
        "family[0].sweep",
        "arc sweep evaluates to -6.28",
    );
    // The whole band outside the extent, at `centre`.
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace(
            "centre = { x = \"0 m\", y = \"0 m\" }",
            "centre = { x = \"8 m\", y = \"0 m\" }"
        )
    );
    let e = errs(&text);
    assert_eq!(e.len(), 1, "{}", show(&e));
    expect(
        &e,
        21,
        10,
        "family[0].centre",
        "marking 'f' has an arc band spanning x 4.5000..11.5000, y 0.0000..3.5000, outside the extent x -10.0000..10.0000, y -5.0000..5.0000",
    );
    // A half circle whose end caps fit but whose outer edge does not.
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("radius = \"3 m\"", "radius = \"4.6 m\"")
    );
    expect(&errs(&text), 21, 10, "family[0].centre", "y 0.0000..5.1000");
    // Reported once per family even with many instances.
    let text = format!("{BASE}{ARC_FAMILY}count = 5\n").replace(
        "centre = { x = \"0 m\", y = \"0 m\" }",
        "centre = { x = \"8 m\", y = \"0 m\" }",
    );
    assert_eq!(errs(&text).len(), 1);
    // Wrong types and a missing key.
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("start = 0", "start = \"1 m\"")
    );
    expect(
        &errs(&text),
        23,
        10,
        "family[0].start",
        "expected number, found length",
    );
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("radius = \"3 m\"", "radius = 3")
    );
    expect(&errs(&text), 22, 10, "family[0].radius", "needs a unit");
    let text = format!("{BASE}{}", ARC_FAMILY.replace("sweep = \"pi\"\n", ""));
    expect(
        &errs(&text),
        16,
        1,
        "family[0].sweep",
        "missing required key",
    );
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("centre = { x = \"0 m\", y = \"0 m\" }\n", "")
    );
    expect(
        &errs(&text),
        16,
        1,
        "family[0].centre",
        "missing required key",
    );
    // Unknown shape word lists arc.
    let text = format!(
        "{BASE}{}",
        ARC_FAMILY.replace("shape = \"arc\"", "shape = \"ring\"")
    );
    expect(
        &errs(&text),
        20,
        9,
        "family[0].shape",
        "'ring' is not one of stripe, rect, polygon, arc",
    );
    let text = format!(
        "{BASE}{}",
        ARC_GRAPHIC.replace("shape = \"arc\"", "shape = \"ring\"")
    );
    expect(
        &errs(&text),
        22,
        9,
        "graphic[0].shape",
        "'ring' is not one of stripe, area, arc",
    );
}

#[test]
fn arc_shapes_reject_stripe_and_polygon_keys() {
    for key in [
        "a = { x = \"0 m\", y = \"0 m\" }",
        "b = { x = \"1 m\", y = \"0 m\" }",
        "vertices = []",
    ] {
        let name = key.split(' ').next().unwrap();
        let text = format!("{BASE}{ARC_FAMILY}{key}\n");
        let e = errs(&text);
        assert_eq!(e.len(), 1, "{}", show(&e));
        expect(&e, 26, 1, &format!("family[0].{name}"), "unknown key");
        let text = format!("{BASE}{ARC_GRAPHIC}{key}\n");
        let e = errs(&text);
        assert_eq!(e.len(), 1, "{}", show(&e));
        expect(&e, 32, 1, &format!("graphic[0].{name}"), "unknown key");
    }
    // And a stripe does not take arc keys.
    let text = format!("{BASE}{FAMILY}radius = \"1 m\"\n");
    expect(&errs(&text), 24, 1, "family[0].radius", "unknown key");
    let text = format!("{BASE}{GRAPHIC}sweep = 1\n");
    expect(&errs(&text), 30, 1, "graphic[0].sweep", "unknown key");
}

#[test]
fn name_collisions() {
    let text = format!("{BASE}[state.m]\ntype = \"number\"\ninitial = 1\n");
    expect(
        &errs(&text),
        16,
        8,
        "state.m",
        "name 'm' is already used as a unit",
    );
    let text = format!("{BASE}[state.w]\ntype = \"number\"\ninitial = 1\n");
    expect(
        &errs(&text),
        16,
        8,
        "state.w",
        "name 'w' is already used as a constant",
    );
    let text = format!("{BASE}[state.kind]\ntype = \"number\"\ninitial = 1\n");
    expect(
        &errs(&text),
        16,
        8,
        "state.kind",
        "already used as an enumeration type",
    );
    let text = format!("{BASE}[state.i]\ntype = \"number\"\ninitial = 1\n");
    expect(
        &errs(&text),
        16,
        8,
        "state.i",
        "name 'i' is already used as a loop variable",
    );
    let text = format!("{BASE}[state.s]\ntype = \"number\"\ninitial = 1\n[derived]\ns = \"1\"\n");
    expect(
        &errs(&text),
        20,
        1,
        "derived.s",
        "name 's' is already used as a state variable",
    );
    let text = format!("{BASE}[derived]\nmax = \"1\"\n");
    expect(
        &errs(&text),
        17,
        1,
        "derived.max",
        "'max' is a keyword of the expression language",
    );
    let text = BASE.replace("m = 1.0", "m = 1.0\nif = 2.0");
    expect(&errs(&text), 10, 1, "units.if", "'if' is a keyword");
    let text = BASE.replace(
        "kind = [\"a\", \"b\"]",
        "kind = [\"a\", \"b\"]\nm = [\"x\"]",
    );
    expect(
        &errs(&text),
        12,
        1,
        "enums.m",
        "name 'm' is already used as a unit",
    );
    let text = format!(
        "{BASE}[state.s]\ntype = \"number\"\ninitial = 1\n[[action]]\nname = \"a\"\nparams = {{ w = {{ type = \"number\" }} }}\nset = {{ s = \"w\" }}\n"
    );
    expect(
        &errs(&text),
        21,
        col_of(&text, 21, "w"),
        "action[0].params.w",
        "parameter 'w' collides with a constant of the same name",
    );
    // Graphic and action names are separate namespaces: a graphic may share a
    // name with a constant.
    let text = format!("{BASE}{}", GRAPHIC.replace("name = \"g\"", "name = \"w\""));
    load("graphic named like a constant", &text);
}

#[test]
fn action_and_graphic_errors() {
    let text = format!(
        "{BASE}[state.s]\ntype = \"number\"\nmin = 0\nmax = 4\ninitial = 1\n[[action]]\nname = \"a\"\nset = {{ t = \"1\" }}\n"
    );
    expect(
        &errs(&text),
        23,
        9,
        "action[0].set.t",
        "'t' is not a state variable",
    );
    let text = format!(
        "{BASE}[state.s]\ntype = \"number\"\ninitial = 1\n[[action]]\nname = \"a\"\nset = {{ s = \"1 m\" }}\n"
    );
    expect(
        &errs(&text),
        21,
        14,
        "action[0].set.s",
        "expected number, found length",
    );
    let text = format!(
        "{BASE}[state.s]\ntype = \"number\"\ninitial = 1\n[[action]]\nname = \"a\"\nrequire = \"s\"\nset = {{ s = \"1\" }}\n"
    );
    expect(
        &errs(&text),
        21,
        12,
        "action[0].require",
        "expected bool, found number",
    );
    let text = format!("{BASE}[[action]]\nname = \"a\"\n");
    expect(&errs(&text), 16, 1, "action[0].set", "missing required key");
    let text = format!(
        "{BASE}{}",
        GRAPHIC.replace("colour = [1, 1, 1]", "colour = [1, 1]")
    );
    expect(
        &errs(&text),
        26,
        10,
        "graphic[0].colour",
        "colour needs three components, found 2",
    );
    let text = format!(
        "{BASE}{}",
        GRAPHIC.replace("colour = [1, 1, 1]", "colour = [1, \"w\", 1]")
    );
    expect(
        &errs(&text),
        26,
        15,
        "graphic[0].colour[1]",
        "expected number, found length",
    );
    let text = format!(
        "{BASE}{}",
        GRAPHIC.replace("take_fade_frames = 6", "take_fade_frames = 601")
    );
    expect(
        &errs(&text),
        21,
        20,
        "graphic[0].take_fade_frames",
        "601 is outside 0..=600",
    );
    let text = format!("{BASE}{}", GRAPHIC.replace("id = 1", "id = 0"));
    expect(&errs(&text), 17, 6, "graphic[0].id", "0 is outside 1..=");
    let text = format!(
        "{BASE}{}",
        GRAPHIC.replace("plane = \"over_all\"", "plane = \"top\"")
    );
    expect(
        &errs(&text),
        19,
        9,
        "graphic[0].plane",
        "'top' is not one of under_foreground, over_all",
    );
    let text = format!("{BASE}{GRAPHIC}anchor = {{ x = 1, heading = \"0\" }}\n");
    expect(&errs(&text), 30, 16, "graphic[0].anchor.x", "needs a unit");
    let text = format!(
        "{BASE}{}",
        GRAPHIC.replace("visible = true", "visible = \"nothing\"")
    );
    expect(
        &errs(&text),
        20,
        12,
        "graphic[0].visible",
        "unknown name 'nothing'",
    );
}

#[test]
fn file_level_errors() {
    let e = errs("");
    expect(&e, 1, 1, "format", "missing required key");
    let big = format!("{BASE}# {}\n", "x".repeat(1024 * 1024));
    let e = errs(&big);
    assert_eq!(e.len(), 1);
    expect(&e, 1, 1, "file", "the limit is 1048576 (1 MiB)");
    let text = BASE.replace("id = \"err-test\"", "id = \"Err Test\"");
    expect(
        &errs(&text),
        3,
        6,
        "id",
        "'Err Test' is not a valid id ([a-z0-9-]+)",
    );
    let text = BASE.replace("[frame]\nextent = { x_min = \"-10 m\", x_max = \"10 m\", y_min = \"-5 m\", y_max = \"5 m\" }\n", "");
    expect(&errs(&text), 1, 1, "frame", "missing required key");
}

#[test]
fn independent_errors_are_all_collected_in_file_order() {
    let text = format!(
        "{}{}{}",
        BASE.replace("[[source]]", "bogus = 1\n[[source]]"),
        FAMILY.replace("width = \"w\"", "width = \"w + 1\""),
        GRAPHIC.replace("opacity = 1", "opacity = \"q\"")
    );
    let e = errs(&text);
    assert_eq!(e.len(), 3, "{}", show(&e));
    assert_eq!(e[0].key, "bogus");
    assert_eq!(e[1].key, "family[0].width");
    assert_eq!(e[2].key, "graphic[0].opacity");
    assert!(
        e.windows(2)
            .all(|w| (w[0].line, w[0].col) <= (w[1].line, w[1].col))
    );
    expect(&e, 24, 12, "family[0].width", "'+' cannot combine");
    expect(&e, 36, 12, "graphic[0].opacity", "unknown name 'q'");
    let all = LoadErrors { errors: e.clone() };
    assert_eq!(all.to_string().lines().count(), 3);
    assert!(
        all.to_string()
            .starts_with("t.toml:5:1: bogus: unknown key\n")
    );
}
