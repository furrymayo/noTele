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
fn functions_and_pi() {
    let d = sport();
    let eps = 1e-12;
    let pi = std::f64::consts::PI;
    assert_eq!(num(ok(&d, "pi")), pi);
    assert_eq!(num(ok(&d, "2 * pi")), 2.0 * pi);
    assert_eq!(ty(&d, "pi"), ValueType::Number);
    assert_eq!(num(ok(&d, "sqrt(16)")), 4.0);
    assert_eq!(num(ok(&d, "sqrt(0)")), 0.0);
    assert_eq!(num(ok(&d, "sin(pi / 2)")), 1.0);
    assert!((num(ok(&d, "sin(pi)"))).abs() < eps);
    assert_eq!(num(ok(&d, "cos(0)")), 1.0);
    assert_eq!(num(ok(&d, "cos(pi)")), -1.0);
    assert_eq!(num(ok(&d, "asin(1)")), pi / 2.0);
    assert_eq!(num(ok(&d, "asin(0)")), 0.0);
    assert_eq!(num(ok(&d, "acos(1)")), 0.0);
    assert_eq!(num(ok(&d, "acos(-1)")), pi);
    assert_eq!(num(ok(&d, "atan2(1, 1)")), pi / 4.0);
    assert_eq!(num(ok(&d, "atan2(1 m, 1 m)")), pi / 4.0);
    assert_eq!(num(ok(&d, "atan2(0, -1)")), pi);
    assert_eq!(num(ok(&d, "atan2(-1 m, 0 m)")), -pi / 2.0);
    assert_eq!(len(ok(&d, "leg(5 m, 3 m)")), 4.0);
    assert_eq!(len(ok(&d, "leg(5 m, -3 m)")), 4.0);
    assert_eq!(len(ok(&d, "leg(l, 6 m)")), 0.0);
    assert_eq!(len(ok(&d, "leg(c_len * 5 / 3, c_len)")), 4.0);
    // Types.
    assert_eq!(ty(&d, "sqrt(n)"), ValueType::Number);
    assert_eq!(ty(&d, "atan2(l, c_len)"), ValueType::Number);
    assert_eq!(ty(&d, "atan2(n, c_num)"), ValueType::Number);
    assert_eq!(ty(&d, "leg(l, c_len)"), ValueType::Length);
    assert_eq!(ty(&d, "leg(l, 1 m) * 2"), ValueType::Length);
    // Functions nest and mix with the rest of the language.
    assert_eq!(num(ok(&d, "if b then sqrt(max(9, 4)) else cos(pi)")), 3.0);
    assert!((len(ok(&d, "leg(c_len, 0 m) * cos(acos(0.5))")) - 1.5).abs() < eps);
    // `2 pi` is not a length literal: `pi` is a keyword, not a unit.
    let (o, m) = err(&d, "2 pi");
    assert_eq!(o, 2);
    assert!(m.contains("expected end of expression"), "{m}");
}

#[test]
fn function_type_errors_point_at_the_function() {
    let d = sport();
    let cases: &[(&str, usize, &str)] = &[
        ("sqrt(1 m)", 0, "sqrt needs a number, found length"),
        ("1 + sin(b)", 4, "sin needs a number, found bool"),
        ("cos(e)", 0, "cos needs a number, found enumeration kind"),
        ("asin(l)", 0, "asin needs a number, found length"),
        ("acos(true)", 0, "acos needs a number, found bool"),
        (
            "atan2(1, 1 m)",
            0,
            "atan2 needs two numbers or two lengths, found number, length",
        ),
        (
            "atan2(l, n)",
            0,
            "atan2 needs two numbers or two lengths, found length, number",
        ),
        (
            "atan2(b, b)",
            0,
            "atan2 needs two numbers or two lengths, found bool, bool",
        ),
        (
            "leg(5, 3)",
            0,
            "leg needs two lengths, found number, number",
        ),
        (
            "leg(5 m, 3)",
            0,
            "leg needs two lengths, found length, number",
        ),
        (
            " leg(b, 3 m)",
            1,
            "leg needs two lengths, found bool, length",
        ),
        ("sqrt(1, 2)", 0, "sqrt takes 1 argument, found 2"),
        ("atan2(1)", 0, "atan2 takes 2 arguments, found 1"),
        ("leg(1 m)", 0, "leg takes 2 arguments, found 1"),
        ("sqrt", 4, "expected '(', found end of expression"),
        ("pi(1)", 2, "expected end of expression"),
        ("pi.x", 2, "expected end of expression"),
        (
            "leg(1 m, 1 m) + 1",
            14,
            "'+' cannot combine length and number",
        ),
    ];
    for (src, off, msg) in cases {
        let (o, m) = err(&d, src);
        assert_eq!(o, *off, "{src}: {m}");
        assert!(m.contains(msg), "{src}: {m:?} should contain {msg:?}");
    }
}

