//! Unit tests of the expression language through the real parser, checker
//! and evaluator (docs/SPEC.md §9.3): precedence, the typing table,
//! short-circuit and lazy `if`, `clamp`, non-finite results, limits.

use super::*;

/// A small sport with every value type in scope: constants `c_num`, `c_len`,
/// state `n` (number), `l` (length), `b` (bool), `e` (enum `kind`), derived
/// `d_num`.
const SPORT: &str = r#"
format = "notele-sport"
schema_version = 1
id = "expr-test"
name = "expression test sport"

[[source]]
id = "t"
edition = "test"

[units]
m = 1.0
cm = 0.01
yd = 0.9144

[enums]
kind = ["alpha", "beta", "gamma"]
other = ["x"]

[constants]
c_num = { value = 2, basis = "choice", note = "test" }
c_len = { value = "3 m", basis = "choice", note = "test" }
c_half = "c_len / c_num"

[frame]
extent = { x_min = "-10 m", x_max = "10 m", y_min = "-5 m", y_max = "5 m" }

[state.n]
type = "number"
initial = 4

[state.l]
type = "length"
initial = "6 m"

[state.b]
type = "bool"
initial = true

[state.e]
type = "enum"
enum = "kind"
initial = "kind.beta"

[derived]
d_num = "n * 2"
"#;

fn sport() -> SportDefinition {
    load("expr.toml", SPORT)
}

fn ok(d: &SportDefinition, src: &str) -> Value {
    let c = d
        .compile_for_test(src)
        .unwrap_or_else(|e| panic!("{src}: {e:?}"));
    d.eval_for_test(&c, &d.initial_state())
        .unwrap_or_else(|e| panic!("{src}: {e}"))
}

fn ty(d: &SportDefinition, src: &str) -> ValueType {
    let c = d
        .compile_for_test(src)
        .unwrap_or_else(|e| panic!("{src}: {e:?}"));
    SportDefinition::ty_for_test(&c)
}

/// `(byte offset, message)` of the first error.
fn err(d: &SportDefinition, src: &str) -> (usize, String) {
    match d.compile_for_test(src) {
        Ok(c) => panic!("{src} checked as {:?}", c.ty),
        Err(e) => e,
    }
}

fn num(v: Value) -> f64 {
    match v {
        Value::Number(x) => x,
        other => panic!("{other:?}"),
    }
}

fn len(v: Value) -> f64 {
    match v {
        Value::Length(x) => x,
        other => panic!("{other:?}"),
    }
}

#[test]
fn precedence_and_associativity() {
    let d = sport();
    assert_eq!(num(ok(&d, "1 + 2 * 3")), 7.0);
    assert_eq!(num(ok(&d, "(1 + 2) * 3")), 9.0);
    assert_eq!(num(ok(&d, "10 - 4 - 3")), 3.0);
    assert_eq!(num(ok(&d, "16 / 4 / 2")), 2.0);
    assert_eq!(num(ok(&d, "-2 * 3")), -6.0);
    assert_eq!(num(ok(&d, "- -2")), 2.0);
    assert_eq!(num(ok(&d, "2 * -3")), -6.0);
    assert_eq!(ok(&d, "1 < 2 and not false or false"), Value::Bool(true));
    assert_eq!(ok(&d, "false and true or true"), Value::Bool(true));
    assert_eq!(ok(&d, "not 1 == 2"), Value::Bool(true));
    assert_eq!(num(ok(&d, "if true then 1 else 2 + 10")), 1.0);
    assert_eq!(num(ok(&d, "if false then 1 else 2 + 10")), 12.0);
    assert_eq!(num(ok(&d, "(if true then 1 else 2) + 10")), 11.0);
    assert_eq!(num(ok(&d, "if n > 3 then if b then 1 else 2 else 3")), 1.0);
    assert_eq!(num(ok(&d, "min(3, 1) + max(2, 5)")), 6.0);
    assert_eq!(num(ok(&d, "clamp(7, 0, 5)")), 5.0);
    assert_eq!(num(ok(&d, "1.5e1 + 2.5")), 17.5);
}

