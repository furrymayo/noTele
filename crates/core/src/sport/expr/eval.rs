//! Evaluation of checked expressions (docs/SPEC.md §9.3 "evaluation").
//!
//! Pure and total: every arithmetic result is checked finite and a
//! non-finite result (division by zero, overflow, a function outside its
//! domain such as `sqrt(-1)`) is the only error. `and` and `or`
//! short-circuit; `if` evaluates only the taken branch; `clamp(x, lo, hi)`
//! is `min(max(x, lo), hi)` by definition, so reversed bounds give `hi`
//! rather than a panic.

use super::{BinOp, CmpOp, Func, Node, Slot};
use std::fmt;

/// A runtime evaluation failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EvalError {
    /// An arithmetic operator or a function produced an infinite or NaN
    /// result. `key` is the TOML path of the expression; `col` the 1-based
    /// character column of the operator or function name inside it.
    NonFinite { key: String, col: u32 },
    /// `derived()` was asked for a name the sport does not define.
    UnknownDerived(String),
    /// The game state does not belong to this sport definition.
    ForeignState,
}

impl fmt::Display for EvalError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EvalError::NonFinite { key, col } => {
                write!(
                    f,
                    "{key}: operator or function at column {col} gave a non-finite result"
                )
            }
            EvalError::UnknownDerived(n) => write!(f, "no derived value named '{n}'"),
            EvalError::ForeignState => write!(f, "the game state belongs to another sport"),
        }
    }
}

impl std::error::Error for EvalError {}

/// Values the slots read from. Derived values are evaluated beforehand in
/// dependency order; one that failed poisons the expressions that use it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Env<'a> {
    pub consts: &'a [f64],
    pub state: &'a [f64],
    pub derived: &'a [Result<f64, EvalError>],
    pub params: &'a [f64],
    pub i: f64,
    pub j: f64,
}

impl Env<'_> {
    pub(crate) const EMPTY: Env<'static> = Env {
        consts: &[],
        state: &[],
        derived: &[],
        params: &[],
        i: 0.0,
        j: 0.0,
    };
}

/// Evaluates `node`. `key` names the expression in a `NonFinite` error.
pub(crate) fn eval(node: &Node, env: &Env<'_>, key: &str) -> Result<f64, EvalError> {
    match node {
        Node::Lit(v) => Ok(*v),
        Node::Ref(slot) => Ok(match slot {
            Slot::Const(i) => env.consts.get(*i).copied().unwrap_or(0.0),
            Slot::State(i) => env.state.get(*i).copied().unwrap_or(0.0),
            Slot::Derived(i) => match env.derived.get(*i) {
                Some(r) => r.clone()?,
                None => 0.0,
            },
            Slot::Param(i) => env.params.get(*i).copied().unwrap_or(0.0),
            Slot::LoopI => env.i,
            Slot::LoopJ => env.j,
        }),
        Node::Neg(x) => Ok(-eval(x, env, key)?),
        Node::Not(x) => Ok(truth(!is_true(eval(x, env, key)?))),
        Node::Arith { op, lhs, rhs, col } => {
            let a = eval(lhs, env, key)?;
            let b = eval(rhs, env, key)?;
            let v = match op {
                BinOp::Add => a + b,
                BinOp::Sub => a - b,
                BinOp::Mul => a * b,
                BinOp::Div => a / b,
            };
            finite(v, key, *col)
        }
        Node::Cmp { op, lhs, rhs } => {
            let a = eval(lhs, env, key)?;
            let b = eval(rhs, env, key)?;
            Ok(truth(match op {
                CmpOp::Eq => a == b,
                CmpOp::Ne => a != b,
                CmpOp::Lt => a < b,
                CmpOp::Le => a <= b,
                CmpOp::Gt => a > b,
                CmpOp::Ge => a >= b,
            }))
        }
        Node::And(a, b) => {
            if !is_true(eval(a, env, key)?) {
                return Ok(0.0);
            }
            Ok(truth(is_true(eval(b, env, key)?)))
        }
        Node::Or(a, b) => {
            if is_true(eval(a, env, key)?) {
                return Ok(1.0);
            }
            Ok(truth(is_true(eval(b, env, key)?)))
        }
        Node::If(c, t, e) => {
            if is_true(eval(c, env, key)?) {
                eval(t, env, key)
            } else {
                eval(e, env, key)
            }
        }
        Node::Min(a, b) => Ok(fmin(eval(a, env, key)?, eval(b, env, key)?)),
        Node::Max(a, b) => Ok(fmax(eval(a, env, key)?, eval(b, env, key)?)),
        Node::Clamp(x, lo, hi) => {
            let x = eval(x, env, key)?;
            let lo = eval(lo, env, key)?;
            let hi = eval(hi, env, key)?;
            Ok(fmin(fmax(x, lo), hi))
        }
        Node::Math { func, args, col } => {
            let mut vals = [0.0; 2];
            for (slot, a) in vals.iter_mut().zip(args) {
                *slot = eval(a, env, key)?;
            }
            let [x, y] = vals;
            let v = match func {
                Func::Sqrt => x.sqrt(),
                Func::Sin => x.sin(),
                Func::Cos => x.cos(),
                Func::Asin => x.asin(),
                Func::Acos => x.acos(),
                Func::Atan2 => x.atan2(y),
                // `leg(h, a)`: the other side of a right triangle, written to
                // keep its precision when `a` is close to `h`.
                Func::Leg => ((x - y) * (x + y)).sqrt(),
                // Checked by the type checker; never built as `Math`.
                Func::Min | Func::Max | Func::Clamp => f64::NAN,
            };
            finite(v, key, *col)
        }
    }
}

