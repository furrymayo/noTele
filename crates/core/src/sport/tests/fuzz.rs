//! Deterministic generative fuzzing (docs/PLAN.md M1-03 "expression
//! evaluation is total ... fuzzed"). `cargo-fuzz` needs a nightly toolchain,
//! so these tests use a small SplitMix64 generator and fixed seeds: the same
//! inputs every run, no new dependencies (docs/DECISIONS.md D-021).
//!
//! - `fuzz_eval_total`: random well-typed expression trees over a sport with
//!   every value type, compiled through the real parser and checker (must
//!   succeed with the generator's type) and evaluated over random valid
//!   states: never a panic, `Ok` values finite and of the checked type, the
//!   only `Err` a non-finite result.
//! - `fuzz_parse_total`: random token soups and character strings (unicode,
//!   deep parentheses, long input) through parse and check, standalone and
//!   embedded in a file: `Ok` or a located error inside the input.
//! - `fuzz_loader_mutations`: the presets with lines deleted, duplicated or
//!   swapped, characters flipped and the text truncated: `Ok` or
//!   `LoadErrors` whose lines are inside the file.
//!
//! The default counts keep the three together under 15 s in a debug build;
//! `fuzz_long` (ignored) runs them for `NOTELE_FUZZ_ITERS` iterations.

use super::*;
use std::time::Instant;

/// SplitMix64.
pub(crate) struct Rng(u64);

impl Rng {
    pub(crate) fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub(crate) fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (`n > 0`).
    pub(crate) fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % (n as u64)) as usize
    }

    /// Uniform in `[0, 1)`.
    pub(crate) fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }

    pub(crate) fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }

    pub(crate) fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

const FUZZ_SPORT: &str = r#"
format = "notele-sport"
schema_version = 1
id = "fuzz"
name = "fuzz sport"

[[source]]
id = "t"
edition = "test"

[units]
m = 1.0
yd = 0.9144

[enums]
kind = ["a", "b", "c"]

[constants]
c_num = { value = 2, basis = "choice", note = "test" }
c_len = { value = "3 m", basis = "choice", note = "test" }
c_zero = { value = 0, basis = "choice", note = "test" }

[frame]
extent = { x_min = "-10 m", x_max = "10 m", y_min = "-5 m", y_max = "5 m" }

[state.n]
type = "number"
min = -100
max = 100
initial = 0

[state.k]
type = "number"
integer = true
min = -3
max = 3
initial = 0

[state.l]
type = "length"
min = "-50 m"
max = "50 m"
initial = "0 m"

[state.b]
type = "bool"
initial = false

[state.e]
type = "enum"
enum = "kind"
initial = "kind.a"

[derived]
d = "n * 2"
dl = "l - 1 m"
"#;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GTy {
    Num,
    Len,
    Bool,
    Enum,
}

impl GTy {
    fn value_type(self) -> ValueType {
        match self {
            GTy::Num => ValueType::Number,
            GTy::Len => ValueType::Length,
            GTy::Bool => ValueType::Bool,
            GTy::Enum => ValueType::Enum("kind".into()),
        }
    }
}

const NUM_LEAVES: &[&str] = &[
    "0",
    "1",
    "2",
    "0.5",
    "3.75",
    "1e300",
    "1e-300",
    "1e308",
    "0.0",
    "n",
    "k",
    "c_num",
    "c_zero",
    "d",
    "123456789",
    "1e15",
    "pi",
    "1.5",
];
const LEN_LEAVES: &[&str] = &[
    "0 m", "1 m", "2 yd", "1e300 m", "1e-300 m", "l", "c_len", "dl", "0.5m", "100 m",
];
const BOOL_LEAVES: &[&str] = &["true", "false", "b"];
const ENUM_LEAVES: &[&str] = &["e", "kind.a", "kind.b", "kind.c"];

/// Generates random well-typed expressions. `nodes` bounds the tree size so
/// the source stays under the 1024-byte limit; in `deep` mode exactly one
/// child of every node keeps the nesting budget, so the tree is a long path
/// that reaches the depth limit.
struct Gen<'a> {
    rng: &'a mut Rng,
    nodes: usize,
    deep: bool,
}

