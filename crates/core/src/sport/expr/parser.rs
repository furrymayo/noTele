//! Recursive-descent parser for the grammar of docs/SPEC.md §9.3.
//!
//! ```text
//! expr   := 'if' expr 'then' expr 'else' expr | or
//! or     := and ('or' and)*
//! and    := not ('and' not)*
//! not    := 'not' not | cmp
//! cmp    := sum (('=='|'!='|'<'|'<='|'>'|'>=') sum)?
//! sum    := prod (('+'|'-') prod)*
//! prod   := unary (('*'|'/') unary)*
//! unary  := '-' unary | atom
//! atom   := NUMBER UNIT? | 'true' | 'false' | 'pi' | IDENT | IDENT '.' IDENT
//!         | FUNC '(' expr (',' expr)* ')' | '(' expr ')'
//! FUNC   := 'min' | 'max' | 'atan2' | 'leg' (two arguments) | 'clamp' (three)
//!         | 'sqrt' | 'sin' | 'cos' | 'asin' | 'acos' (one)
//! ```
//!
//! Nesting is limited to [`MAX_DEPTH`] in two ways, both reported as
//! "nested deeper than 32 levels": the parser's own recursion (parentheses,
//! function arguments, `if` parts, prefix operators) is refused before it
//! recurses further, and the height of the resulting tree (each chained
//! operator adds a level, so `a + b + c` has height 2) is checked as the
//! tree is built. Every accepted expression therefore has a bounded height
//! and the checker, the evaluator and the tree's destructor cannot exhaust
//! the stack either.

use super::lexer::{Tok, Token, lex};
use super::{Ast, BinOp, CmpOp, ExprError, Func, MAX_DEPTH, MAX_SOURCE_BYTES};

pub(crate) const KEYWORDS: &[&str] = &[
    "if", "then", "else", "and", "or", "not", "true", "false", "min", "max", "clamp", "sqrt",
    "sin", "cos", "asin", "acos", "atan2", "leg", "pi",
];

pub(crate) fn is_keyword(s: &str) -> bool {
    KEYWORDS.contains(&s)
}

/// Parses one expression. Errors carry a byte offset into `src`.
pub(crate) fn parse(src: &str) -> Result<Ast, ExprError> {
    if src.len() > MAX_SOURCE_BYTES {
        return Err(ExprError {
            offset: 0,
            message: format!(
                "expression is {} bytes; the limit is {MAX_SOURCE_BYTES}",
                src.len()
            ),
        });
    }
    let toks = lex(src)?;
    let mut p = Parser { toks, pos: 0 };
    let (ast, _) = p.expr(0)?;
    match p.peek() {
        Tok::End => Ok(ast),
        _ => Err(p.unexpected("end of expression")),
    }
}

struct Parser<'s> {
    toks: Vec<Token<'s>>,
    pos: usize,
}

/// A parsed node and the height of its tree (leaves are 0).
type Parsed = Result<(Ast, usize), ExprError>;

