//! Located load errors (docs/SPEC.md §9.3 "error format") and the collector
//! the loader writes them into.

use std::fmt;

/// A byte range in the sport file's text. Private: callers see line and
/// column through [`LoadError`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Span {
    pub start: usize,
    pub end: usize,
}

/// One problem found while loading a sport file.
///
/// Displays as `origin:line:col: key: message`. `line` and `col` are 1-based;
/// `col` counts characters, not bytes. `key` is the dotted TOML path of the
/// offending item (`family[3].a.x`, `state.down.max`, `derived.goal_x`), or
/// `toml` for a syntax error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadError {
    pub origin: String,
    pub line: u32,
    pub col: u32,
    pub key: String,
    pub message: String,
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}: {}",
            self.origin, self.line, self.col, self.key, self.message
        )
    }
}

impl std::error::Error for LoadError {}

/// Every independent problem found in one file, in file order. Never empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoadErrors {
    pub errors: Vec<LoadError>,
}

impl fmt::Display for LoadErrors {
    /// One error per line.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, e) in self.errors.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{e}")?;
        }
        Ok(())
    }
}

impl std::error::Error for LoadErrors {}

/// 1-based line and character column of a byte offset in `text`. An offset
/// past the end (or inside a multi-byte character) is moved back to the
/// nearest valid position.
pub(crate) fn line_col(text: &str, offset: usize) -> (u32, u32) {
    let mut o = offset.min(text.len());
    while !text.is_char_boundary(o) {
        o -= 1;
    }
    let before = &text[..o];
    let line = before.matches('\n').count() + 1;
    let line_start = before.rfind('\n').map_or(0, |p| p + 1);
    let col = before[line_start..].chars().count() + 1;
    (
        u32::try_from(line).unwrap_or(u32::MAX),
        u32::try_from(col).unwrap_or(u32::MAX),
    )
}

/// Collects located errors for one file.
pub(crate) struct Sink<'t> {
    origin: &'t str,
    text: &'t str,
    errors: Vec<LoadError>,
}

impl<'t> Sink<'t> {
    pub(crate) fn new(origin: &'t str, text: &'t str) -> Self {
        Sink {
            origin,
            text,
            errors: Vec::new(),
        }
    }

    pub(crate) fn text(&self) -> &'t str {
        self.text
    }

    /// Records an error at a byte offset of the file.
    pub(crate) fn at(&mut self, offset: usize, key: &str, message: impl Into<String>) {
        let (line, col) = line_col(self.text, offset);
        self.errors.push(LoadError {
            origin: self.origin.to_owned(),
            line,
            col,
            key: key.to_owned(),
            message: message.into(),
        });
    }

    /// Records an error at the start of a span.
    pub(crate) fn span(&mut self, span: Span, key: &str, message: impl Into<String>) {
        self.at(span.start, key, message);
    }

    pub(crate) fn is_clean(&self) -> bool {
        self.errors.is_empty()
    }

    /// `Ok(value)` when nothing was recorded, else every error sorted by
    /// position (stable, so two errors at one place keep emission order).
    pub(crate) fn finish<T>(self, value: T) -> Result<T, LoadErrors> {
        if self.errors.is_empty() {
            return Ok(value);
        }
        let mut errors = self.errors;
        errors.sort_by_key(|e| (e.line, e.col));
        Err(LoadErrors { errors })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_and_column_are_one_based_and_count_chars() {
        let t = "ab\ncdé f\n";
        assert_eq!(line_col(t, 0), (1, 1));
        assert_eq!(line_col(t, 1), (1, 2));
        assert_eq!(line_col(t, 3), (2, 1));
        // 'é' is two bytes (offsets 5 and 6); the space after it is the
        // fourth character of its line.
        assert_eq!(line_col(t, 7), (2, 4));
        assert_eq!(line_col(t, 6), (2, 3));
        assert_eq!(line_col(t, 100), (3, 1));
    }

    #[test]
    fn display_format() {
        let e = LoadError {
            origin: "x.toml".into(),
            line: 3,
            col: 7,
            key: "family[0].a.x".into(),
            message: "unknown name 'q'".into(),
        };
        assert_eq!(e.to_string(), "x.toml:3:7: family[0].a.x: unknown name 'q'");
        let all = LoadErrors {
            errors: vec![e.clone(), e],
        };
        assert_eq!(all.to_string().lines().count(), 2);
    }
}