impl Gen<'_> {
    fn leaf(&mut self, ty: GTy) -> String {
        (*match ty {
            GTy::Num => self.rng.pick(NUM_LEAVES),
            GTy::Len => self.rng.pick(LEN_LEAVES),
            GTy::Bool => self.rng.pick(BOOL_LEAVES),
            GTy::Enum => self.rng.pick(ENUM_LEAVES),
        })
        .to_owned()
    }

    /// Children of the given types with budget `b`: all of them in normal
    /// mode, one of them in deep mode (the others are leaves).
    fn kids(&mut self, tys: &[GTy], b: usize) -> Vec<String> {
        let keep = self.rng.below(tys.len());
        tys.iter()
            .enumerate()
            .map(|(i, t)| {
                if self.deep && i != keep {
                    self.leaf(*t)
                } else {
                    self.expr(*t, b)
                }
            })
            .collect()
    }

    /// A well-typed expression of type `ty` nesting at most `budget` levels:
    /// every non-leaf node spends two (its parentheses and, for `if`, the
    /// keyword), so the result parses when `budget <= 32`.
    fn expr(&mut self, ty: GTy, budget: usize) -> String {
        if budget < 2 || self.nodes == 0 || (!self.deep && self.rng.chance(0.18)) {
            return self.leaf(ty);
        }
        self.nodes -= 1;
        let b = budget - 2;
        use GTy::*;
        match ty {
            Num => match self.rng.below(17) {
                10 => {
                    let k = self.kids(&[Num], b);
                    format!("sqrt({})", k[0])
                }
                11 => {
                    let k = self.kids(&[Num], b);
                    format!("sin({})", k[0])
                }
                12 => {
                    let k = self.kids(&[Num], b);
                    format!("cos({})", k[0])
                }
                13 => {
                    let k = self.kids(&[Num], b);
                    format!("asin({})", k[0])
                }
                14 => {
                    let k = self.kids(&[Num], b);
                    format!("acos({})", k[0])
                }
                15 => {
                    let k = self.kids(&[Num, Num], b);
                    format!("atan2({}, {})", k[0], k[1])
                }
                16 => {
                    let k = self.kids(&[Len, Len], b);
                    format!("atan2({}, {})", k[0], k[1])
                }
                0 => {
                    let k = self.kids(&[Num, Num], b);
                    format!("({} + {})", k[0], k[1])
                }
                1 => {
                    let k = self.kids(&[Num, Num], b);
                    format!("({} - {})", k[0], k[1])
                }
                2 => {
                    let k = self.kids(&[Num, Num], b);
                    format!("({} * {})", k[0], k[1])
                }
                3 => {
                    let k = self.kids(&[Num, Num], b);
                    format!("({} / {})", k[0], k[1])
                }
                4 => {
                    let k = self.kids(&[Len, Len], b);
                    format!("({} / {})", k[0], k[1])
                }
                5 => {
                    let k = self.kids(&[Num], b);
                    format!("(-{})", k[0])
                }
                6 => {
                    let k = self.kids(&[Bool, Num, Num], b);
                    format!("(if {} then {} else {})", k[0], k[1], k[2])
                }
                7 => {
                    let k = self.kids(&[Num, Num], b);
                    format!("min({}, {})", k[0], k[1])
                }
                8 => {
                    let k = self.kids(&[Num, Num], b);
                    format!("max({}, {})", k[0], k[1])
                }
                _ => {
                    let k = self.kids(&[Num, Num, Num], b);
                    format!("clamp({}, {}, {})", k[0], k[1], k[2])
                }
            },
            Len => match self.rng.below(11) {
                10 => {
                    let k = self.kids(&[Len, Len], b);
                    format!("leg({}, {})", k[0], k[1])
                }
                0 => {
                    let k = self.kids(&[Len, Len], b);
                    format!("({} + {})", k[0], k[1])
                }
                1 => {
                    let k = self.kids(&[Len, Len], b);
                    format!("({} - {})", k[0], k[1])
                }
                2 => {
                    let k = self.kids(&[Len, Num], b);
                    format!("({} * {})", k[0], k[1])
                }
                3 => {
                    let k = self.kids(&[Num, Len], b);
                    format!("({} * {})", k[0], k[1])
                }
                4 => {
                    let k = self.kids(&[Len, Num], b);
                    format!("({} / {})", k[0], k[1])
                }
                5 => {
                    let k = self.kids(&[Len], b);
                    format!("(-{})", k[0])
                }
                6 => {
                    let k = self.kids(&[Bool, Len, Len], b);
                    format!("(if {} then {} else {})", k[0], k[1], k[2])
                }
                7 => {
                    let k = self.kids(&[Len, Len], b);
                    format!("min({}, {})", k[0], k[1])
                }
                8 => {
                    let k = self.kids(&[Len, Len], b);
                    format!("max({}, {})", k[0], k[1])
                }
                _ => {
                    let k = self.kids(&[Len, Len, Len], b);
                    format!("clamp({}, {}, {})", k[0], k[1], k[2])
                }
            },
            Bool => {
                let cmp = ["<", "<=", ">", ">=", "==", "!="];
                match self.rng.below(9) {
                    0 => {
                        let op = *self.rng.pick(&cmp);
                        let k = self.kids(&[Num, Num], b);
                        format!("({} {op} {})", k[0], k[1])
                    }
                    1 => {
                        let op = *self.rng.pick(&cmp);
                        let k = self.kids(&[Len, Len], b);
                        format!("({} {op} {})", k[0], k[1])
                    }
                    2 => {
                        let op = *self.rng.pick(&cmp[4..]);
                        let k = self.kids(&[Bool, Bool], b);
                        format!("({} {op} {})", k[0], k[1])
                    }
                    3 => {
                        let op = *self.rng.pick(&cmp[4..]);
                        let k = self.kids(&[Enum, Enum], b);
                        format!("({} {op} {})", k[0], k[1])
                    }
                    4 => {
                        let k = self.kids(&[Bool], b);
                        format!("(not {})", k[0])
                    }
                    5 => {
                        let k = self.kids(&[Bool, Bool], b);
                        format!("({} and {})", k[0], k[1])
                    }
                    6 => {
                        let k = self.kids(&[Bool, Bool], b);
                        format!("({} or {})", k[0], k[1])
                    }
                    7 => {
                        let k = self.kids(&[Bool, Bool, Bool], b);
                        format!("(if {} then {} else {})", k[0], k[1], k[2])
                    }
                    _ => {
                        let k = self.kids(&[Bool, Bool, Bool], b);
                        format!("({} and {} or {})", k[0], k[1], k[2])
                    }
                }
            }
            Enum => {
                let k = self.kids(&[Bool, Enum, Enum], b);
                format!("(if {} then {} else {})", k[0], k[1], k[2])
            }
        }
    }
}

