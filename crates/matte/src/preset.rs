//! The keyer preset file (SPEC §10.2; D-027 item 6): TOML with
//! `schema_version = 1` for colour-only presets, or `2` with a required
//! `[difference]` table (`mode`, `d_lo`, `d_hi`, `w_c`). Schema 1 forbids
//! that table and its deterministic writer remains byte-identical.
//!
//! ```toml
//! schema_version = 1
//! name = "syn-p1"
//! revision = 1
//! camera = "synth"
//! lighting = "day"
//!
//! [[include]]
//! label = "turf lit"
//! centre = [y, cb, cr]      # 10-bit code values
//! inner = [ay, acb, acr]    # semi-axes, codes
//! outer = [ay, acb, acr]
//!
//! [[exclude]]
//! # ...
//! ```
//!
//! An entry may carry `group = "turf"` (a slug; absent or empty = in no
//! group), and the top level may declare `blend = [["turf", "paint"], ...]`:
//! pairs of include groups whose colours touch on the field, so their
//! mixtures are paintable (SPEC §10.2, D-027 l). Every group named in
//! `blend` must be the group of at least one include entry, and the blends
//! may imply at most 2048 entry pairs.
//!
//! The loader reports every problem as `origin:line:col: key: message`
//! (1-based line and character column), like the sport-file loader; unknown
//! keys are errors; the values are validated as in
//! [`crate::palette`]. The writer hand-formats the file with a fixed header
//! comment and prints floats so that they parse back to the same `f32`;
//! writes are atomic (temp file + rename). Comments in a file are not
//! preserved by a rewrite: the record of how a preset was sampled lives in
//! docs/STATUS.md, not in the file.

use crate::palette::{MAX_BLEND_PAIRS, MAX_CODE, PaletteError, blend_pairs, is_slug};
use crate::{KeyerPreset, PaletteEntry, YCbCr10};
use std::fmt;
use std::io::Write;
use std::path::Path;
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// Latest supported schema (schema 1 remains supported for colour-only presets).
pub const SCHEMA_VERSION: i64 = 2;
/// Largest preset file, bytes.
pub const MAX_FILE_BYTES: usize = 1024 * 1024;
/// Most entries per list.
pub const MAX_ENTRIES: usize = 256;

/// One located problem in a preset file. Displays as
/// `origin:line:col: key: message`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetError {
    pub origin: String,
    pub line: u32,
    pub col: u32,
    pub key: String,
    pub message: String,
}

impl fmt::Display for PresetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}:{}:{}: {}: {}",
            self.origin, self.line, self.col, self.key, self.message
        )
    }
}

impl std::error::Error for PresetError {}

/// Every independent problem of one file, in file order. Never empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresetErrors {
    pub errors: Vec<PresetError>,
}

impl fmt::Display for PresetErrors {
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

impl std::error::Error for PresetErrors {}

/// 1-based line and character column of a byte offset.
pub fn line_col(text: &str, offset: usize) -> (u32, u32) {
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

// ---- the value tree -------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    start: usize,
}

#[derive(Clone, Debug)]
enum Node {
    Str(String),
    Int(i64),
    Float(f64),
    Bool,
    Array(Vec<Item>),
    Table(Vec<Entry>),
    Other(&'static str),
}

impl Node {
    fn type_name(&self) -> &'static str {
        match self {
            Node::Str(_) => "string",
            Node::Int(_) => "integer",
            Node::Float(_) => "float",
            Node::Bool => "boolean",
            Node::Array(_) => "array",
            Node::Table(_) => "table",
            Node::Other(s) => s,
        }
    }
}

#[derive(Clone, Debug)]
struct Item {
    span: Span,
    node: Node,
}

#[derive(Clone, Debug)]
struct Entry {
    key: String,
    key_span: Span,
    value: Item,
}

fn to_span(r: std::ops::Range<usize>) -> Span {
    Span { start: r.start }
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
        DeValue::Boolean(_) => Node::Bool,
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

// ---- the loader -----------------------------------------------------------

struct Sink<'t> {
    origin: &'t str,
    text: &'t str,
    errors: Vec<PresetError>,
}

impl Sink<'_> {
    fn at(&mut self, span: Span, key: &str, message: impl Into<String>) {
        let (line, col) = line_col(self.text, span.start);
        self.errors.push(PresetError {
            origin: self.origin.to_owned(),
            line,
            col,
            key: key.to_owned(),
            message: message.into(),
        });
    }
}