#[test]
fn names_units_and_enum_literals() {
    let d = sport();
    assert_eq!(len(ok(&d, "3 m")), 3.0);
    assert_eq!(len(ok(&d, "3m")), 3.0);
    assert_eq!(len(ok(&d, "250 cm")), 2.5);
    assert_eq!(len(ok(&d, "2 yd + 1 m")), 2.0 * 0.9144 + 1.0);
    assert_eq!(num(ok(&d, "c_num")), 2.0);
    assert_eq!(len(ok(&d, "c_len")), 3.0);
    assert_eq!(len(ok(&d, "c_half")), 1.5);
    assert_eq!(num(ok(&d, "n")), 4.0);
    assert_eq!(len(ok(&d, "l")), 6.0);
    assert_eq!(ok(&d, "b"), Value::Bool(true));
    assert_eq!(ok(&d, "e"), Value::Enum(EnumValue::new("kind", "beta")));
    assert_eq!(
        ok(&d, "kind.gamma"),
        Value::Enum(EnumValue::new("kind", "gamma"))
    );
    assert_eq!(ok(&d, "e == kind.beta"), Value::Bool(true));
    assert_eq!(ok(&d, "e != kind.alpha"), Value::Bool(true));
    assert_eq!(num(ok(&d, "d_num")), 8.0);
    assert_eq!(num(ok(&d, "if e == kind.beta then 1 else 0")), 1.0);
    assert_eq!(
        ok(&d, "if b then kind.alpha else kind.gamma"),
        Value::Enum(EnumValue::new("kind", "alpha"))
    );
}

#[test]
fn typing_table() {
    let d = sport();
    // Allowed.
    assert_eq!(ty(&d, "1 + 2"), ValueType::Number);
    assert_eq!(ty(&d, "1 m + 2 m"), ValueType::Length);
    assert_eq!(ty(&d, "1 m - l"), ValueType::Length);
    assert_eq!(ty(&d, "2 * 3 m"), ValueType::Length);
    assert_eq!(ty(&d, "3 m * 2"), ValueType::Length);
    assert_eq!(ty(&d, "3 m / 2"), ValueType::Length);
    assert_eq!(ty(&d, "3 m / 2 m"), ValueType::Number);
    assert_eq!(ty(&d, "2 * 3"), ValueType::Number);
    assert_eq!(ty(&d, "4 / 2"), ValueType::Number);
    assert_eq!(ty(&d, "-l"), ValueType::Length);
    assert_eq!(ty(&d, "-n"), ValueType::Number);
    assert_eq!(ty(&d, "not b"), ValueType::Bool);
    assert_eq!(ty(&d, "1 < 2"), ValueType::Bool);
    assert_eq!(ty(&d, "1 m <= l"), ValueType::Bool);
    assert_eq!(ty(&d, "b == true"), ValueType::Bool);
    assert_eq!(ty(&d, "e == kind.alpha"), ValueType::Bool);
    assert_eq!(ty(&d, "b and b or not b"), ValueType::Bool);
    assert_eq!(ty(&d, "if b then l else 2 m"), ValueType::Length);
    assert_eq!(ty(&d, "min(l, 2 m)"), ValueType::Length);
    assert_eq!(ty(&d, "clamp(n, 0, 4)"), ValueType::Number);
    assert_eq!(
        ty(&d, "if b then e else kind.alpha"),
        ValueType::Enum(String::new())
    );

    // Forbidden, each reported at the operator's offset.
    let cases: &[(&str, usize, &str)] = &[
        ("1 m * 2 m", 4, "'*' cannot combine length and length"),
        ("1 + 2 m", 2, "'+' cannot combine number and length"),
        ("1 m + 2", 4, "'+' cannot combine length and number"),
        ("2 / 3 m", 2, "'/' cannot combine number and length"),
        ("true + 1", 5, "'+' cannot combine bool and number"),
        ("e * 2", 2, "cannot combine enumeration kind and number"),
        ("-b", 0, "'-' needs a number or a length, found bool"),
        ("-e", 0, "found enumeration kind"),
        ("not 1", 0, "'not' needs a bool, found number"),
        ("1 < 2 m", 2, "'<' cannot compare number with length"),
        ("b < b", 2, "'<' cannot compare bool with bool"),
        (
            "e >= e",
            2,
            "cannot compare enumeration kind with enumeration kind",
        ),
        ("1 == 1 m", 2, "'==' cannot compare number with length"),
        (
            "e == other.x",
            2,
            "cannot compare enumeration kind with enumeration other",
        ),
        ("b == 1", 2, "'==' cannot compare bool with number"),
        ("1 and b", 2, "'and' needs two bools, found number and bool"),
        ("b or 1 m", 2, "'or' needs two bools, found bool and length"),
        (
            "if 1 then 2 else 3",
            0,
            "'if' needs a bool condition, found number",
        ),
        (
            "if b then 2 else 3 m",
            0,
            "'if' branches differ: then is number, else is length",
        ),
        (
            "min(1, 2 m)",
            0,
            "min needs arguments of one numeric type, found number, length",
        ),
        (
            "max(b, b)",
            0,
            "max needs arguments of one numeric type, found bool, bool",
        ),
        (
            "clamp(1, 2, 3 m)",
            0,
            "clamp needs arguments of one numeric type",
        ),
    ];
    for (src, off, msg) in cases {
        let (o, m) = err(&d, src);
        assert_eq!(o, *off, "{src}: {m}");
        assert!(m.contains(msg), "{src}: {m:?} should contain {msg:?}");
    }
}