fn gen_expr(rng: &mut Rng, ty: GTy, budget: usize) -> String {
    let deep = rng.chance(0.15);
    let mut g = Gen {
        rng,
        nodes: if deep { 16 } else { 30 },
        deep,
    };
    g.expr(ty, budget)
}

/// A flat chain of up to 32 operators, which exercises the height limit.
fn gen_chain(rng: &mut Rng) -> (String, GTy) {
    let n = 1 + rng.below(32);
    if rng.chance(0.5) {
        let ops = ["+", "-", "*", "/"];
        let mut s = (*rng.pick(NUM_LEAVES)).to_owned();
        for _ in 0..n {
            s = format!("{s} {} {}", rng.pick(&ops), rng.pick(NUM_LEAVES));
        }
        (s, GTy::Num)
    } else {
        let mut s = (*rng.pick(BOOL_LEAVES)).to_owned();
        for _ in 0..n {
            s = format!("{s} {} {}", rng.pick(&["and", "or"]), rng.pick(BOOL_LEAVES));
        }
        (s, GTy::Bool)
    }
}

/// A random valid state, biased toward range ends and special values.
fn random_state(d: &SportDefinition, rng: &mut Rng) -> GameState {
    let mut s = d.initial_state();
    let n = match rng.below(6) {
        0 => -100.0,
        1 => 100.0,
        2 => 0.0,
        3 => -0.0,
        4 => 4.0,
        _ => (rng.unit() - 0.5) * 200.0,
    };
    s = d.with_value(&s, "n", Value::Number(n)).unwrap();
    let k = (rng.below(7) as f64) - 3.0;
    s = d.with_value(&s, "k", Value::Number(k)).unwrap();
    let l = match rng.below(5) {
        0 => -50.0,
        1 => 50.0,
        2 => 0.0,
        3 => 1.0,
        _ => (rng.unit() - 0.5) * 100.0,
    };
    s = d.with_value(&s, "l", Value::Length(l)).unwrap();
    s = d.with_value(&s, "b", Value::Bool(rng.chance(0.5))).unwrap();
    let v = *rng.pick(&["a", "b", "c"]);
    d.with_value(&s, "e", Value::Enum(EnumValue::new("kind", v)))
        .unwrap()
}

