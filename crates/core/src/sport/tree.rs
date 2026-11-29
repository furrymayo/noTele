//! The parsed TOML document as a private value tree with spans.
//!
//! This is the only file of `notele-core` that names the `toml` crate: the
//! rest of the loader works on [`Item`] and nothing from `toml` reaches a
//! public item (docs/SPEC.md §16, T-CRATES rule 3). Tables keep their entries
//! in declaration order (sorted by key position), which the loader relies on
//! for the order of state variables.

use super::error::Span;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// A TOML value without its span.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Node {
    Str(String),
    Int(i64),
    /// May be infinite or NaN (`inf`, `nan`, `1e400`); users check.
    Float(f64),
    Bool(bool),
    Array(Vec<Item>),
    /// Entries in declaration order.
    Table(Vec<Entry>),
    /// A TOML type this format never uses (date-times) or a value that does
    /// not fit (an integer beyond `i64`); the text names it in messages.
    Other(&'static str),
}

impl Node {
    /// The name used in "expected X, found Y" messages.
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Node::Str(_) => "string",
            Node::Int(_) => "integer",
            Node::Float(_) => "float",
            Node::Bool(_) => "boolean",
            Node::Array(_) => "array",
            Node::Table(_) => "table",
            Node::Other(s) => s,
        }
    }
}

/// A value and where it is in the file. For a table defined by a header the
/// span is the header (`[state.down]`, `[[family]]`); for an inline table or
/// array it is the brackets; for a scalar it is the literal.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Item {
    pub span: Span,
    pub node: Node,
}

/// One `key = value` of a table, with the key's own span.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Entry {
    pub key: String,
    pub key_span: Span,
    pub value: Item,
}

/// Parses a TOML document. `Err` is the byte offset and message of the
/// first syntax error.
pub(crate) fn parse(text: &str) -> Result<Item, (usize, String)> {
    match DeTable::parse(text) {
        Ok(table) => {
            let span = to_span(table.span());
            Ok(Item {
                span,
                node: convert_table(table.get_ref()),
            })
        }
        Err(e) => Err((e.span().map_or(0, |s| s.start), e.message().to_owned())),
    }
}

fn to_span(r: std::ops::Range<usize>) -> Span {
    Span {
        start: r.start,
        end: r.end,
    }
}

fn convert(v: &Spanned<DeValue<'_>>) -> Item {
    let span = to_span(v.span());
    let node = match v.get_ref() {
        DeValue::String(s) => Node::Str(s.to_string()),
        DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
            Ok(n) => Node::Int(n),
            Err(_) => Node::Other("integer beyond 64 bits"),
        },
        DeValue::Float(f) => match f.as_str().parse::<f64>() {
            Ok(x) => Node::Float(x),
            Err(_) => Node::Other("unreadable float"),
        },
        DeValue::Boolean(b) => Node::Bool(*b),
        DeValue::Datetime(_) => Node::Other("date-time"),
        DeValue::Array(a) => Node::Array(a.iter().map(convert).collect()),
        DeValue::Table(t) => convert_table(t),
    };
    Item { span, node }
}

fn convert_table(t: &DeTable<'_>) -> Node {
    let mut entries: Vec<Entry> = t
        .iter()
        .map(|(k, v)| Entry {
            key: k.get_ref().to_string(),
            key_span: to_span(k.span()),
            value: convert(v),
        })
        .collect();
    entries.sort_by_key(|e| e.key_span.start);
    Node::Table(entries)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn declaration_order_and_spans() {
        let text = "zeta = 1\n[alpha]\nb = 2.5\na = true\n[[arr]]\nk = 'v'\n";
        let root = parse(text).unwrap();
        let Node::Table(entries) = &root.node else {
            panic!("root is a table")
        };
        let keys: Vec<&str> = entries.iter().map(|e| e.key.as_str()).collect();
        assert_eq!(keys, ["zeta", "alpha", "arr"]);
        let Node::Table(alpha) = &entries[1].value.node else {
            panic!("alpha is a table")
        };
        assert_eq!(alpha[0].key, "b");
        assert_eq!(alpha[1].key, "a");
        assert_eq!(
            &text[alpha[0].value.span.start..alpha[0].value.span.end],
            "2.5"
        );
        // A header-defined table's span is its header.
        assert_eq!(
            &text[entries[1].value.span.start..entries[1].value.span.end],
            "[alpha]"
        );
    }

    #[test]
    fn scalars() {
        let text = "a = 1_000\nb = 0x1F\nc = 1e400\nd = 1979-05-27\ne = 99999999999999999999\n";
        let root = parse(text).unwrap();
        let Node::Table(e) = &root.node else { panic!() };
        assert_eq!(e[0].value.node, Node::Int(1000));
        assert_eq!(e[1].value.node, Node::Int(31));
        assert!(matches!(e[2].value.node, Node::Float(x) if x.is_infinite()));
        assert_eq!(e[3].value.node, Node::Other("date-time"));
        assert_eq!(e[4].value.node, Node::Other("integer beyond 64 bits"));
    }

    #[test]
    fn syntax_error_has_an_offset() {
        let (off, msg) = parse("a = 1\nb = \n").unwrap_err();
        assert_eq!(off, 10);
        assert!(!msg.is_empty());
    }
}