#[test]
fn unknown_names_units_and_variants() {
    let d = sport();
    let cases: &[(&str, usize, &str)] = &[
        ("1 + nope", 4, "unknown name 'nope'"),
        ("3 ft", 2, "unknown unit 'ft'"),
        ("3 c_num", 2, "'c_num' is a constant, not a unit"),
        ("m + 1", 0, "'m' is a unit; write a number before it"),
        (
            "kind + 1",
            0,
            "'kind' is an enumeration type; write kind.<variant>",
        ),
        ("kind.delta", 5, "enumeration 'kind' has no variant 'delta'"),
        (
            "n.alpha",
            0,
            "'n' is a state variable, not an enumeration type",
        ),
        ("zzz.alpha", 0, "unknown enumeration type 'zzz'"),
        (
            "i + 1",
            0,
            "loop variable 'i' is only defined in a family with count",
        ),
        (
            "j",
            0,
            "loop variable 'j' is only defined in a family with count_j",
        ),
        ("1e400", 0, "not finite"),
        ("a < b < c", 6, "do not chain"),
        ("if then", 3, "expected a value, found keyword 'then'"),
    ];
    for (src, off, msg) in cases {
        let (o, m) = err(&d, src);
        assert_eq!(o, *off, "{src}: {m}");
        assert!(m.contains(msg), "{src}: {m:?} should contain {msg:?}");
    }
}

#[test]
fn keywords_cannot_be_names() {
    let text = SPORT.replace(
        "c_num = {",
        "min = { value = 1, basis = \"choice\", note = \"t\" }\nc_num = {",
    );
    let e = SportDefinition::from_toml_str("k.toml", &text).unwrap_err();
    assert!(
        e.errors
            .iter()
            .any(|e| e.key == "constants.min" && e.message.contains("is a keyword")),
        "{e}"
    );
}

#[test]
fn short_circuit_and_lazy_if() {
    let d = sport();
    // The untaken branch divides by zero and is never evaluated.
    assert_eq!(ok(&d, "false and 1 / 0 > 1"), Value::Bool(false));
    assert_eq!(ok(&d, "true or 1 / 0 > 1"), Value::Bool(true));
    assert_eq!(num(ok(&d, "if true then 1 else 1 / 0")), 1.0);
    assert_eq!(num(ok(&d, "if false then 1 / 0 else 2")), 2.0);
    // Taken, they fail.
    let c = d.compile_for_test("if n > 3 then 1 / 0 else 2").unwrap();
    assert_eq!(
        d.eval_for_test(&c, &d.initial_state()),
        Err(EvalError::NonFinite {
            key: "test".into(),
            col: 17
        })
    );
    let c = d.compile_for_test("true and 1 / 0 > 1").unwrap();
    assert!(matches!(
        d.eval_for_test(&c, &d.initial_state()),
        Err(EvalError::NonFinite { col: 12, .. })
    ));
}

#[test]
fn clamp_with_reversed_bounds_follows_the_definition() {
    let d = sport();
    // min(max(x, lo), hi): with lo > hi the result is hi, never a panic.
    assert_eq!(num(ok(&d, "clamp(5, 10, 0)")), 0.0);
    assert_eq!(num(ok(&d, "clamp(-5, 10, 0)")), 0.0);
    assert_eq!(num(ok(&d, "clamp(50, 10, 0)")), 0.0);
    assert_eq!(num(ok(&d, "clamp(5, 0, 10)")), 5.0);
    assert_eq!(num(ok(&d, "clamp(-5, 0, 10)")), 0.0);
    assert_eq!(num(ok(&d, "clamp(50, 0, 10)")), 10.0);
    assert_eq!(len(ok(&d, "clamp(l, 0 m, 1 m)")), 1.0);
    assert_eq!(num(ok(&d, "min(1, 2)")), 1.0);
    assert_eq!(num(ok(&d, "max(1, 2)")), 2.0);
    assert_eq!(num(ok(&d, "min(-0.0, 0.0)")), 0.0);
}