/// Runs (a) for `iters` expressions; returns (expressions, evaluations,
/// non-finite results).
fn eval_total(seed: u64, iters: usize) -> (usize, usize, usize) {
    let d = load("fuzz.toml", FUZZ_SPORT);
    let mut rng = Rng::new(seed);
    let states: Vec<GameState> = (0..8).map(|_| random_state(&d, &mut rng)).collect();
    let (mut evals, mut non_finite) = (0usize, 0usize);
    for _ in 0..iters {
        let (src, ty) = if rng.chance(0.1) {
            gen_chain(&mut rng)
        } else {
            let ty = *rng.pick(&[GTy::Num, GTy::Len, GTy::Bool, GTy::Enum]);
            (gen_expr(&mut rng, ty, 32), ty)
        };
        assert!(
            src.len() <= 1024,
            "generator exceeded the source limit: {} bytes",
            src.len()
        );
        let comp = match d.compile_for_test(&src) {
            Ok(c) => c,
            Err((off, msg)) => panic!("generated expression rejected at {off}: {msg}\n{src}"),
        };
        assert_eq!(
            SportDefinition::ty_for_test(&comp),
            match ty {
                GTy::Enum => ValueType::Enum(String::new()),
                other => other.value_type(),
            },
            "{src}"
        );
        for s in &states {
            evals += 1;
            match d.eval_for_test(&comp, s) {
                Ok(v) => {
                    assert_eq!(v.value_type(), ty.value_type(), "{src}");
                    match &v {
                        Value::Number(x) | Value::Length(x) => {
                            assert!(x.is_finite(), "{src} -> {x}")
                        }
                        Value::Enum(e) => assert!(["a", "b", "c"].contains(&e.variant.as_str())),
                        Value::Bool(_) => {}
                    }
                }
                Err(EvalError::NonFinite { key, col }) => {
                    non_finite += 1;
                    assert_eq!(key, "test");
                    assert!(
                        col >= 1 && (col as usize) <= src.chars().count(),
                        "{src}: col {col}"
                    );
                }
                Err(other) => panic!("{src}: unexpected error {other}"),
            }
        }
    }
    (iters, evals, non_finite)
}

const SOUP_TOKENS: &[&str] = &[
    "n",
    "l",
    "b",
    "e",
    "k",
    "d",
    "dl",
    "c_num",
    "c_len",
    "kind",
    "kind.a",
    "kind.z",
    "m",
    "yd",
    "zz",
    "if",
    "then",
    "else",
    "and",
    "or",
    "not",
    "true",
    "false",
    "min",
    "max",
    "clamp",
    "sqrt",
    "sin",
    "cos",
    "asin",
    "acos",
    "atan2",
    "leg",
    "pi",
    "i",
    "j",
    "0",
    "1",
    "2.5",
    "1e300",
    "1e400",
    "1_0",
    "007",
    "(",
    ")",
    ",",
    ".",
    "+",
    "-",
    "*",
    "/",
    "==",
    "!=",
    "<",
    "<=",
    ">",
    ">=",
    "=",
    "!",
    "&&",
    "||",
    "[",
    "]",
    "{",
    "}",
    "\"",
    "'",
    "#",
    "\\",
    ":",
    ";",
    "A",
    "é",
    "λ",
    "日本",
    "\u{1F600}",
    "\t",
    "\n",
    "\r",
    "\u{0}",
    "\u{7f}",
];

