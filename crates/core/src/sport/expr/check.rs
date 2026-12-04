//! Name resolution and type checking (docs/SPEC.md §9.3 typing table).
//!
//! Typing rules:
//! - `length ± length → length`, `number ± number → number`;
//! - `length * number`, `number * length`, `length / number → length`;
//!   `length / length → number`; `number * number`, `number / number → number`;
//! - anything else under an arithmetic operator is an error at the operator;
//! - unary `-` on a number or a length; `not` on a bool;
//! - `< <= > >=` on two numbers or two lengths; `== !=` on two values of one
//!   type (enumerations: the same enumeration);
//! - `and` / `or` on bools; `if` needs a bool condition and branches of one
//!   type; `min` / `max` / `clamp` need arguments of one numeric type;
//! - `sqrt` / `sin` / `cos` / `asin` / `acos` take a number and give a
//!   number; `atan2(y, x)` takes two numbers or two lengths and gives a
//!   number; `leg(h, a)` takes two lengths and gives a length.

use std::collections::HashMap;

use super::parser::is_keyword;
use super::{Ast, BinOp, CmpOp, Compiled, Func, Node, Slot, Ty};

/// One enumeration type of a sport.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EnumDecl {
    pub name: String,
    pub variants: Vec<String>,
}

/// What a global name denotes.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum NameKind {
    Unit(f64),
    EnumType(usize),
    Const(usize),
    /// A `[parameter.<name>]` (docs/SPEC.md §9.3.1). Parameters are stored in
    /// the constant slots *before* the constants (`Slot::Const(i)`), so one
    /// `Env::consts` array serves both; the kind is kept apart for messages
    /// and for the parameter-value scope, which may use neither.
    Param(usize),
    State(usize),
    Derived(usize),
    /// The loop variables `i` and `j`, reserved everywhere.
    Loop(Slot),
}

impl NameKind {
    pub(crate) fn describe(&self) -> &'static str {
        match self {
            NameKind::Unit(_) => "a unit",
            NameKind::EnumType(_) => "an enumeration type",
            NameKind::Const(_) => "a constant",
            NameKind::Param(_) => "a parameter",
            NameKind::State(_) => "a state variable",
            NameKind::Derived(_) => "a derived value",
            NameKind::Loop(_) => "a loop variable",
        }
    }
}

/// The one namespace of a sport file: every global name with its kind, plus
/// the types the checker needs. `None` in a type slot means the item is not
/// (yet, or at all) usable; references to it are suppressed, not reported.
#[derive(Clone, Debug, Default)]
pub(crate) struct Names {
    pub map: HashMap<String, NameKind>,
    pub enums: Vec<EnumDecl>,
    pub const_ty: Vec<Option<Ty>>,
    pub state_ty: Vec<Option<Ty>>,
    pub derived_ty: Vec<Option<Ty>>,
}

impl Names {
    pub(crate) fn with_loop_vars() -> Self {
        let mut n = Names::default();
        n.map.insert("i".into(), NameKind::Loop(Slot::LoopI));
        n.map.insert("j".into(), NameKind::Loop(Slot::LoopJ));
        n
    }

    /// Adds a global name; `Err` describes the collision.
    pub(crate) fn declare(&mut self, name: &str, kind: NameKind) -> Result<(), String> {
        if is_keyword(name) {
            return Err(format!("'{name}' is a keyword of the expression language"));
        }
        if let Some(existing) = self.map.get(name) {
            return Err(format!(
                "name '{name}' is already used as {}",
                existing.describe()
            ));
        }
        self.map.insert(name.to_owned(), kind);
        Ok(())
    }

    pub(crate) fn describe_ty(&self, ty: Ty) -> String {
        match ty {
            Ty::Number => "number".into(),
            Ty::Length => "length".into(),
            Ty::Bool => "bool".into(),
            Ty::Enum(i) => self.enums.get(i).map_or_else(
                || "enumeration".into(),
                |e| format!("enumeration {}", e.name),
            ),
        }
    }
}

/// Which names an expression may use, by position in the file.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Scope<'a> {
    pub names: &'a Names,
    /// Constants and parameters may be referenced. False only for parameter
    /// values (defaults, preset values, overrides), which may use nothing but
    /// literals, units and enumerations (docs/SPEC.md §9.3.1).
    pub consts: bool,
    pub state: bool,
    pub derived: bool,
    /// Action parameters, in declaration order.
    pub params: Option<&'a [(String, Ty)]>,
    pub loop_i: bool,
    pub loop_j: bool,
}