/// A table being read: every key read is marked, unread keys are errors.
struct Table<'a> {
    entries: &'a [Entry],
    read: Vec<bool>,
    path: String,
    span: Span,
}

impl<'a> Table<'a> {
    fn new(item: &'a Item, path: &str, sink: &mut Sink<'_>) -> Option<Table<'a>> {
        match &item.node {
            Node::Table(entries) => Some(Table {
                entries,
                read: vec![false; entries.len()],
                path: path.to_owned(),
                span: item.span,
            }),
            other => {
                sink.at(
                    item.span,
                    path,
                    format!("expected a table, found {}", other.type_name()),
                );
                None
            }
        }
    }

    fn key_path(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.to_owned()
        } else {
            format!("{}.{key}", self.path)
        }
    }

    fn get(&mut self, key: &str) -> Option<&'a Item> {
        let i = self.entries.iter().position(|e| e.key == key)?;
        self.read[i] = true;
        Some(&self.entries[i].value)
    }

    fn require(&mut self, key: &str, sink: &mut Sink<'_>) -> Option<&'a Item> {
        let v = self.get(key);
        if v.is_none() {
            sink.at(
                self.span,
                &self.key_path(key),
                format!("missing key '{key}'"),
            );
        }
        v
    }

    fn finish(self, sink: &mut Sink<'_>) {
        for (e, read) in self.entries.iter().zip(&self.read) {
            if !read {
                sink.at(
                    e.key_span,
                    &self.key_path(&e.key),
                    format!("unknown key '{}'", e.key),
                );
            }
        }
    }
}

fn as_text<'a>(item: &'a Item, key: &str, sink: &mut Sink<'_>) -> Option<&'a str> {
    match &item.node {
        Node::Str(s) => Some(s.as_str()),
        other => {
            sink.at(
                item.span,
                key,
                format!("expected a string, found {}", other.type_name()),
            );
            None
        }
    }
}

fn as_slug<'a>(item: &'a Item, key: &str, sink: &mut Sink<'_>) -> Option<&'a str> {
    let s = as_text(item, key, sink)?;
    if is_slug(s) {
        Some(s)
    } else {
        sink.at(item.span, key, format!("'{s}' is not [a-z0-9-]+"));
        None
    }
}

fn as_number(item: &Item, key: &str, sink: &mut Sink<'_>) -> Option<f64> {
    match &item.node {
        Node::Int(n) => Some(*n as f64),
        Node::Float(x) if x.is_finite() => Some(*x),
        Node::Float(_) => {
            sink.at(item.span, key, "number is not finite");
            None
        }
        other => {
            sink.at(
                item.span,
                key,
                format!("expected a number, found {}", other.type_name()),
            );
            None
        }
    }
}

/// Three numbers.
fn triple<'a>(item: &'a Item, key: &str, sink: &mut Sink<'_>) -> Option<[(&'a Item, f64); 3]> {
    let Node::Array(a) = &item.node else {
        sink.at(
            item.span,
            key,
            format!(
                "expected an array of three numbers, found {}",
                item.node.type_name()
            ),
        );
        return None;
    };
    if a.len() != 3 {
        sink.at(
            item.span,
            key,
            format!("expected three values, found {}", a.len()),
        );
        return None;
    }
    let mut out = Vec::with_capacity(3);
    for (k, it) in a.iter().enumerate() {
        out.push((it, as_number(it, &format!("{key}[{k}]"), sink)?));
    }
    Some([out[0], out[1], out[2]])
}

const AXES: [&str; 3] = ["y", "cb", "cr"];