/// Escapes `s` as the contents of a TOML basic string.
fn toml_basic(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\t' => out.push('\t'),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out
}

fn random_soup(rng: &mut Rng) -> String {
    match rng.below(10) {
        0 => {
            // Random characters, including multi-byte ones.
            let alphabet: Vec<char> =
                "abcdefghijklmnopqrstuvwxyz0123456789 _().,+-*/<>=!&|\"'éλ日\t\n"
                    .chars()
                    .collect();
            let n = rng.below(60);
            (0..n).map(|_| *rng.pick(&alphabet)).collect()
        }
        1 => {
            // Very deep parentheses.
            let depth = rng.below(10_000);
            format!("{}n{}", "(".repeat(depth), ")".repeat(depth))
        }
        2 => {
            // Long input.
            let n = 500 + rng.below(5000);
            let mut s = String::from("1");
            while s.len() < n {
                s.push_str(" + 1");
            }
            s
        }
        3 => format!("{}1", "-".repeat(rng.below(200))),
        4 => format!("{}true", "not ".repeat(rng.below(200))),
        _ => {
            let n = rng.below(24);
            let mut s = String::new();
            for _ in 0..n {
                s.push_str(rng.pick(SOUP_TOKENS));
                if rng.chance(0.6) {
                    s.push(' ');
                }
            }
            s
        }
    }
}

/// Runs (b) for `iters` inputs; returns (inputs, accepted).
fn parse_total(seed: u64, iters: usize) -> (usize, usize) {
    let d = load("fuzz.toml", FUZZ_SPORT);
    let mut rng = Rng::new(seed);
    let mut accepted = 0usize;
    for i in 0..iters {
        let src = random_soup(&mut rng);
        match d.compile_for_test(&src) {
            Ok(_) => accepted += 1,
            Err((off, msg)) => {
                assert!(off <= src.len(), "{src:?}: offset {off} past the end");
                assert!(
                    src.is_char_boundary(off),
                    "{src:?}: offset {off} inside a character"
                );
                assert!(!msg.is_empty());
            }
        }
        // Every tenth input also goes through the loader as a derived value.
        if i % 10 == 0 {
            let text = format!("{FUZZ_SPORT}fz = \"{}\"\n", toml_basic(&src));
            let lines = text.lines().count() as u32;
            match SportDefinition::from_toml_str("fz.toml", &text) {
                Ok(_) => {}
                Err(e) => {
                    for err in &e.errors {
                        assert!(err.line >= 1 && err.line <= lines + 1, "{err}\n{text}");
                        assert!(err.col >= 1, "{err}");
                        assert!(!err.message.is_empty());
                    }
                }
            }
        }
    }
    (iters, accepted)
}