/// `Ok(v)` when finite, else the `NonFinite` error of the operator or
/// function at `col`.
fn finite(v: f64, key: &str, col: u32) -> Result<f64, EvalError> {
    if v.is_finite() {
        Ok(v)
    } else {
        Err(EvalError::NonFinite {
            key: key.to_owned(),
            col,
        })
    }
}

/// `true` when a bool-typed value is set.
pub(crate) fn is_true(v: f64) -> bool {
    v != 0.0
}

pub(crate) fn truth(b: bool) -> f64 {
    f64::from(b)
}

fn fmin(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

fn fmax(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(v: f64) -> Box<Node> {
        Box::new(Node::Lit(v))
    }

    #[test]
    fn clamp_is_min_of_max_even_with_reversed_bounds() {
        let n = Node::Clamp(lit(5.0), lit(10.0), lit(0.0));
        // max(5, 10) = 10, min(10, 0) = 0: no panic, follows the definition.
        assert_eq!(eval(&n, &Env::EMPTY, "k"), Ok(0.0));
        let n = Node::Clamp(lit(5.0), lit(0.0), lit(10.0));
        assert_eq!(eval(&n, &Env::EMPTY, "k"), Ok(5.0));
    }

    #[test]
    fn division_by_zero_is_non_finite_with_column() {
        let n = Node::Arith {
            op: BinOp::Div,
            lhs: lit(1.0),
            rhs: lit(0.0),
            col: 3,
        };
        assert_eq!(
            eval(&n, &Env::EMPTY, "derived.x"),
            Err(EvalError::NonFinite {
                key: "derived.x".into(),
                col: 3
            })
        );
    }

    #[test]
    fn short_circuit_and_lazy_if() {
        let boom = Box::new(Node::Arith {
            op: BinOp::Div,
            lhs: lit(1.0),
            rhs: lit(0.0),
            col: 1,
        });
        assert_eq!(
            eval(&Node::And(lit(0.0), boom.clone()), &Env::EMPTY, "k"),
            Ok(0.0)
        );
        assert_eq!(
            eval(&Node::Or(lit(1.0), boom.clone()), &Env::EMPTY, "k"),
            Ok(1.0)
        );
        assert_eq!(
            eval(
                &Node::If(lit(1.0), lit(7.0), boom.clone()),
                &Env::EMPTY,
                "k"
            ),
            Ok(7.0)
        );
        assert!(eval(&Node::If(lit(0.0), lit(7.0), boom), &Env::EMPTY, "k").is_err());
    }
}