fn entry(item: &Item, path: &str, sink: &mut Sink<'_>) -> Option<PaletteEntry> {
    let mut t = Table::new(item, path, sink)?;
    let label = t
        .require("label", sink)
        .and_then(|v| as_text(v, &t.key_path("label"), sink))
        .map(str::to_owned);
    let group_key = t.key_path("group");
    let group = match t.get("group") {
        None => Some(String::new()),
        Some(v) => as_text(v, &group_key, sink).and_then(|s| {
            if s.is_empty() || is_slug(s) {
                Some(s.to_owned())
            } else {
                sink.at(v.span, &group_key, format!("'{s}' is not [a-z0-9-]+"));
                None
            }
        }),
    };
    let centre_key = t.key_path("centre");
    let centre = t
        .require("centre", sink)
        .and_then(|v| triple(v, &centre_key, sink))
        .and_then(|c| {
            let mut out = [0u16; 3];
            for k in 0..3 {
                let (it, v) = c[k];
                if v.fract() != 0.0 || v < 0.0 || v > f64::from(MAX_CODE) {
                    sink.at(
                        it.span,
                        &format!("{centre_key}[{k}]"),
                        format!("{}: code must be an integer 0..=1023", AXES[k]),
                    );
                    return None;
                }
                out[k] = v as u16;
            }
            Some(out)
        });
    let inner_key = t.key_path("inner");
    let inner = t
        .require("inner", sink)
        .and_then(|v| triple(v, &inner_key, sink))
        .and_then(|a| {
            let mut out = [0f32; 3];
            for k in 0..3 {
                let (it, v) = a[k];
                let x = v as f32;
                if !(x.is_finite() && x > 0.0) {
                    sink.at(
                        it.span,
                        &format!("{inner_key}[{k}]"),
                        format!("{}: must be finite and > 0", AXES[k]),
                    );
                    return None;
                }
                out[k] = x;
            }
            Some(out)
        });
    let outer_key = t.key_path("outer");
    let outer_items = t
        .require("outer", sink)
        .and_then(|v| triple(v, &outer_key, sink));
    t.finish(sink);
    let (label, group, centre, inner, outer_items) =
        (label?, group?, centre?, inner?, outer_items?);
    let mut outer = [0f32; 3];
    for k in 0..3 {
        let (it, v) = outer_items[k];
        let x = v as f32;
        if !(x.is_finite() && x >= inner[k]) {
            sink.at(
                it.span,
                &format!("{outer_key}[{k}]"),
                format!("{}: must be finite and >= inner ({})", AXES[k], inner[k]),
            );
            return None;
        }
        outer[k] = x;
    }
    Some(PaletteEntry {
        label,
        group,
        centre: YCbCr10 {
            y: centre[0],
            cb: centre[1],
            cr: centre[2],
        },
        inner,
        outer,
    })
}

fn entries(
    top: &mut Table<'_>,
    list: &str,
    required: bool,
    sink: &mut Sink<'_>,
) -> Option<Vec<PaletteEntry>> {
    let item = if required {
        top.require(list, sink)?
    } else {
        match top.get(list) {
            Some(i) => i,
            None => return Some(Vec::new()),
        }
    };
    let Node::Array(a) = &item.node else {
        sink.at(
            item.span,
            list,
            format!(
                "expected an array of tables ([[{list}]]), found {}",
                item.node.type_name()
            ),
        );
        return None;
    };
    if a.len() > MAX_ENTRIES {
        sink.at(
            item.span,
            list,
            format!("{} entries; the limit is {MAX_ENTRIES}", a.len()),
        );
        return None;
    }
    let mut out = Vec::with_capacity(a.len());
    let mut ok = true;
    for (i, it) in a.iter().enumerate() {
        match entry(it, &format!("{list}[{i}]"), sink) {
            Some(e) => out.push(e),
            None => ok = false,
        }
    }
    if required && ok && out.is_empty() {
        sink.at(item.span, list, "at least one include entry is needed");
        return None;
    }
    ok.then_some(out)
}

/// Parses a preset from TOML text. `origin` names the file in errors.
pub fn parse(origin: &str, text: &str) -> Result<KeyerPreset, PresetErrors> {
    let mut sink = Sink {
        origin,
        text,
        errors: Vec::new(),
    };
    let result = parse_inner(&mut sink);
    match result {
        Some(p) if sink.errors.is_empty() => Ok(p),
        _ => {
            if sink.errors.is_empty() {
                sink.at(Span { start: 0 }, "file", "the file could not be loaded");
            }
            let mut errors = sink.errors;
            errors.sort_by_key(|e| (e.line, e.col));
            Err(PresetErrors { errors })
        }
    }
}