/// One random mutation of `text`.
fn mutate(rng: &mut Rng, text: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let n = lines.len();
    match rng.below(6) {
        0 if n > 1 => {
            let k = rng.below(n);
            lines
                .iter()
                .enumerate()
                .filter(|(i, _)| *i != k)
                .map(|(_, l)| *l)
                .collect::<Vec<_>>()
                .join("\n")
        }
        1 => {
            let k = rng.below(n);
            let mut v = lines.clone();
            v.insert(k, lines[k]);
            v.join("\n")
        }
        2 if n > 1 => {
            let (a, b) = (rng.below(n), rng.below(n));
            let mut v = lines.clone();
            v.swap(a, b);
            v.join("\n")
        }
        3 => {
            // Flip a character at a char boundary.
            let chars: Vec<char> = text.chars().collect();
            if chars.is_empty() {
                return text.to_owned();
            }
            let k = rng.below(chars.len());
            let replacements = [
                'x', '"', '[', ']', '=', '.', '#', '\n', '0', '-', 'é', '日', '\\', '{', '}', ',',
                ' ',
            ];
            let mut out: String = chars[..k].iter().collect();
            out.push(*rng.pick(&replacements));
            out.extend(&chars[k + 1..]);
            out
        }
        4 => {
            // Truncate at a char boundary.
            let mut cut = rng.below(text.len() + 1);
            while !text.is_char_boundary(cut) {
                cut -= 1;
            }
            text[..cut].to_owned()
        }
        _ => {
            // Several flips at once.
            let mut t = text.to_owned();
            for _ in 0..1 + rng.below(5) {
                let chars: Vec<char> = t.chars().collect();
                let k = rng.below(chars.len().max(1));
                let mut out: String = chars.iter().take(k).collect();
                out.push(*rng.pick(&['"', '1', 'q', '\n', '(', '*']));
                out.extend(chars.iter().skip(k + 1));
                t = out;
            }
            t
        }
    }
}

/// Runs (c) for `iters` mutations per preset; returns (loads, still valid).
fn loader_mutations(seed: u64, iters: usize) -> (usize, usize) {
    let mut rng = Rng::new(seed);
    let (mut loads, mut valid) = (0usize, 0usize);
    for (name, text) in [("ncaa", NCAA), ("nfl", NFL), ("nfhs", NFHS), ("toy", TOY)] {
        for _ in 0..iters {
            let m = mutate(&mut rng, text);
            let lines = m.lines().count() as u32;
            loads += 1;
            match SportDefinition::from_toml_str(name, &m) {
                Ok(d) => {
                    valid += 1;
                    assert!(!d.id().is_empty());
                }
                Err(e) => {
                    assert!(!e.errors.is_empty());
                    for err in &e.errors {
                        assert!(
                            err.line >= 1 && err.line <= lines + 1,
                            "{err} (file has {lines} lines)"
                        );
                        assert!(err.col >= 1 && !err.message.is_empty(), "{err}");
                        assert_eq!(err.origin, name);
                    }
                }
            }
        }
    }
    (loads, valid)
}

/// Runs (d) for `iters` loads of the parametric test sport
/// (docs/PLAN.md M2-09 "fuzzed parameter values never panic"): random
/// preset names, random override names and random override texts (the
/// expression soup and the generator's typed expressions), plus mutations
/// of the file itself loaded with a preset. Returns (loads, accepted).
fn param_total(seed: u64, iters: usize) -> (usize, usize) {
    use crate::sport::LoadOptions;
    let text = super::params::PARAMETRIC;
    let params = ["lane_pitch", "lanes", "rings", "rules_level"];
    let presets = ["a", "b"];
    let mut rng = Rng::new(seed);
    let (mut loads, mut accepted) = (0usize, 0usize);
    for _ in 0..iters {
        let mut o = LoadOptions::default();
        match rng.below(8) {
            0 => {}
            1 => o.preset = Some(random_soup(&mut rng)),
            _ => o.preset = Some((*rng.pick(&presets)).to_owned()),
        }
        let n = rng.below(5);
        for _ in 0..n {
            let name = match rng.below(6) {
                0 => random_soup(&mut rng),
                _ => (*rng.pick(&params)).to_owned(),
            };
            let value = match rng.below(4) {
                0 => random_soup(&mut rng),
                1 => gen_expr(&mut rng, GTy::Len, 6),
                2 => gen_expr(&mut rng, GTy::Num, 6),
                _ => gen_expr(&mut rng, GTy::Bool, 6),
            };
            o.overrides.push((name, value));
        }
        let (file, lines) = if rng.chance(0.25) {
            let m = mutate(&mut rng, text);
            let l = m.lines().count() as u32;
            (m, l)
        } else {
            (text.to_owned(), text.lines().count() as u32)
        };
        loads += 1;
        match SportDefinition::from_toml_str_with("param.toml", &file, &o) {
            Ok(d) => {
                accepted += 1;
                assert_eq!(d.parameters().len(), params.len());
                assert!(d.wrong_limit_m().is_finite());
                for p in d.parameters() {
                    match &p.value {
                        crate::sport::Value::Number(v) | crate::sport::Value::Length(v) => {
                            assert!(v.is_finite(), "{}", p.name);
                        }
                        _ => {}
                    }
                }
            }
            Err(e) => {
                assert!(!e.errors.is_empty());
                for err in &e.errors {
                    assert!(
                        err.line >= 1 && err.line <= lines + 1,
                        "{err} (file has {lines} lines)"
                    );
                    assert!(err.col >= 1 && !err.message.is_empty(), "{err}");
                    assert_eq!(err.origin, "param.toml");
                }
            }
        }
    }
    (loads, accepted)
}