#[test]
fn non_finite_results_are_the_only_runtime_error() {
    let d = sport();
    let s = d.initial_state();
    for (src, col) in [
        ("1 / 0", 3),
        ("1 m / 0", 5),
        ("0 / 0", 3),
        ("1e300 * 1e300", 7),
        ("-1e300 * 1e300", 8),
        ("1e308 + 1e308", 7),
        ("(1e200 * 1e200) / 1e10", 8),
        ("n / (n - 4)", 3),
    ] {
        let c = d.compile_for_test(src).unwrap();
        assert_eq!(
            d.eval_for_test(&c, &s),
            Err(EvalError::NonFinite {
                key: "test".into(),
                col
            }),
            "{src}"
        );
    }
    // Finite extremes are fine.
    assert_eq!(num(ok(&d, "1e300 * 1e8")), 1e308);
    assert_eq!(num(ok(&d, "1e-300 / 1e300")), 0.0);
    assert_eq!(num(ok(&d, "0 * 1e308")), 0.0);
    assert!(num(ok(&d, "-0.0")).to_bits() == (-0.0f64).to_bits() || num(ok(&d, "-0.0")) == 0.0);
}

#[test]
fn nesting_depth_limit() {
    let d = sport();
    for depth in [1, 16, 32] {
        let src = format!("{}1{}", "(".repeat(depth), ")".repeat(depth));
        assert_eq!(num(ok(&d, &src)), 1.0, "depth {depth}");
    }
    let src = format!("{}1{}", "(".repeat(33), ")".repeat(33));
    let (o, m) = err(&d, &src);
    assert_eq!(o, 33);
    assert!(m.contains("nested deeper than 32"), "{m}");
    // Function arguments, if-parts and prefix operators count too.
    let src = format!("{}1{}", "min(1, ".repeat(32), ")".repeat(32));
    assert_eq!(num(ok(&d, &src)), 1.0);
    let src = format!("{}1{}", "min(1, ".repeat(33), ")".repeat(33));
    assert!(err(&d, &src).1.contains("deeper"));
    let src = format!("{}1", "-".repeat(33));
    assert!(err(&d, &src).1.contains("deeper"));
    let src = format!("{}1", "-".repeat(32));
    assert_eq!(num(ok(&d, &src)), 1.0);
    let src = format!("{}true", "not ".repeat(33));
    assert!(err(&d, &src).1.contains("deeper"));
    let src = format!("{}true", "not ".repeat(32));
    assert_eq!(ok(&d, &src), Value::Bool(true));
    // Operator chains count: each operator adds a level.
    let src = format!("1{}", " + 1".repeat(32));
    assert_eq!(num(ok(&d, &src)), 33.0);
    let src = format!("1{}", " + 1".repeat(33));
    let (o, m) = err(&d, &src);
    assert_eq!(o, 2 + 4 * 32);
    assert!(m.contains("deeper"), "{m}");
    let src = format!("true{}", " and true".repeat(33));
    assert!(err(&d, &src).1.contains("deeper"));
    // Any accepted expression evaluates without exhausting the stack.
    let src = format!("{}1{}", "-(".repeat(16), ")".repeat(16));
    assert_eq!(num(ok(&d, &src)), 1.0);
}

#[test]
fn source_length_limit() {
    let d = sport();
    let src = format!("1{}", " ".repeat(1023));
    assert_eq!(src.len(), 1024);
    assert_eq!(num(ok(&d, &src)), 1.0);
    let src = format!("1{}", " ".repeat(1024));
    assert_eq!(src.len(), 1025);
    let (o, m) = err(&d, &src);
    assert_eq!(o, 0);
    assert!(
        m.contains("1025 bytes") && m.contains("limit is 1024"),
        "{m}"
    );
}

#[test]
fn evaluation_type_matches_the_checker() {
    let d = sport();
    for (src, want) in [
        ("1 + 1", ValueType::Number),
        ("1 m", ValueType::Length),
        ("b", ValueType::Bool),
        ("e", ValueType::Enum("kind".into())),
        (
            "if b then kind.alpha else e",
            ValueType::Enum("kind".into()),
        ),
    ] {
        assert_eq!(ok(&d, src).value_type(), want, "{src}");
    }
}
