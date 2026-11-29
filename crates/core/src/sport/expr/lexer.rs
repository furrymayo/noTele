//! Tokens of the expression language (docs/SPEC.md §9.3).
//!
//! `IDENT := [a-z_][a-z0-9_]*`, `NUMBER := [0-9]+ ('.' [0-9]+)? ([eE] [+-]?
//! [0-9]+)?`, symbols `( ) , . + - * / == != < <= > >=`. Offsets are bytes
//! into the expression source; the loader maps them to file positions.

use super::ExprError;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Tok<'s> {
    Num(f64),
    Ident(&'s str),
    Sym(&'static str),
    End,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Token<'s> {
    pub tok: Tok<'s>,
    /// Byte offset of the first character.
    pub start: usize,
    /// Byte offset one past the last character.
    pub end: usize,
}

const SYMBOLS: &[&str] = &[
    "==", "!=", "<=", ">=", "(", ")", ",", ".", "+", "-", "*", "/", "<", ">",
];

pub(crate) fn is_ident_start(c: char) -> bool {
    c == '_' || c.is_ascii_lowercase()
}

pub(crate) fn is_ident_char(c: char) -> bool {
    c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit()
}

/// Splits `src` into tokens, ending with [`Tok::End`].
pub(crate) fn lex(src: &str) -> Result<Vec<Token<'_>>, ExprError> {
    let bytes = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < src.len() {
        let c = src[i..].chars().next().unwrap_or(' ');
        if c.is_whitespace() {
            i += c.len_utf8();
            continue;
        }
        let start = i;
        if c.is_ascii_digit() {
            i = number_end(bytes, i);
            let text = &src[start..i];
            let value: f64 = text.parse().map_err(|_| ExprError {
                offset: start,
                message: format!("'{text}' is not a number"),
            })?;
            if !value.is_finite() {
                return Err(ExprError {
                    offset: start,
                    message: format!("number literal '{text}' is not finite"),
                });
            }
            out.push(Token {
                tok: Tok::Num(value),
                start,
                end: i,
            });
            continue;
        }
        if is_ident_start(c) {
            while i < src.len() && bytes[i].is_ascii() && is_ident_char(bytes[i] as char) {
                i += 1;
            }
            out.push(Token {
                tok: Tok::Ident(&src[start..i]),
                start,
                end: i,
            });
            continue;
        }
        if let Some(sym) = SYMBOLS.iter().find(|s| src[i..].starts_with(**s)) {
            i += sym.len();
            out.push(Token {
                tok: Tok::Sym(sym),
                start,
                end: i,
            });
            continue;
        }
        let message = match c {
            '=' => "unexpected '='; the equality operator is '=='".to_owned(),
            '!' => "unexpected '!'; use 'not' or '!='".to_owned(),
            c if c.is_ascii_uppercase() => {
                format!("unexpected character '{c}'; names are lower-case")
            }
            c => format!("unexpected character '{}'", c.escape_default()),
        };
        return Err(ExprError {
            offset: start,
            message,
        });
    }
    out.push(Token {
        tok: Tok::End,
        start: src.len(),
        end: src.len(),
    });
    Ok(out)
}

/// End of the number literal that starts at `i` (`bytes[i]` is a digit).
fn number_end(bytes: &[u8], mut i: usize) -> usize {
    let digits = |mut k: usize| {
        while k < bytes.len() && bytes[k].is_ascii_digit() {
            k += 1;
        }
        k
    };
    i = digits(i);
    if i + 1 < bytes.len() && bytes[i] == b'.' && bytes[i + 1].is_ascii_digit() {
        i = digits(i + 1);
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut k = i + 1;
        if k < bytes.len() && (bytes[k] == b'+' || bytes[k] == b'-') {
            k += 1;
        }
        if k < bytes.len() && bytes[k].is_ascii_digit() {
            i = digits(k);
        }
    }
    i
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(src: &str) -> Vec<Tok<'_>> {
        lex(src).unwrap().into_iter().map(|t| t.tok).collect()
    }

    #[test]
    fn tokens() {
        assert_eq!(
            kinds("3 yd+ -x_1*(2.5e-1)"),
            vec![
                Tok::Num(3.0),
                Tok::Ident("yd"),
                Tok::Sym("+"),
                Tok::Sym("-"),
                Tok::Ident("x_1"),
                Tok::Sym("*"),
                Tok::Sym("("),
                Tok::Num(0.25),
                Tok::Sym(")"),
                Tok::End
            ]
        );
        assert_eq!(
            kinds("a<=b>=c!=d==e<f>g"),
            vec![
                Tok::Ident("a"),
                Tok::Sym("<="),
                Tok::Ident("b"),
                Tok::Sym(">="),
                Tok::Ident("c"),
                Tok::Sym("!="),
                Tok::Ident("d"),
                Tok::Sym("=="),
                Tok::Ident("e"),
                Tok::Sym("<"),
                Tok::Ident("f"),
                Tok::Sym(">"),
                Tok::Ident("g"),
                Tok::End
            ]
        );
        // `1.` is a number followed by a '.', `2e` a number then an ident.
        assert_eq!(
            kinds("1. 2e"),
            vec![
                Tok::Num(1.0),
                Tok::Sym("."),
                Tok::Num(2.0),
                Tok::Ident("e"),
                Tok::End
            ]
        );
    }

    #[test]
    fn errors_have_offsets() {
        assert_eq!(lex("a = b").unwrap_err().offset, 2);
        assert_eq!(lex("a + B").unwrap_err().offset, 4);
        assert_eq!(lex("1e999").unwrap_err().offset, 0);
        assert_eq!(lex("é").unwrap_err().offset, 0);
    }
}