#[test]
fn fuzz_eval_total() {
    let t = Instant::now();
    let (exprs, evals, non_finite) = eval_total(1, 2000);
    println!(
        "fuzz_eval_total: {exprs} expressions, {evals} evaluations, {non_finite} non-finite, {:?}",
        t.elapsed()
    );
    assert!(
        non_finite > 0,
        "the generator should hit division by zero sometimes"
    );
}

#[test]
fn fuzz_parse_total() {
    let t = Instant::now();
    let (inputs, accepted) = parse_total(2, 5000);
    println!(
        "fuzz_parse_total: {inputs} inputs, {accepted} accepted, {:?}",
        t.elapsed()
    );
}

#[test]
fn fuzz_loader_mutations() {
    let t = Instant::now();
    let (loads, valid) = loader_mutations(3, 300);
    println!(
        "fuzz_loader_mutations: {loads} loads, {valid} still valid, {:?}",
        t.elapsed()
    );
    assert!(
        valid > 0,
        "some mutations (comment edits, duplicated blank lines) stay valid"
    );
}

/// `cargo test -p notele-core --release -- --ignored fuzz_long --nocapture`
/// with `NOTELE_FUZZ_ITERS` expressions (default 1 000 000); (b) runs the
/// same count of inputs, (c) one hundredth of it per preset and (d) one
/// tenth of it.
#[test]
#[ignore]
fn fuzz_long() {
    let iters: usize = std::env::var("NOTELE_FUZZ_ITERS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1_000_000);
    let t = Instant::now();
    let (exprs, evals, non_finite) = eval_total(11, iters);
    println!(
        "fuzz_long eval: {exprs} expressions, {evals} evaluations, {non_finite} non-finite, {:?}",
        t.elapsed()
    );
    let t = Instant::now();
    let (inputs, accepted) = parse_total(12, iters);
    println!(
        "fuzz_long parse: {inputs} inputs, {accepted} accepted, {:?}",
        t.elapsed()
    );
    let t = Instant::now();
    let (loads, valid) = loader_mutations(13, (iters / 100).max(1));
    println!(
        "fuzz_long loader: {loads} loads, {valid} still valid, {:?}",
        t.elapsed()
    );
    let t = Instant::now();
    let (loads, accepted) = param_total(14, (iters / 10).max(1));
    println!(
        "fuzz_long params: {loads} loads, {accepted} accepted, {:?}",
        t.elapsed()
    );
}

#[test]
fn fuzz_param_total() {
    let t = Instant::now();
    let (loads, accepted) = param_total(4, 1500);
    println!(
        "fuzz_param_total: {loads} loads, {accepted} accepted, {:?}",
        t.elapsed()
    );
    assert!(
        accepted > 0,
        "a valid preset with typed generator values should load sometimes"
    );
}

#[test]
fn rng_is_deterministic() {
    let a: Vec<u64> = (0..5).map(|_| Rng::new(42).next_u64()).collect();
    let mut r = Rng::new(42);
    assert!(a.iter().all(|x| *x == a[0]));
    let b: Vec<u64> = (0..5).map(|_| r.next_u64()).collect();
    assert_ne!(b[0], b[1]);
    assert!(r.below(10) < 10);
    assert!((0.0..1.0).contains(&r.unit()));
}
