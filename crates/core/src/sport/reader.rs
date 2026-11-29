//! Typed access to the value tree with located errors: required keys,
//! unknown keys, wrong TOML types, identifiers.

use super::error::{Sink, Span};
use super::tree::{Entry, Item, Node};

/// Appends `key` to a dotted path.
pub(crate) fn join(path: &str, key: &str) -> String {
    if path.is_empty() {
        key.to_owned()
    } else {
        format!("{path}.{key}")
    }
}

/// `path[index]`.
pub(crate) fn indexed(path: &str, index: usize) -> String {
    format!("{path}[{index}]")
}

/// `[a-z_][a-z0-9_]*`: names of units, enums, constants, state, derived
/// values, families, graphics, actions and parameters.
pub(crate) fn is_ident(s: &str) -> bool {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) if c == '_' || c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c == '_' || c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// `[a-z0-9-]+`: the sport id.
pub(crate) fn is_slug(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c == '-' || c.is_ascii_lowercase() || c.is_ascii_digit())
}

/// A table being read key by key; unknown keys are reported by [`finish`].
///
/// [`finish`]: TableReader::finish
pub(crate) struct TableReader<'a> {
    entries: &'a [Entry],
    span: Span,
    path: String,
    used: Vec<bool>,
}

impl<'a> TableReader<'a> {
    /// `None` (with an error) when `item` is not a table.
    pub(crate) fn new(item: &'a Item, path: &str, sink: &mut Sink<'_>) -> Option<Self> {
        match &item.node {
            Node::Table(entries) => Some(TableReader {
                entries,
                span: item.span,
                path: path.to_owned(),
                used: vec![false; entries.len()],
            }),
            other => {
                sink.span(
                    item.span,
                    path,
                    format!("expected a table, found {}", other.type_name()),
                );
                None
            }
        }
    }

    pub(crate) fn span(&self) -> Span {
        self.span
    }

    pub(crate) fn key_path(&self, key: &str) -> String {
        join(&self.path, key)
    }

    /// The entry for `key`, marked as read.
    pub(crate) fn entry(&mut self, key: &str) -> Option<&'a Entry> {
        let i = self.entries.iter().position(|e| e.key == key)?;
        self.used[i] = true;
        Some(&self.entries[i])
    }

    /// The value for `key`, marked as read.
    pub(crate) fn get(&mut self, key: &str) -> Option<&'a Item> {
        self.entry(key).map(|e| &e.value)
    }

    /// The value for `key`, or an error at the table's position.
    pub(crate) fn require(&mut self, key: &str, sink: &mut Sink<'_>) -> Option<&'a Item> {
        let found = self.get(key);
        if found.is_none() {
            sink.span(self.span, &self.key_path(key), "missing required key");
        }
        found
    }

    /// Every entry, all marked as read (for tables used as maps).
    pub(crate) fn all(&mut self) -> &'a [Entry] {
        self.used.iter_mut().for_each(|u| *u = true);
        self.entries
    }

    /// Reports every key that was not read.
    pub(crate) fn finish(self, sink: &mut Sink<'_>) {
        for (e, used) in self.entries.iter().zip(&self.used) {
            if !used {
                sink.span(e.key_span, &self.key_path(&e.key), "unknown key");
            }
        }
    }
}

fn wrong_type(item: &Item, path: &str, want: &str, sink: &mut Sink<'_>) {
    sink.span(
        item.span,
        path,
        format!("expected {want}, found {}", item.node.type_name()),
    );
}

pub(crate) fn as_str<'a>(item: &'a Item, path: &str, sink: &mut Sink<'_>) -> Option<&'a str> {
    match &item.node {
        Node::Str(s) => Some(s),
        _ => {
            wrong_type(item, path, "a string", sink);
            None
        }
    }
}

/// A non-empty string.
pub(crate) fn as_text<'a>(item: &'a Item, path: &str, sink: &mut Sink<'_>) -> Option<&'a str> {
    let s = as_str(item, path, sink)?;
    if s.trim().is_empty() {
        sink.span(item.span, path, "must not be empty");
        return None;
    }
    Some(s)
}

/// A string that is an identifier (`[a-z_][a-z0-9_]*`).
pub(crate) fn as_ident<'a>(item: &'a Item, path: &str, sink: &mut Sink<'_>) -> Option<&'a str> {
    let s = as_str(item, path, sink)?;
    if !is_ident(s) {
        sink.span(
            item.span,
            path,
            format!("'{s}' is not an identifier ([a-z_][a-z0-9_]*)"),
        );
        return None;
    }
    Some(s)
}

/// An integer within `min..=max`.
pub(crate) fn as_int(
    item: &Item,
    path: &str,
    min: i64,
    max: i64,
    sink: &mut Sink<'_>,
) -> Option<i64> {
    match &item.node {
        Node::Int(n) if (min..=max).contains(n) => Some(*n),
        Node::Int(n) => {
            sink.span(item.span, path, format!("{n} is outside {min}..={max}"));
            None
        }
        _ => {
            wrong_type(item, path, "an integer", sink);
            None
        }
    }
}

pub(crate) fn as_bool(item: &Item, path: &str, sink: &mut Sink<'_>) -> Option<bool> {
    match &item.node {
        Node::Bool(b) => Some(*b),
        _ => {
            wrong_type(item, path, "a boolean", sink);
            None
        }
    }
}

/// A finite number (TOML integer or float).
pub(crate) fn as_number(item: &Item, path: &str, sink: &mut Sink<'_>) -> Option<f64> {
    let v = match &item.node {
        Node::Int(n) => *n as f64,
        Node::Float(x) => *x,
        _ => {
            wrong_type(item, path, "a number", sink);
            return None;
        }
    };
    if !v.is_finite() {
        sink.span(item.span, path, "number is not finite");
        return None;
    }
    Some(v)
}

pub(crate) fn as_array<'a>(item: &'a Item, path: &str, sink: &mut Sink<'_>) -> Option<&'a [Item]> {
    match &item.node {
        Node::Array(a) => Some(a),
        _ => {
            wrong_type(item, path, "an array", sink);
            None
        }
    }
}

/// One of a fixed set of words.
pub(crate) fn as_choice<'a>(
    item: &'a Item,
    path: &str,
    choices: &[&'static str],
    sink: &mut Sink<'_>,
) -> Option<&'static str> {
    let s = as_str(item, path, sink)?;
    match choices.iter().find(|c| **c == s) {
        Some(c) => Some(c),
        None => {
            sink.span(
                item.span,
                path,
                format!("'{s}' is not one of {}", choices.join(", ")),
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identifiers_and_slugs() {
        assert!(is_ident("a_b1") && is_ident("_x") && !is_ident("1a") && !is_ident("A"));
        assert!(!is_ident("") && !is_ident("a-b"));
        assert!(is_slug("abc-1") && !is_slug("Abc") && !is_slug("") && !is_slug("a_b"));
    }
}