fn parse_inner(sink: &mut Sink<'_>) -> Option<KeyerPreset> {
    let text = sink.text;
    if text.len() > MAX_FILE_BYTES {
        sink.at(
            Span { start: 0 },
            "file",
            format!(
                "file is {} bytes; the limit is {MAX_FILE_BYTES}",
                text.len()
            ),
        );
        return None;
    }
    let root = match DeTable::parse(text) {
        Ok(table) => Item {
            span: to_span(table.span()),
            node: convert_table(table.get_ref()),
        },
        Err(e) => {
            sink.at(
                Span {
                    start: e.span().map_or(0, |s| s.start),
                },
                "toml",
                format!("TOML syntax: {}", e.message()),
            );
            return None;
        }
    };
    let mut top = Table::new(&root, "", sink)?;
    let v = top.require("schema_version", sink)?;
    let version = match &v.node {
        Node::Int(n @ (1 | 2)) => *n,
        Node::Int(n) => {
            sink.at(
                v.span,
                "schema_version",
                format!("unsupported schema_version {n} (this build reads 1 and 2)"),
            );
            return None;
        }
        other => {
            sink.at(
                v.span,
                "schema_version",
                format!("expected an integer, found {}", other.type_name()),
            );
            return None;
        }
    };
    let name = top
        .require("name", sink)
        .and_then(|v| as_text(v, "name", sink))
        .map(str::to_owned);
    let revision = top.require("revision", sink).and_then(|v| match &v.node {
        Node::Int(n) if *n >= 0 => Some(*n as u64),
        Node::Int(_) => {
            sink.at(v.span, "revision", "revision must be >= 0");
            None
        }
        other => {
            sink.at(
                v.span,
                "revision",
                format!("expected an integer, found {}", other.type_name()),
            );
            None
        }
    });
    let camera = top
        .require("camera", sink)
        .and_then(|v| as_slug(v, "camera", sink))
        .map(str::to_owned);
    let lighting = top
        .require("lighting", sink)
        .and_then(|v| as_slug(v, "lighting", sink))
        .map(str::to_owned);
    let include = entries(&mut top, "include", true, sink);
    let exclude = entries(&mut top, "exclude", false, sink);
    let blend_item = top.get("blend");
    let difference = if version == 2 {
        Some(difference(top.require("difference", sink)?, sink)?)
    } else {
        None // In schema 1, finish reports a difference table as unknown.
    };
    top.finish(sink);
    let mut preset = KeyerPreset {
        name: name?,
        revision: revision?,
        camera: camera?,
        lighting: lighting?,
        include: include?,
        exclude: exclude?,
        blend: Vec::new(),
        difference,
    };
    if let Some(item) = blend_item {
        preset.blend = blends(item, &preset, sink)?;
    }
    Some(preset)
}

fn difference(item: &Item, sink: &mut Sink<'_>) -> Option<crate::plate::DifferenceParams> {
    use crate::plate::{Combine, DifferenceParams};
    let mut table = Table::new(item, "difference", sink)?;
    let mode =
        table
            .require("mode", sink)
            .and_then(|v| match as_text(v, "difference.mode", sink)? {
                "min" => Some(Combine::Min),
                "difference" => Some(Combine::Difference),
                _ => {
                    sink.at(v.span, "difference.mode", "expected min or difference");
                    None
                }
            });
    let mut values = [0.0f32; 3];
    for (i, key) in ["d_lo", "d_hi", "w_c"].iter().enumerate() {
        let path = format!("difference.{key}");
        let v = table.require(key, sink)?;
        values[i] = as_number(v, &path, sink)? as f32;
        if !values[i].is_finite() {
            sink.at(v.span, &path, "must be finite as f32");
            return None;
        }
    }
    table.finish(sink);
    let p = DifferenceParams {
        mode: mode?,
        d_lo: values[0],
        d_hi: values[1],
        w_c: values[2],
    };
    if let Err(e) = p.check() {
        let message = e.to_string();
        let key = message.split(':').next().unwrap_or("parameters");
        sink.at(item.span, &format!("difference.{key}"), message);
        return None;
    }
    Some(p)
}

