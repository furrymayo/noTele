//! SPDX licence expressions: parse and check against the dependency gate
//! of docs/PLAN.md ("Dependency and licence gate").

/// Licences a linked Rust crate, model or dataset may be used under without
/// asking Caleb (docs/PLAN.md). LGPL is allowed only for dynamically linked
/// system libraries, which are not Rust crates, so it is not listed here.
pub const ALLOWED: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "Unicode-DFS-2016",
    "MPL-2.0",
];

/// Allowed `<licence> WITH <exception>` pairs.
pub const ALLOWED_WITH: &[(&str, &str)] = &[("Apache-2.0", "LLVM-exception")];

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    Id(String),
    With(String, String),
    And(Vec<Expr>),
    Or(Vec<Expr>),
}

fn tokens(s: &str) -> Vec<String> {
    let s = s.replace('(', " ( ").replace(')', " ) ");
    s.split_whitespace().map(str::to_owned).collect()
}

/// Normalises an expression for comparison: old-style `MIT/Apache-2.0`
/// becomes `MIT OR Apache-2.0`, whitespace is collapsed.
pub fn normalise(s: &str) -> String {
    tokens(&s.replace('/', " OR "))
        .join(" ")
        .replace("( ", "(")
        .replace(" )", ")")
}

struct P {
    t: Vec<String>,
    i: usize,
}

impl P {
    fn peek(&self) -> Option<&str> {
        self.t.get(self.i).map(String::as_str)
    }
    fn next(&mut self) -> Option<String> {
        let t = self.t.get(self.i).cloned();
        self.i += 1;
        t
    }
    fn or(&mut self) -> Result<Expr, String> {
        let mut v = vec![self.and()?];
        while self.peek() == Some("OR") {
            self.i += 1;
            v.push(self.and()?);
        }
        Ok(if v.len() == 1 {
            v.remove(0)
        } else {
            Expr::Or(v)
        })
    }
    fn and(&mut self) -> Result<Expr, String> {
        let mut v = vec![self.atom()?];
        while self.peek() == Some("AND") {
            self.i += 1;
            v.push(self.atom()?);
        }
        Ok(if v.len() == 1 {
            v.remove(0)
        } else {
            Expr::And(v)
        })
    }
    fn atom(&mut self) -> Result<Expr, String> {
        match self.next().as_deref() {
            Some("(") => {
                let e = self.or()?;
                if self.next().as_deref() != Some(")") {
                    return Err("missing ')'".into());
                }
                Ok(e)
            }
            Some(id) if !matches!(id, ")" | "AND" | "OR" | "WITH") => {
                let id = id.to_owned();
                if self.peek() == Some("WITH") {
                    self.i += 1;
                    let exc = self.next().ok_or("WITH needs an exception")?;
                    return Ok(Expr::With(id, exc));
                }
                Ok(Expr::Id(id))
            }
            other => Err(format!("unexpected {other:?}")),
        }
    }
}

pub fn parse(s: &str) -> Result<Expr, String> {
    let mut p = P {
        t: tokens(&s.replace('/', " OR ")),
        i: 0,
    };
    if p.t.is_empty() {
        return Err("empty licence expression".into());
    }
    let e = p.or()?;
    if p.i != p.t.len() {
        return Err(format!("trailing tokens in licence expression '{s}'"));
    }
    Ok(e)
}

/// Whether the expression can be satisfied using allowed licences only.
pub fn allowed(e: &Expr) -> bool {
    match e {
        Expr::Id(id) => ALLOWED.contains(&id.as_str()),
        Expr::With(id, exc) => ALLOWED_WITH.iter().any(|(a, b)| a == id && b == exc),
        Expr::And(v) => v.iter().all(allowed),
        Expr::Or(v) => v.iter().any(allowed),
    }
}

/// Parses and checks; `Err` explains why a licence is not usable.
pub fn check(s: &str) -> Result<(), String> {
    let e = parse(s).map_err(|e| format!("cannot parse licence '{s}': {e}"))?;
    if allowed(&e) {
        Ok(())
    } else {
        Err(format!(
            "licence '{s}' is not satisfiable with the allowed set (docs/PLAN.md licence gate)"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allowed_expressions() {
        for s in [
            "MIT OR Apache-2.0",
            "MIT/Apache-2.0",
            "(MIT OR Apache-2.0) AND Unicode-3.0",
            "Unlicense OR MIT",
            "Apache-2.0 OR BSL-1.0",
            "Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT",
            "Zlib OR Apache-2.0 OR MIT",
            "BSD-3-Clause",
        ] {
            assert_eq!(check(s), Ok(()), "{s}");
        }
    }

    #[test]
    fn refused_expressions() {
        for s in [
            "GPL-3.0-only",
            "AGPL-3.0-or-later OR GPL-3.0",
            "MIT AND GPL-2.0",
            "LGPL-2.1-or-later",
            "Unlicense",
            "CC-BY-NC-4.0",
            "GPL-2.0 WITH Classpath-exception-2.0",
            "",
            "MIT OR",
            "(MIT",
        ] {
            assert!(check(s).is_err(), "{s}");
        }
    }

    #[test]
    fn normalisation() {
        assert_eq!(normalise("MIT/Apache-2.0"), "MIT OR Apache-2.0");
        assert_eq!(
            normalise("(MIT  OR Apache-2.0) AND Unicode-3.0"),
            "(MIT OR Apache-2.0) AND Unicode-3.0"
        );
    }
}