impl<'a> Scope<'a> {
    /// Constants, parameters, units and enumerations only.
    pub(crate) fn constants(names: &'a Names) -> Self {
        Scope {
            names,
            consts: true,
            state: false,
            derived: false,
            params: None,
            loop_i: false,
            loop_j: false,
        }
    }

    /// Literals, units and enumerations only: the value of a parameter.
    pub(crate) fn parameter_values(names: &'a Names) -> Self {
        Scope {
            consts: false,
            ..Scope::constants(names)
        }
    }

    pub(crate) fn family(names: &'a Names, loop_i: bool, loop_j: bool) -> Self {
        Scope {
            loop_i,
            loop_j,
            ..Scope::constants(names)
        }
    }

    /// Constants, state and derived values: derived values and graphics.
    pub(crate) fn rules(names: &'a Names) -> Self {
        Scope {
            state: true,
            derived: true,
            ..Scope::constants(names)
        }
    }

    pub(crate) fn action(names: &'a Names, params: &'a [(String, Ty)]) -> Self {
        Scope {
            params: Some(params),
            ..Scope::rules(names)
        }
    }
}

/// Why checking stopped.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CheckFail {
    /// A located error (byte offset into the expression).
    At(usize, String),
    /// The expression depends on an item that already failed; nothing new to
    /// report.
    Poisoned,
}

fn err<T>(pos: usize, message: impl Into<String>) -> Result<T, CheckFail> {
    Err(CheckFail::At(pos, message.into()))
}

/// 1-based character column of byte offset `pos` in `src`.
pub(crate) fn column(src: &str, pos: usize) -> u32 {
    let pos = pos.min(src.len());
    let mut p = pos;
    while !src.is_char_boundary(p) {
        p -= 1;
    }
    u32::try_from(src[..p].chars().count() + 1).unwrap_or(u32::MAX)
}

/// Resolves and types `ast`.
pub(crate) fn check(ast: &Ast, scope: &Scope<'_>, src: &str) -> Result<Compiled, CheckFail> {
    let c = Checker { scope, src };
    c.node(ast)
}

struct Checker<'a, 'b> {
    scope: &'a Scope<'b>,
    src: &'a str,
}

impl Checker<'_, '_> {
    fn names(&self) -> &Names {
        self.scope.names
    }

    fn ty(&self, t: Ty) -> String {
        self.names().describe_ty(t)
    }