impl<'s> Parser<'s> {
    fn peek(&self) -> &Tok<'s> {
        self.toks.get(self.pos).map_or(&Tok::End, |t| &t.tok)
    }

    fn here(&self) -> usize {
        self.toks
            .get(self.pos)
            .map_or_else(|| self.toks.last().map_or(0, |t| t.end), |t| t.start)
    }

    fn advance(&mut self) -> Token<'s> {
        let t = self.toks.get(self.pos).cloned().unwrap_or(Token {
            tok: Tok::End,
            start: self.here(),
            end: self.here(),
        });
        if self.pos < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn is_sym(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Sym(x) if *x == s)
    }

    fn is_kw(&self, s: &str) -> bool {
        matches!(self.peek(), Tok::Ident(x) if *x == s)
    }

    fn expect_sym(&mut self, s: &'static str) -> Result<(), ExprError> {
        if self.is_sym(s) {
            self.advance();
            Ok(())
        } else {
            Err(self.unexpected(&format!("'{s}'")))
        }
    }

    fn expect_kw(&mut self, s: &str) -> Result<(), ExprError> {
        if self.is_kw(s) {
            self.advance();
            Ok(())
        } else {
            Err(self.unexpected(&format!("'{s}'")))
        }
    }

    fn unexpected(&self, wanted: &str) -> ExprError {
        let found = match self.peek() {
            Tok::End => "end of expression".to_owned(),
            Tok::Num(_) => "a number".to_owned(),
            Tok::Ident(s) if is_keyword(s) => format!("keyword '{s}'"),
            Tok::Ident(s) => format!("'{s}'"),
            Tok::Sym(s) => format!("'{s}'"),
        };
        ExprError {
            offset: self.here(),
            message: format!("expected {wanted}, found {found}"),
        }
    }

    fn too_deep(&self, offset: usize) -> ExprError {
        ExprError {
            offset,
            message: format!("expression nested deeper than {MAX_DEPTH} levels"),
        }
    }

    /// Refuses to recurse past `MAX_DEPTH` (checked before recursing).
    fn check_depth(&self, depth: usize) -> Result<(), ExprError> {
        if depth > MAX_DEPTH {
            return Err(self.too_deep(self.here()));
        }
        Ok(())
    }

    /// Height of a node above children of the given heights, or an error at
    /// `pos` when the tree would get too tall.
    fn grow(&self, pos: usize, children: &[usize]) -> Result<usize, ExprError> {
        let h = children.iter().copied().max().unwrap_or(0) + 1;
        if h > MAX_DEPTH {
            return Err(self.too_deep(pos));
        }
        Ok(h)
    }

    fn expr(&mut self, depth: usize) -> Parsed {
        self.check_depth(depth)?;
        if self.is_kw("if") {
            let pos = self.advance().start;
            let (cond, hc) = self.expr(depth + 1)?;
            self.expect_kw("then")?;
            let (then, ht) = self.expr(depth + 1)?;
            self.expect_kw("else")?;
            let (els, he) = self.expr(depth + 1)?;
            let h = self.grow(pos, &[hc, ht, he])?;
            return Ok((
                Ast::If {
                    cond: Box::new(cond),
                    then: Box::new(then),
                    els: Box::new(els),
                    pos,
                },
                h,
            ));
        }
        self.or(depth)
    }

    fn or(&mut self, depth: usize) -> Parsed {
        let (mut lhs, mut h) = self.and(depth)?;
        while self.is_kw("or") {
            let pos = self.advance().start;
            let (rhs, hr) = self.and(depth)?;
            h = self.grow(pos, &[h, hr])?;
            lhs = Ast::Or {
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                pos,
            };
        }
        Ok((lhs, h))
    }

    fn and(&mut self, depth: usize) -> Parsed {
        let (mut lhs, mut h) = self.not(depth)?;
        while self.is_kw("and") {
            let pos = self.advance().start;
            let (rhs, hr) = self.not(depth)?;
            h = self.grow(pos, &[h, hr])?;
            lhs = Ast::And {
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                pos,
            };
        }
        Ok((lhs, h))
    }

    fn not(&mut self, depth: usize) -> Parsed {
        self.check_depth(depth)?;
        if self.is_kw("not") {
            let pos = self.advance().start;
            let (inner, hi) = self.not(depth + 1)?;
            let h = self.grow(pos, &[hi])?;
            return Ok((
                Ast::Not {
                    inner: Box::new(inner),
                    pos,
                },
                h,
            ));
        }
        self.cmp(depth)
    }

    fn cmp(&mut self, depth: usize) -> Parsed {
        let (lhs, hl) = self.sum(depth)?;
        let op = match self.peek() {
            Tok::Sym("==") => CmpOp::Eq,
            Tok::Sym("!=") => CmpOp::Ne,
            Tok::Sym("<") => CmpOp::Lt,
            Tok::Sym("<=") => CmpOp::Le,
            Tok::Sym(">") => CmpOp::Gt,
            Tok::Sym(">=") => CmpOp::Ge,
            _ => return Ok((lhs, hl)),
        };
        let pos = self.advance().start;
        let (rhs, hr) = self.sum(depth)?;
        if matches!(self.peek(), Tok::Sym("==" | "!=" | "<" | "<=" | ">" | ">=")) {
            return Err(ExprError {
                offset: self.here(),
                message: "comparisons do not chain; use 'and' between two comparisons".to_owned(),
            });
        }
        let h = self.grow(pos, &[hl, hr])?;
        Ok((
            Ast::Compare {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                pos,
            },
            h,
        ))
    }

    fn sum(&mut self, depth: usize) -> Parsed {
        let (mut lhs, mut h) = self.prod(depth)?;
        loop {
            let op = match self.peek() {
                Tok::Sym("+") => BinOp::Add,
                Tok::Sym("-") => BinOp::Sub,
                _ => return Ok((lhs, h)),
            };
            let pos = self.advance().start;
            let (rhs, hr) = self.prod(depth)?;
            h = self.grow(pos, &[h, hr])?;
            lhs = Ast::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                pos,
            };
        }
    }

    fn prod(&mut self, depth: usize) -> Parsed {
        let (mut lhs, mut h) = self.unary(depth)?;
        loop {
            let op = match self.peek() {
                Tok::Sym("*") => BinOp::Mul,
                Tok::Sym("/") => BinOp::Div,
                _ => return Ok((lhs, h)),
            };
            let pos = self.advance().start;
            let (rhs, hr) = self.unary(depth)?;
            h = self.grow(pos, &[h, hr])?;
            lhs = Ast::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                pos,
            };
        }
    }

    fn unary(&mut self, depth: usize) -> Parsed {
        self.check_depth(depth)?;
        if self.is_sym("-") {
            let pos = self.advance().start;
            let (inner, hi) = self.unary(depth + 1)?;
            let h = self.grow(pos, &[hi])?;
            return Ok((
                Ast::Neg {
                    inner: Box::new(inner),
                    pos,
                },
                h,
            ));
        }
        self.atom(depth)
    }

    fn atom(&mut self, depth: usize) -> Parsed {
        let t = self.advance();
        if let Tok::Ident(f) = t.tok
            && let Some(func) = Func::from_name(f)
        {
            return self.call(func, t.start, depth);
        }
        match t.tok {
            Tok::Num(value) => {
                let unit_name = match self.peek() {
                    Tok::Ident(u) if !is_keyword(u) => Some((*u).to_owned()),
                    _ => None,
                };
                let unit = unit_name.map(|u| {
                    let ut = self.advance();
                    (u, ut.start)
                });
                Ok((
                    Ast::Number {
                        value,
                        unit,
                        pos: t.start,
                    },
                    0,
                ))
            }
            Tok::Ident("true") => Ok((
                Ast::Bool {
                    value: true,
                    pos: t.start,
                },
                0,
            )),
            Tok::Ident("false") => Ok((
                Ast::Bool {
                    value: false,
                    pos: t.start,
                },
                0,
            )),
            Tok::Ident("pi") => Ok((
                Ast::Number {
                    value: std::f64::consts::PI,
                    unit: None,
                    pos: t.start,
                },
                0,
            )),
            Tok::Ident(kw) if is_keyword(kw) => Err(ExprError {
                offset: t.start,
                message: format!("expected a value, found keyword '{kw}'"),
            }),
            Tok::Ident(name) => {
                if self.is_sym(".") {
                    self.advance();
                    let v = self.advance();
                    return match v.tok {
                        Tok::Ident(variant) if !is_keyword(variant) => Ok((
                            Ast::Member {
                                ty: name.to_owned(),
                                pos: t.start,
                                variant: variant.to_owned(),
                                variant_pos: v.start,
                            },
                            0,
                        )),
                        _ => Err(ExprError {
                            offset: v.start,
                            message: "expected a variant name after '.'".to_owned(),
                        }),
                    };
                }
                Ok((
                    Ast::Name {
                        name: name.to_owned(),
                        pos: t.start,
                    },
                    0,
                ))
            }
            Tok::Sym("(") => {
                let inner = self.expr(depth + 1)?;
                self.expect_sym(")")?;
                Ok(inner)
            }
            Tok::Sym(_) | Tok::End => {
                self.pos = self.pos.saturating_sub(1);
                Err(self.unexpected("a value"))
            }
        }
    }

    /// `FUNC '(' expr (',' expr)* ')'` after the function name at `pos`.
    fn call(&mut self, func: Func, pos: usize, depth: usize) -> Parsed {
        self.expect_sym("(")?;
        let mut args = Vec::new();
        let mut heights = Vec::new();
        let (a, h) = self.expr(depth + 1)?;
        args.push(a);
        heights.push(h);
        while self.is_sym(",") {
            self.advance();
            let (a, h) = self.expr(depth + 1)?;
            args.push(a);
            heights.push(h);
        }
        self.expect_sym(")")?;
        let want = func.arity();
        if args.len() != want {
            let plural = if want == 1 { "argument" } else { "arguments" };
            return Err(ExprError {
                offset: pos,
                message: format!(
                    "{} takes {want} {plural}, found {}",
                    func.name(),
                    args.len()
                ),
            });
        }
        let h = self.grow(pos, &heights)?;
        Ok((Ast::Call { func, args, pos }, h))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(a: &Ast) -> String {
        match a {
            Ast::Number { value, unit, .. } => match unit {
                Some((u, _)) => format!("{value}{u}"),
                None => format!("{value}"),
            },
            Ast::Bool { value, .. } => format!("{value}"),
            Ast::Name { name, .. } => name.clone(),
            Ast::Member { ty, variant, .. } => format!("{ty}.{variant}"),
            Ast::Neg { inner, .. } => format!("(-{})", show(inner)),
            Ast::Not { inner, .. } => format!("(not {})", show(inner)),
            Ast::Binary { op, lhs, rhs, .. } => {
                format!("({} {} {})", show(lhs), op.symbol(), show(rhs))
            }
            Ast::Compare { op, lhs, rhs, .. } => {
                format!("({} {} {})", show(lhs), op.symbol(), show(rhs))
            }
            Ast::And { lhs, rhs, .. } => format!("({} and {})", show(lhs), show(rhs)),
            Ast::Or { lhs, rhs, .. } => format!("({} or {})", show(lhs), show(rhs)),
            Ast::If {
                cond, then, els, ..
            } => format!("(if {} then {} else {})", show(cond), show(then), show(els)),
            Ast::Call { func, args, .. } => {
                let a: Vec<String> = args.iter().map(show).collect();
                format!("{}({})", func.name(), a.join(", "))
            }
        }
    }

    fn p(src: &str) -> String {
        show(&parse(src).unwrap())
    }

    #[test]
    fn precedence() {
        assert_eq!(p("1 + 2 * 3"), "(1 + (2 * 3))");
        assert_eq!(p("1 - 2 - 3"), "((1 - 2) - 3)");
        assert_eq!(p("8 / 2 / 2"), "((8 / 2) / 2)");
        assert_eq!(p("-a * b"), "((-a) * b)");
        assert_eq!(p("- -a"), "(-(-a))");
        assert_eq!(
            p("a < b + 1 and not c or d"),
            "(((a < (b + 1)) and (not c)) or d)"
        );
        assert_eq!(p("not a == b"), "(not (a == b))");
        assert_eq!(p("if a then b else c + 1"), "(if a then b else (c + 1))");
        assert_eq!(p("(if a then 1 else 2) * 3"), "((if a then 1 else 2) * 3)");
        assert_eq!(p("3 yd + 2 * 1 ft"), "(3yd + (2 * 1ft))");
        assert_eq!(
            p("dir.plus_x == dir.minus_x"),
            "(dir.plus_x == dir.minus_x)"
        );
        assert_eq!(p("clamp(x, 0, 1)"), "clamp(x, 0, 1)");
        assert_eq!(
            p("atan2(1, 2) + pi * sqrt(leg(a, b))"),
            "(atan2(1, 2) + (3.141592653589793 * sqrt(leg(a, b))))"
        );
        assert_eq!(p("sin(cos(asin(acos(x))))"), "sin(cos(asin(acos(x))))");
        // `pi` is never a unit: `2 pi` is two atoms.
        assert!(parse("2 pi").is_err());
    }

    #[test]
    fn keyword_after_number_is_not_a_unit() {
        let a = parse("if x > 2 then 1 else 0").unwrap();
        assert_eq!(show(&a), "(if (x > 2) then 1 else 0)");
    }

    #[test]
    fn syntax_errors() {
        let e = parse("a < b < c").unwrap_err();
        assert_eq!(e.offset, 6);
        assert!(e.message.contains("do not chain"));
        assert_eq!(parse("min(1)").unwrap_err().offset, 0);
        assert_eq!(parse("clamp(1, 2)").unwrap_err().offset, 0);
        let e = parse("sqrt(1, 2)").unwrap_err();
        assert_eq!(
            (e.offset, e.message.as_str()),
            (0, "sqrt takes 1 argument, found 2")
        );
        let e = parse("1 + leg(1)").unwrap_err();
        assert_eq!(
            (e.offset, e.message.as_str()),
            (4, "leg takes 2 arguments, found 1")
        );
        assert_eq!(parse("pi(1)").unwrap_err().offset, 2);
        assert_eq!(parse("sin").unwrap_err().offset, 3);
        assert_eq!(parse("(1 + 2").unwrap_err().offset, 6);
        assert_eq!(parse("1 +").unwrap_err().offset, 3);
        assert_eq!(parse("+ 1").unwrap_err().offset, 0);
        assert_eq!(parse("a.1").unwrap_err().offset, 2);
        assert_eq!(parse("if a then b").unwrap_err().offset, 11);
        assert_eq!(parse("a b").unwrap_err().offset, 2);
        assert_eq!(parse("").unwrap_err().offset, 0);
        assert_eq!(parse("then").unwrap_err().offset, 0);
    }

    #[test]
    fn depth_limit() {
        let ok = format!("{}x{}", "(".repeat(32), ")".repeat(32));
        assert!(parse(&ok).is_ok());
        let bad = format!("{}x{}", "(".repeat(33), ")".repeat(33));
        let e = parse(&bad).unwrap_err();
        assert_eq!(e.offset, 33);
        assert!(e.message.contains("deeper than 32"));
        let negs = format!("{}x", "-".repeat(33));
        assert!(parse(&negs).unwrap_err().message.contains("deeper"));
        let nots = format!("{}x", "not ".repeat(33));
        assert!(parse(&nots).unwrap_err().message.contains("deeper"));
        assert!(parse(&format!("{}x", "-".repeat(32))).is_ok());
        // Operator chains grow the tree one level per operator.
        let chain = |n: usize| format!("1{}", " + 1".repeat(n));
        assert!(parse(&chain(32)).is_ok());
        let e = parse(&chain(33)).unwrap_err();
        assert!(e.message.contains("deeper than 32"));
        assert_eq!(e.offset, 2 + 4 * 32, "at the 33rd operator");
        // Precedence levels add up: 17 products of three terms is height 18,
        // 32 products is height 33.
        let mixed = (0..17)
            .map(|_| "1 * 1 * 1".to_owned())
            .collect::<Vec<_>>()
            .join(" + ");
        assert!(parse(&mixed).is_ok());
        let tall = (0..32)
            .map(|_| "1 * 1 * 1".to_owned())
            .collect::<Vec<_>>()
            .join(" + ");
        assert!(parse(&tall).unwrap_err().message.contains("deeper"));
    }

    #[test]
    fn length_limit() {
        let ok = format!("1{}", " ".repeat(1023)); // 1024 bytes
        assert_eq!(ok.len(), MAX_SOURCE_BYTES);
        assert!(parse(&ok).is_ok());
        let bad = format!("{}1", " ".repeat(1024));
        assert_eq!(bad.len(), 1025);
        assert!(parse(&bad).unwrap_err().message.contains("1025 bytes"));
        assert!(parse(&format!("{}1", " ".repeat(1023))).is_ok());
    }
}
