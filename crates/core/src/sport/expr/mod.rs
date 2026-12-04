//! The expression language of sport files (docs/SPEC.md §9.3): small, typed,
//! pure and total.
//!
//! Pipeline: [`parser::parse`] (text to [`Ast`], syntax and limits),
//! [`check::check`] (names resolved to slots, types checked, producing a
//! [`Compiled`] tree), [`eval::eval`] (`f64` arithmetic whose only runtime
//! error is a non-finite result).
//!
//! Runtime values are plain `f64`: numbers and lengths (metres) as
//! themselves, booleans as `0.0` / `1.0`, enumeration variants as their
//! index. The checker guarantees the types, so evaluation has no type
//! dispatch and cannot fail on a mismatch.

pub(crate) mod check;
pub(crate) mod eval;
pub(crate) mod lexer;
pub(crate) mod parser;

/// Longest expression source, bytes.
pub(crate) const MAX_SOURCE_BYTES: usize = 1024;
/// Deepest nesting of parentheses, function arguments, `if` parts and
/// prefix operators.
pub(crate) const MAX_DEPTH: usize = 32;

/// A syntax or type error inside one expression: byte offset into the
/// expression source and a message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ExprError {
    pub offset: usize,
    pub message: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
}

impl BinOp {
    pub(crate) fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CmpOp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl CmpOp {
    pub(crate) fn symbol(self) -> &'static str {
        match self {
            CmpOp::Eq => "==",
            CmpOp::Ne => "!=",
            CmpOp::Lt => "<",
            CmpOp::Le => "<=",
            CmpOp::Gt => ">",
            CmpOp::Ge => ">=",
        }
    }
}

/// The built-in functions (docs/SPEC.md §9.3.2 `FUNC`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Func {
    Min,
    Max,
    Clamp,
    Sqrt,
    Sin,
    Cos,
    Asin,
    Acos,
    /// `atan2(y, x)`.
    Atan2,
    /// `leg(h, a)`: `sqrt((h - a) * (h + a))`, the other side of a right
    /// triangle with hypotenuse `h`.
    Leg,
}

impl Func {
    pub(crate) const ALL: [Func; 10] = [
        Func::Min,
        Func::Max,
        Func::Clamp,
        Func::Sqrt,
        Func::Sin,
        Func::Cos,
        Func::Asin,
        Func::Acos,
        Func::Atan2,
        Func::Leg,
    ];

    pub(crate) fn name(self) -> &'static str {
        match self {
            Func::Min => "min",
            Func::Max => "max",
            Func::Clamp => "clamp",
            Func::Sqrt => "sqrt",
            Func::Sin => "sin",
            Func::Cos => "cos",
            Func::Asin => "asin",
            Func::Acos => "acos",
            Func::Atan2 => "atan2",
            Func::Leg => "leg",
        }
    }

    pub(crate) fn from_name(name: &str) -> Option<Func> {
        Func::ALL.into_iter().find(|f| f.name() == name)
    }

    pub(crate) fn arity(self) -> usize {
        match self {
            Func::Sqrt | Func::Sin | Func::Cos | Func::Asin | Func::Acos => 1,
            Func::Min | Func::Max | Func::Atan2 | Func::Leg => 2,
            Func::Clamp => 3,
        }
    }
}

/// The syntax tree, names unresolved. Positions are byte offsets of the
/// token that introduces the node (the operator for binary nodes).
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ast {
    Number {
        value: f64,
        /// A unit name and its offset: a length literal.
        unit: Option<(String, usize)>,
        pos: usize,
    },
    Bool {
        value: bool,
        pos: usize,
    },
    Name {
        name: String,
        pos: usize,
    },
    /// `ty.variant`: an enumeration literal.
    Member {
        ty: String,
        pos: usize,
        variant: String,
        variant_pos: usize,
    },
    Neg {
        inner: Box<Ast>,
        pos: usize,
    },
    Not {
        inner: Box<Ast>,
        pos: usize,
    },
    Binary {
        op: BinOp,
        lhs: Box<Ast>,
        rhs: Box<Ast>,
        pos: usize,
    },
    Compare {
        op: CmpOp,
        lhs: Box<Ast>,
        rhs: Box<Ast>,
        pos: usize,
    },
    And {
        lhs: Box<Ast>,
        rhs: Box<Ast>,
        pos: usize,
    },
    Or {
        lhs: Box<Ast>,
        rhs: Box<Ast>,
        pos: usize,
    },
    If {
        cond: Box<Ast>,
        then: Box<Ast>,
        els: Box<Ast>,
        pos: usize,
    },
    Call {
        func: Func,
        args: Vec<Ast>,
        pos: usize,
    },
}

impl Ast {
    /// Every identifier used as a value (not units, not enum types), for
    /// dependency analysis before type checking.
    pub(crate) fn names(&self, out: &mut Vec<String>) {
        match self {
            Ast::Number { .. } | Ast::Bool { .. } | Ast::Member { .. } => {}
            Ast::Name { name, .. } => out.push(name.clone()),
            Ast::Neg { inner, .. } | Ast::Not { inner, .. } => inner.names(out),
            Ast::Binary { lhs, rhs, .. }
            | Ast::Compare { lhs, rhs, .. }
            | Ast::And { lhs, rhs, .. }
            | Ast::Or { lhs, rhs, .. } => {
                lhs.names(out);
                rhs.names(out);
            }
            Ast::If {
                cond, then, els, ..
            } => {
                cond.names(out);
                then.names(out);
                els.names(out);
            }
            Ast::Call { args, .. } => args.iter().for_each(|a| a.names(out)),
        }
    }
}

/// A static type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ty {
    /// Dimensionless.
    Number,
    /// Metres.
    Length,
    Bool,
    /// Index into the sport's enumeration list.
    Enum(usize),
}

impl Ty {
    pub(crate) fn is_numeric(self) -> bool {
        matches!(self, Ty::Number | Ty::Length)
    }
}

/// Where a resolved name reads its value from at evaluation time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    Const(usize),
    State(usize),
    Derived(usize),
    Param(usize),
    LoopI,
    LoopJ,
}

/// A checked expression tree.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Lit(f64),
    Ref(Slot),
    Neg(Box<Node>),
    Not(Box<Node>),
    /// `col` is the 1-based character column of the operator, reported when
    /// the result is not finite.
    Arith {
        op: BinOp,
        lhs: Box<Node>,
        rhs: Box<Node>,
        col: u32,
    },
    Cmp {
        op: CmpOp,
        lhs: Box<Node>,
        rhs: Box<Node>,
    },
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    If(Box<Node>, Box<Node>, Box<Node>),
    Min(Box<Node>, Box<Node>),
    Max(Box<Node>, Box<Node>),
    Clamp(Box<Node>, Box<Node>, Box<Node>),
    /// `sqrt sin cos asin acos atan2 leg`, whose result can be non-finite
    /// (domain errors). `col` is the 1-based character column of the function
    /// name, reported like an operator's.
    Math {
        func: Func,
        args: Vec<Node>,
        col: u32,
    },
}

/// A checked expression with its type.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Compiled {
    pub node: Node,
    pub ty: Ty,
}

impl Compiled {
    pub(crate) fn lit(value: f64, ty: Ty) -> Self {
        Compiled {
            node: Node::Lit(value),
            ty,
        }
    }
}