#[test]
fn function_domain_errors_are_non_finite_at_the_function_column() {
    let d = sport();
    let s = d.initial_state();
    for (src, col) in [
        ("sqrt(-1)", 1),
        ("sqrt(0 - n)", 1),
        ("1 + asin(1.5)", 5),
        ("asin(-1.0001)", 1),
        ("acos(2)", 1),
        ("acos(-2)", 1),
        ("leg(3 m, 5 m)", 1),
        ("leg(3 m, -5 m)", 1),
        ("  leg(0 m, 1 m)", 3),
        ("sin(1 / 0)", 7),
        ("sqrt(1e300 * 1e300)", 12),
        ("leg(1e300 m, 0 m)", 1),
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
    // The edges of the domains are finite.
    assert_eq!(num(ok(&d, "asin(-1)")), -std::f64::consts::FRAC_PI_2);
    assert_eq!(num(ok(&d, "acos(1)")), 0.0);
    assert_eq!(len(ok(&d, "leg(1 m, 1 m)")), 0.0);
    assert_eq!(len(ok(&d, "leg(1 m, -1 m)")), 0.0);
    assert_eq!(num(ok(&d, "atan2(0, 0)")), 0.0);
    assert!(num(ok(&d, "sin(1e300)")).is_finite());
    // A function in an untaken branch is never evaluated.
    assert_eq!(num(ok(&d, "if true then 1 else sqrt(-1)")), 1.0);
    assert_eq!(ok(&d, "false and sqrt(-1) > 0"), Value::Bool(false));
}

#[test]
fn pi_and_functions_cannot_be_names() {
    for kw in ["pi", "sqrt", "sin", "cos", "asin", "acos", "atan2", "leg"] {
        let text = SPORT.replace(
            "c_num = {",
            &format!("{kw} = {{ value = 1, basis = \"choice\", note = \"t\" }}\nc_num = {{"),
        );
        let e = SportDefinition::from_toml_str("k.toml", &text).unwrap_err();
        let key = format!("constants.{kw}");
        assert!(
            e.errors.iter().any(|e| e.key == key
                && e.message
                    .contains(&format!("'{kw}' is a keyword of the expression language"))),
            "{kw}: {e}"
        );
    }
    let text = format!("{SPORT}[state.pi]\ntype = \"number\"\ninitial = 3\n");
    let e = SportDefinition::from_toml_str("k.toml", &text).unwrap_err();
    assert!(
        e.errors
            .iter()
            .any(|e| e.key == "state.pi" && e.message.contains("is a keyword")),
        "{e}"
    );
    let text = format!("{SPORT}leg = \"1 m\"\n");
    let e = SportDefinition::from_toml_str("k.toml", &text).unwrap_err();
    assert!(
        e.errors
            .iter()
            .any(|e| e.key == "derived.leg" && e.message.contains("is a keyword")),
        "{e}"
    );
    let text = format!(
        "{SPORT}[[action]]\nname = \"a\"\nparams = {{ pi = {{ type = \"number\" }} }}\nset = {{ n = \"pi\" }}\n"
    );
    let e = SportDefinition::from_toml_str("k.toml", &text).unwrap_err();
    assert!(
        e.errors
            .iter()
            .any(|e| e.key == "action[0].params.pi" && e.message.contains("is a keyword")),
        "{e}"
    );
    // The same words work as expressions in a file.
    let text = format!("{SPORT}angle = \"atan2(l, c_len) + pi\"\nside = \"leg(l, c_len)\"\n");
    let d = load("k.toml", &text);
    let s = d.initial_state();
    let a = num(d.derived(&s, "angle").unwrap());
    assert!((a - (2.0f64.atan() + std::f64::consts::PI)).abs() < 1e-12);
    assert!((len(d.derived(&s, "side").unwrap()) - 27.0f64.sqrt()).abs() < 1e-12);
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