    fn node(&self, ast: &Ast) -> Result<Compiled, CheckFail> {
        match ast {
            Ast::Number { value, unit, pos } => match unit {
                None => Ok(Compiled::lit(*value, Ty::Number)),
                Some((u, upos)) => match self.names().map.get(u) {
                    Some(NameKind::Unit(m)) => {
                        let v = value * m;
                        if !v.is_finite() {
                            return err(*pos, "length literal is not finite");
                        }
                        Ok(Compiled::lit(v, Ty::Length))
                    }
                    Some(k) => err(*upos, format!("'{u}' is {}, not a unit", k.describe())),
                    None => err(*upos, format!("unknown unit '{u}'")),
                },
            },
            Ast::Bool { value, .. } => Ok(Compiled::lit(f64::from(*value), Ty::Bool)),
            Ast::Name { name, pos } => self.name(name, *pos),
            Ast::Member {
                ty,
                pos,
                variant,
                variant_pos,
            } => match self.names().map.get(ty) {
                Some(NameKind::EnumType(e)) => {
                    let decl = &self.names().enums[*e];
                    match decl.variants.iter().position(|v| v == variant) {
                        Some(i) => Ok(Compiled::lit(i as f64, Ty::Enum(*e))),
                        None => err(
                            *variant_pos,
                            format!("enumeration '{ty}' has no variant '{variant}'"),
                        ),
                    }
                }
                Some(k) => err(
                    *pos,
                    format!("'{ty}' is {}, not an enumeration type", k.describe()),
                ),
                None => err(*pos, format!("unknown enumeration type '{ty}'")),
            },
            Ast::Neg { inner, pos } => {
                let c = self.node(inner)?;
                if !c.ty.is_numeric() {
                    return err(
                        *pos,
                        format!("'-' needs a number or a length, found {}", self.ty(c.ty)),
                    );
                }
                Ok(Compiled {
                    node: Node::Neg(Box::new(c.node)),
                    ty: c.ty,
                })
            }
            Ast::Not { inner, pos } => {
                let c = self.node(inner)?;
                if c.ty != Ty::Bool {
                    return err(*pos, format!("'not' needs a bool, found {}", self.ty(c.ty)));
                }
                Ok(Compiled {
                    node: Node::Not(Box::new(c.node)),
                    ty: Ty::Bool,
                })
            }
            Ast::Binary { op, lhs, rhs, pos } => {
                let l = self.node(lhs)?;
                let r = self.node(rhs)?;
                let ty =
                    match (op, l.ty, r.ty) {
                        (BinOp::Add | BinOp::Sub, Ty::Number, Ty::Number) => Ty::Number,
                        (BinOp::Add | BinOp::Sub, Ty::Length, Ty::Length) => Ty::Length,
                        (BinOp::Mul, Ty::Number, Ty::Number) => Ty::Number,
                        (BinOp::Mul, Ty::Length, Ty::Number)
                        | (BinOp::Mul, Ty::Number, Ty::Length) => Ty::Length,
                        (BinOp::Div, Ty::Number, Ty::Number)
                        | (BinOp::Div, Ty::Length, Ty::Length) => Ty::Number,
                        (BinOp::Div, Ty::Length, Ty::Number) => Ty::Length,
                        _ => {
                            return err(
                                *pos,
                                format!(
                                    "'{}' cannot combine {} and {}",
                                    op.symbol(),
                                    self.ty(l.ty),
                                    self.ty(r.ty)
                                ),
                            );
                        }
                    };
                Ok(Compiled {
                    node: Node::Arith {
                        op: *op,
                        lhs: Box::new(l.node),
                        rhs: Box::new(r.node),
                        col: column(self.src, *pos),
                    },
                    ty,
                })
            }
            Ast::Compare { op, lhs, rhs, pos } => {
                let l = self.node(lhs)?;
                let r = self.node(rhs)?;
                let ok = match op {
                    CmpOp::Eq | CmpOp::Ne => l.ty == r.ty,
                    _ => l.ty == r.ty && l.ty.is_numeric(),
                };
                if !ok {
                    return err(
                        *pos,
                        format!(
                            "'{}' cannot compare {} with {}",
                            op.symbol(),
                            self.ty(l.ty),
                            self.ty(r.ty)
                        ),
                    );
                }
                Ok(Compiled {
                    node: Node::Cmp {
                        op: *op,
                        lhs: Box::new(l.node),
                        rhs: Box::new(r.node),
                    },
                    ty: Ty::Bool,
                })
            }
            Ast::And { lhs, rhs, pos } | Ast::Or { lhs, rhs, pos } => {
                let word = if matches!(ast, Ast::And { .. }) {
                    "and"
                } else {
                    "or"
                };
                let l = self.node(lhs)?;
                let r = self.node(rhs)?;
                if l.ty != Ty::Bool || r.ty != Ty::Bool {
                    return err(
                        *pos,
                        format!(
                            "'{word}' needs two bools, found {} and {}",
                            self.ty(l.ty),
                            self.ty(r.ty)
                        ),
                    );
                }
                let (l, r) = (Box::new(l.node), Box::new(r.node));
                Ok(Compiled {
                    node: if word == "and" {
                        Node::And(l, r)
                    } else {
                        Node::Or(l, r)
                    },
                    ty: Ty::Bool,
                })
            }
            Ast::If {
                cond,
                then,
                els,
                pos,
            } => {
                let c = self.node(cond)?;
                if c.ty != Ty::Bool {
                    return err(
                        *pos,
                        format!("'if' needs a bool condition, found {}", self.ty(c.ty)),
                    );
                }
                let t = self.node(then)?;
                let e = self.node(els)?;
                if t.ty != e.ty {
                    return err(
                        *pos,
                        format!(
                            "'if' branches differ: then is {}, else is {}",
                            self.ty(t.ty),
                            self.ty(e.ty)
                        ),
                    );
                }
                Ok(Compiled {
                    node: Node::If(Box::new(c.node), Box::new(t.node), Box::new(e.node)),
                    ty: t.ty,
                })
            }
            Ast::Call { func, args, pos } => {
                let mut cs = Vec::with_capacity(args.len());
                for a in args {
                    cs.push(self.node(a)?);
                }
                if !matches!(func, Func::Min | Func::Max | Func::Clamp) {
                    return self.math(*func, cs, *pos);
                }
                let ty = cs.first().map_or(Ty::Number, |c| c.ty);
                if !ty.is_numeric() || cs.iter().any(|c| c.ty != ty) {
                    let found: Vec<String> = cs.iter().map(|c| self.ty(c.ty)).collect();
                    return err(
                        *pos,
                        format!(
                            "{} needs arguments of one numeric type, found {}",
                            func.name(),
                            found.join(", ")
                        ),
                    );
                }
                let mut it = cs.into_iter().map(|c| Box::new(c.node));
                let node = match (func, it.next(), it.next(), it.next()) {
                    (Func::Min, Some(a), Some(b), None) => Node::Min(a, b),
                    (Func::Max, Some(a), Some(b), None) => Node::Max(a, b),
                    (Func::Clamp, Some(a), Some(b), Some(c)) => Node::Clamp(a, b, c),
                    _ => {
                        return err(
                            *pos,
                            format!("{} has the wrong number of arguments", func.name()),
                        );
                    }
                };
                Ok(Compiled { node, ty })
            }
        }
    }