/// `blend = [["a", "b"], ...]`: every item two strings naming include
/// groups; the implied pair count within the limit.
fn blends(item: &Item, preset: &KeyerPreset, sink: &mut Sink<'_>) -> Option<Vec<(String, String)>> {
    let Node::Array(a) = &item.node else {
        sink.at(
            item.span,
            "blend",
            format!(
                "expected an array of two-string arrays, found {}",
                item.node.type_name()
            ),
        );
        return None;
    };
    let mut out = Vec::with_capacity(a.len());
    let mut ok = true;
    for (i, it) in a.iter().enumerate() {
        let key = format!("blend[{i}]");
        let Node::Array(pair) = &it.node else {
            sink.at(
                it.span,
                &key,
                format!(
                    "expected [\"group\", \"group\"], found {}",
                    it.node.type_name()
                ),
            );
            ok = false;
            continue;
        };
        if pair.len() != 2 {
            sink.at(
                it.span,
                &key,
                format!("expected two groups, found {}", pair.len()),
            );
            ok = false;
            continue;
        }
        let mut names = Vec::with_capacity(2);
        for (k, g) in pair.iter().enumerate() {
            let gkey = format!("{key}[{k}]");
            let Some(s) = as_text(g, &gkey, sink) else {
                ok = false;
                continue;
            };
            if !preset.include.iter().any(|e| e.group == s) {
                sink.at(g.span, &gkey, format!("no include entry has group '{s}'"));
                ok = false;
                continue;
            }
            names.push(s.to_owned());
        }
        if names.len() == 2 {
            out.push((names[0].clone(), names[1].clone()));
        }
    }
    if !ok {
        return None;
    }
    let with = KeyerPreset {
        blend: out.clone(),
        ..preset.clone()
    };
    let count = blend_pairs(&with).len();
    if count > MAX_BLEND_PAIRS {
        sink.at(
            item.span,
            "blend",
            format!("{count} entry pairs implied; the limit is {MAX_BLEND_PAIRS}"),
        );
        return None;
    }
    Some(out)
}

/// Reads and parses a preset file.
pub fn load_file(path: &Path) -> Result<KeyerPreset, PresetErrors> {
    let origin = path.to_string_lossy().into_owned();
    let text = std::fs::read_to_string(path).map_err(|e| PresetErrors {
        errors: vec![PresetError {
            origin: origin.clone(),
            line: 1,
            col: 1,
            key: "file".into(),
            message: e.to_string(),
        }],
    })?;
    parse(&origin, &text)
}

// ---- the writer -----------------------------------------------------------

/// Header comment of every file the writer emits.
pub const HEADER: &str = "\
# noTele keyer preset (docs/SPEC.md §10.2, schema_version 1).
# Colours are 10-bit Y'CbCr code values; inner and outer are ellipsoid
# semi-axes in codes. Exclude wins over include. Written by notele-tools;
# comments are not preserved by a rewrite.
";

/// A finite `f32` as TOML text that parses back to the same `f32`.
pub fn float_text(x: f32) -> String {
    let mut s = format!("{x:?}");
    if !s.contains('.') && !s.contains('e') && !s.contains("inf") && !s.contains("NaN") {
        s.push_str(".0");
    }
    s
}

pub(crate) fn toml_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04X}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn write_entry(out: &mut String, list: &str, e: &PaletteEntry) {
    out.push_str(&format!("\n[[{list}]]\n"));
    out.push_str(&format!("label = {}\n", toml_string(&e.label)));
    if !e.group.is_empty() {
        out.push_str(&format!("group = {}\n", toml_string(&e.group)));
    }
    out.push_str(&format!(
        "centre = [{}, {}, {}]\n",
        e.centre.y, e.centre.cb, e.centre.cr
    ));
    out.push_str(&format!(
        "inner = [{}, {}, {}]\n",
        float_text(e.inner[0]),
        float_text(e.inner[1]),
        float_text(e.inner[2])
    ));
    out.push_str(&format!(
        "outer = [{}, {}, {}]\n",
        float_text(e.outer[0]),
        float_text(e.outer[1]),
        float_text(e.outer[2])
    ));
}