    /// `sqrt sin cos asin acos atan2 leg` (the parser has checked the arity).
    fn math(&self, func: Func, args: Vec<Compiled>, pos: usize) -> Result<Compiled, CheckFail> {
        let tys: Vec<Ty> = args.iter().map(|c| c.ty).collect();
        let (ok, ty, want) = match func {
            Func::Atan2 => (
                matches!(tys[..], [Ty::Number, Ty::Number] | [Ty::Length, Ty::Length]),
                Ty::Number,
                "two numbers or two lengths",
            ),
            Func::Leg => (
                matches!(tys[..], [Ty::Length, Ty::Length]),
                Ty::Length,
                "two lengths",
            ),
            _ => (matches!(tys[..], [Ty::Number]), Ty::Number, "a number"),
        };
        if !ok {
            let found: Vec<String> = tys.iter().map(|t| self.ty(*t)).collect();
            return err(
                pos,
                format!("{} needs {want}, found {}", func.name(), found.join(", ")),
            );
        }
        Ok(Compiled {
            node: Node::Math {
                func,
                args: args.into_iter().map(|c| c.node).collect(),
                col: column(self.src, pos),
            },
            ty,
        })
    }

    fn name(&self, name: &str, pos: usize) -> Result<Compiled, CheckFail> {
        if let Some(params) = self.scope.params
            && let Some(i) = params.iter().position(|(n, _)| n == name)
        {
            return Ok(Compiled {
                node: Node::Ref(Slot::Param(i)),
                ty: params[i].1,
            });
        }
        let names = self.names();
        let Some(kind) = names.map.get(name) else {
            if !self.scope.consts {
                return err(
                    pos,
                    format!(
                        "unknown name '{name}'; a parameter value may use only numbers, units and enumerations (constants are not in scope here)"
                    ),
                );
            }
            return err(pos, format!("unknown name '{name}'"));
        };
        match kind {
            NameKind::Unit(_) => err(
                pos,
                format!("'{name}' is a unit; write a number before it, for example 1 {name}"),
            ),
            NameKind::EnumType(_) => err(
                pos,
                format!("'{name}' is an enumeration type; write {name}.<variant>"),
            ),
            NameKind::Const(i) | NameKind::Param(i) => {
                if !self.scope.consts {
                    return err(
                        pos,
                        format!(
                            "'{name}' is {}; a parameter value may use only numbers, units and enumerations",
                            kind.describe()
                        ),
                    );
                }
                match names.const_ty.get(*i).copied().flatten() {
                    Some(ty) => Ok(Compiled {
                        node: Node::Ref(Slot::Const(*i)),
                        ty,
                    }),
                    None => Err(CheckFail::Poisoned),
                }
            }
            NameKind::State(i) => {
                if !self.scope.state {
                    return err(pos, format!("state variable '{name}' cannot be used here"));
                }
                match names.state_ty.get(*i).copied().flatten() {
                    Some(ty) => Ok(Compiled {
                        node: Node::Ref(Slot::State(*i)),
                        ty,
                    }),
                    None => Err(CheckFail::Poisoned),
                }
            }
            NameKind::Derived(i) => {
                if !self.scope.derived {
                    return err(pos, format!("derived value '{name}' cannot be used here"));
                }
                match names.derived_ty.get(*i).copied().flatten() {
                    Some(ty) => Ok(Compiled {
                        node: Node::Ref(Slot::Derived(*i)),
                        ty,
                    }),
                    None => Err(CheckFail::Poisoned),
                }
            }
            NameKind::Loop(slot) => {
                let allowed = match slot {
                    Slot::LoopI => self.scope.loop_i,
                    _ => self.scope.loop_j,
                };
                if !allowed {
                    let what = if *slot == Slot::LoopI {
                        "count"
                    } else {
                        "count_j"
                    };
                    return err(
                        pos,
                        format!("loop variable '{name}' is only defined in a family with {what}"),
                    );
                }
                Ok(Compiled {
                    node: Node::Ref(*slot),
                    ty: Ty::Number,
                })
            }
        }
    }
}