/// The preset as TOML text (the file format above with [`HEADER`]).
pub fn to_toml(p: &KeyerPreset) -> String {
    let version = if p.difference.is_some() { 2 } else { 1 };
    let mut out = if version == 1 {
        String::from(HEADER)
    } else {
        HEADER.replace("schema_version 1", "schema_version 2")
    };
    out.push_str(&format!("schema_version = {version}\n"));
    out.push_str(&format!("name = {}\n", toml_string(&p.name)));
    out.push_str(&format!("revision = {}\n", p.revision));
    out.push_str(&format!("camera = {}\n", toml_string(&p.camera)));
    out.push_str(&format!("lighting = {}\n", toml_string(&p.lighting)));
    if !p.blend.is_empty() {
        let items: Vec<String> = p
            .blend
            .iter()
            .map(|(a, b)| format!("[{}, {}]", toml_string(a), toml_string(b)))
            .collect();
        out.push_str(&format!("blend = [{}]\n", items.join(", ")));
    }
    for e in &p.include {
        write_entry(&mut out, "include", e);
    }
    for e in &p.exclude {
        write_entry(&mut out, "exclude", e);
    }
    if let Some(d) = &p.difference {
        let mode = match d.mode {
            crate::plate::Combine::Min => "min",
            crate::plate::Combine::Difference => "difference",
        };
        out.push_str(&format!(
            "\n[difference]\nmode = {mode:?}\nd_lo = {:?}\nd_hi = {:?}\nw_c = {:?}\n",
            d.d_lo, d.d_hi, d.w_c
        ));
    }
    out
}

/// Why a preset could not be written.
#[derive(Clone, Debug, PartialEq)]
pub enum WriteError {
    /// The preset fails [`KeyerPreset::check`].
    Invalid(PaletteError),
    Io(String),
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Invalid(e) => write!(f, "invalid preset: {e}"),
            WriteError::Io(e) => f.write_str(e),
        }
    }
}

impl std::error::Error for WriteError {}

/// Writes `p` to `path` atomically: the text goes to a temporary file in the
/// same directory, which is then renamed over `path`.
pub fn write_atomic(path: &Path, p: &KeyerPreset) -> Result<(), WriteError> {
    p.check().map_err(WriteError::Invalid)?;
    let text = to_toml(p);
    let dir = path
        .parent()
        .filter(|d| !d.as_os_str().is_empty())
        .map_or_else(|| Path::new(".").to_path_buf(), Path::to_path_buf);
    std::fs::create_dir_all(&dir).map_err(|e| WriteError::Io(format!("{}: {e}", dir.display())))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "preset.toml".into());
    let tmp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let io = |e: std::io::Error, p: &Path| WriteError::Io(format!("{}: {e}", p.display()));
    {
        let mut f = std::fs::File::create(&tmp).map_err(|e| io(e, &tmp))?;
        f.write_all(text.as_bytes()).map_err(|e| io(e, &tmp))?;
        f.sync_all().map_err(|e| io(e, &tmp))?;
    }
    std::fs::rename(&tmp, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        io(e, path)
    })
}

#[cfg(test)]
mod difference_tests;

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use notele_core::conformance::SplitMix64;

    pub(crate) fn sample() -> KeyerPreset {
        KeyerPreset {
            name: "syn-p1".into(),
            revision: 3,
            camera: "synth".into(),
            lighting: "day".into(),
            include: vec![
                PaletteEntry {
                    label: "turf lit".into(),
                    group: String::new(),
                    centre: YCbCr10 {
                        y: 400,
                        cb: 470,
                        cr: 480,
                    },
                    inner: [20.5, 6.0, 4.0],
                    outer: [44.5, 30.0, 28.0],
                },
                PaletteEntry {
                    label: "paint \"white\"".into(),
                    group: String::new(),
                    centre: YCbCr10 {
                        y: 900,
                        cb: 512,
                        cr: 512,
                    },
                    inner: [30.0, 4.0, 4.0],
                    outer: [54.0, 28.0, 28.0],
                },
            ],
            exclude: vec![PaletteEntry {
                label: "jersey".into(),
                group: String::new(),
                centre: YCbCr10 {
                    y: 300,
                    cb: 700,
                    cr: 400,
                },
                inner: [20.0, 20.0, 20.0],
                outer: [44.0, 44.0, 44.0],
            }],
            blend: Vec::new(),
            difference: None,
        }
    }

    #[test]
    fn groups_and_blends_round_trip_and_are_validated() {
        let mut p = sample();
        p.include[0].group = "turf".into();
        p.include[1].group = "paint".into();
        p.blend = vec![
            ("turf".into(), "paint".into()),
            ("turf".into(), "turf".into()),
        ];
        let text = to_toml(&p);
        assert!(
            text.contains("blend = [[\"turf\", \"paint\"], [\"turf\", \"turf\"]]\n"),
            "{text}"
        );
        assert!(text.contains("group = \"turf\"\n"));
        assert_eq!(parse("t", &text).unwrap(), p);
        // A blend naming an unknown group, and a bad group slug, are located.
        let bad = text.replace("[\"turf\", \"turf\"]", "[\"turf\", \"logo\"]");
        let e = parse("p.toml", &bad).unwrap_err();
        assert_eq!(e.errors.len(), 1, "{e}");
        assert_eq!(e.errors[0].key, "blend[1][1]");
        assert!(
            e.errors[0]
                .message
                .contains("no include entry has group 'logo'"),
            "{e}"
        );
        assert_eq!(e.errors[0].line, 10);
        let bad = text.replace("group = \"paint\"", "group = \"Paint\"");
        let e = parse("p.toml", &bad).unwrap_err();
        assert!(
            e.to_string()
                .contains("include[1].group: 'Paint' is not [a-z0-9-]+"),
            "{e}"
        );
        let bad = text.replace(
            "blend = [[\"turf\", \"paint\"], [\"turf\", \"turf\"]]",
            "blend = [[\"turf\"]]",
        );
        let e = parse("p.toml", &bad).unwrap_err();
        assert!(
            e.to_string()
                .contains("blend[0]: expected two groups, found 1"),
            "{e}"
        );
        let bad = text.replace(
            "blend = [[\"turf\", \"paint\"], [\"turf\", \"turf\"]]",
            "blend = 3",
        );
        let e = parse("p.toml", &bad).unwrap_err();
        assert!(e.to_string().contains("blend: expected an array"), "{e}");
    }

    #[test]
    fn round_trip_is_exact() {
        let p = sample();
        let text = to_toml(&p);
        assert!(text.starts_with(HEADER));
        assert!(text.contains("label = \"paint \\\"white\\\"\""));
        let back = parse("t.toml", &text).unwrap();
        assert_eq!(back, p);
        // Random finite f32 semi-axes parse back bit for bit.
        let mut rng = SplitMix64::new(4);
        let mut q = sample();
        q.exclude.clear();
        for _ in 0..2000 {
            let e = &mut q.include[0];
            for k in 0..3 {
                let a = rng.log_range(1e-3, 1e4) as f32;
                let b = a + rng.log_range(1e-3, 1e4) as f32;
                e.inner[k] = a;
                e.outer[k] = b;
            }
            let back = parse("t", &to_toml(&q)).unwrap();
            assert_eq!(back.include[0].inner, q.include[0].inner);
            assert_eq!(back.include[0].outer, q.include[0].outer);
        }
        assert_eq!(float_text(24.0), "24.0");
        assert_eq!(float_text(1e20), "1e20");
        assert_eq!(float_text(0.5), "0.5");
    }

    #[test]
    fn located_errors() {
        let text = "\
schema_version = 1
name = \"x\"
revision = 1
camera = \"synth\"
lighting = \"Day\"
bogus = 2

[[include]]
label = \"a\"
centre = [100, 512, 1024]
inner = [4.0, 4.0, 0.0]
outer = [3.0, 8.0, 8.0]
extra = 1
";
        let e = parse("p.toml", text).unwrap_err();
        let lines: Vec<String> = e.errors.iter().map(ToString::to_string).collect();
        let text_all = lines.join("\n");
        assert!(
            text_all.contains("p.toml:5:12: lighting: 'Day' is not [a-z0-9-]+"),
            "{text_all}"
        );
        assert!(
            text_all.contains("p.toml:6:1: bogus: unknown key 'bogus'"),
            "{text_all}"
        );
        assert!(
            text_all.contains(
                "p.toml:10:21: include[0].centre[2]: cr: code must be an integer 0..=1023"
            ),
            "{text_all}"
        );
        assert!(
            text_all.contains("p.toml:11:20: include[0].inner[2]: cr: must be finite and > 0"),
            "{text_all}"
        );
        assert!(
            text_all.contains("p.toml:13:1: include[0].extra: unknown key 'extra'"),
            "{text_all}"
        );
        // Outer below inner, on its own axis, once the rest is valid.
        let text = "\
schema_version = 1
name = \"x\"
revision = 1
camera = \"synth\"
lighting = \"day\"

[[include]]
label = \"a\"
centre = [100, 512, 512]
inner = [4.0, 4.0, 4.0]
outer = [3.0, 8.0, 8.0]
";
        let e = parse("p.toml", text).unwrap_err();
        assert_eq!(e.errors.len(), 1);
        assert_eq!(
            e.errors[0].to_string(),
            "p.toml:11:10: include[0].outer[0]: y: must be finite and >= inner (4)"
        );
        // Missing include, wrong schema, syntax error.
        let e = parse("q", "schema_version = 3\n").unwrap_err();
        assert!(e.errors[0].message.contains("unsupported schema_version 3"));
        let e = parse(
            "q",
            "schema_version = 1\nname = \"x\"\nrevision = 1\ncamera = \"c\"\nlighting = \"day\"\n",
        )
        .unwrap_err();
        assert!(e.to_string().contains("missing key 'include'"), "{e}");
        let e = parse("q", "schema_version = 1\nname = \n").unwrap_err();
        assert_eq!(e.errors[0].key, "toml");
        assert_eq!(e.errors[0].line, 2);
        let e = parse(
            "q",
            "schema_version = 1\nname = \"x\"\nrevision = 1\ncamera = \"c\"\nlighting = \"day\"\ninclude = []\n",
        )
        .unwrap_err();
        assert!(e.to_string().contains("at least one include entry"), "{e}");
        let e = parse(
            "q",
            "schema_version = 1\nname = \"x\"\nrevision = -1\ncamera = \"c\"\nlighting = \"day\"\n[[include]]\nlabel=\"a\"\ncentre=[1,2,3]\ninner=[1,1,1]\nouter=[1,1,1]\n",
        )
        .unwrap_err();
        assert!(e.to_string().contains("revision must be >= 0"), "{e}");
        assert_eq!(line_col("ab\ncd", 3), (2, 1));
    }

    #[test]
    fn atomic_write_and_load() {
        let dir = std::env::temp_dir().join(format!("notele-matte-preset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = dir.join("sub").join("p.toml");
        let p = sample();
        write_atomic(&path, &p).unwrap();
        assert_eq!(load_file(&path).unwrap(), p);
        // No temp file left behind.
        let names: Vec<String> = std::fs::read_dir(dir.join("sub"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["p.toml".to_owned()]);
        // An invalid preset is refused before anything is written.
        let mut bad = p.clone();
        bad.include[0].outer[0] = 1.0;
        let path2 = dir.join("bad.toml");
        assert!(matches!(
            write_atomic(&path2, &bad),
            Err(WriteError::Invalid(_))
        ));
        assert!(!path2.exists());
        let e = load_file(&dir.join("missing.toml")).unwrap_err();
        assert_eq!((e.errors[0].line, e.errors[0].col), (1, 1));
        assert!(e.errors[0].origin.ends_with("missing.toml"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// D-027 item 2, reported not gated: the committed SYN-P1 preset's LUT
    /// against the exact score over `n` random colours inside its outer
    /// ellipsoids. Skipped (with a message) when the file does not exist.
    fn committed_lut_error(n: usize) {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/keyer/syn-p1.toml");
        let Ok(p) = load_file(&path) else {
            eprintln!(
                "committed preset {} not present; nothing measured",
                path.display()
            );
            return;
        };
        p.check().unwrap();
        let lut = crate::lut::Lut::bake(&p);
        let (max, mean, got) = crate::lut::tests::approximation_error(&lut, &p, 1, n);
        eprintln!(
            "lut approximation (committed syn-p1 preset, {} include, {} exclude, {} blend pairs): n={got} max {max:.4e} mean {mean:.4e}",
            p.include.len(),
            p.exclude.len(),
            crate::palette::blend_pairs(&p).len()
        );
        assert_eq!(got, n);
        assert!(max.is_finite());
    }

    /// The reported measurement (docs/STATUS.md): 1e6 colours. Baking the
    /// committed preset's hundreds of blend pairs on the CPU takes about a
    /// minute in a debug build, so this runs on demand:
    /// `cargo test -p notele-matte --release -- --ignored committed_preset_lut_error --nocapture`.
    /// The default test suite measures the synthetic preset instead
    /// (`lut_approximation_error_is_small_on_a_synthetic_preset`).
    #[test]
    #[ignore = "CPU bake of the committed preset plus 1e6 exact scores: run in release on demand"]
    fn committed_preset_lut_error() {
        committed_lut_error(1_000_000);
    }
}
