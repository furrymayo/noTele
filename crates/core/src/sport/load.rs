//! The loader: TOML text to a validated [`SportDefinition`]
//! (docs/SPEC.md §9.3 "file layout"). Every independent problem is
//! collected as a located error; nothing is accepted with errors present.

use std::collections::HashSet;

use super::def::{
    ActionDef, AnchorComp, ArcComp, Comp, ConstDef, DerivedDef, FamilyDef, FamilyShape,
    GraphicTemplate, PointComp, StateDecl, StripeTemplate, TemplateShape, VarDecl,
};
use super::error::{LoadErrors, Sink, Span};
use super::expr::check::{self, CheckFail, EnumDecl, NameKind, Names, Scope};
use super::expr::eval::{Env, eval};
use super::expr::{Ast, Node, Slot, Ty, parser};
use super::reader::{
    self, TableReader, as_array, as_bool, as_choice, as_ident, as_int, as_number, as_str, as_text,
    indexed, join,
};
use super::tree::{self, Entry, Item, Node as TNode};
use super::{Basis, Citation, FamilyInfo, SCHEMA_VERSION, Source, SportDefinition, layout};
use crate::field::{FieldExtent, MarkingClass};
use crate::scene::{GraphicId, Plane};

/// Largest sport file, bytes.
pub(crate) const MAX_FILE_BYTES: usize = 1024 * 1024;
const FORMAT: &str = "notele-sport";
pub(crate) const MAX_FAMILY_COUNT: i64 = 1000;
pub(crate) const MAX_MARKINGS: usize = 10_000;
pub(crate) const MAX_POLYGON_VERTICES: usize = 64;
pub(crate) const MAX_FADE_FRAMES: i64 = 600;

pub(crate) fn load(origin: &str, text: &str) -> Result<SportDefinition, LoadErrors> {
    let mut sink = Sink::new(origin, text);
    let def = load_inner(&mut sink);
    match def {
        Some(d) if sink.is_clean() => Ok(d),
        _ => {
            if sink.is_clean() {
                sink.at(0, "file", "the file could not be loaded");
            }
            sink.finish(()).map(|()| unreachable_definition())
        }
    }
}

/// `Sink::finish` with errors present always returns `Err`; this keeps the
/// type checker happy without an `unwrap`.
fn unreachable_definition() -> SportDefinition {
    SportDefinition::empty()
}

/// What an expression must be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Want {
    Any,
    Exactly(Ty),
}

/// The expression text of a TOML value: a string as written, a number or
/// boolean as a literal.
struct Raw {
    src: String,
    key: String,
    span: Span,
    simple: bool,
}

impl Raw {
    fn file_offset(&self, o: usize) -> usize {
        if self.simple {
            self.span.start + 1 + o.min(self.src.len())
        } else {
            self.span.start
        }
    }
}

struct Loader<'s, 't> {
    sink: &'s mut Sink<'t>,
    names: Names,
    consts: Vec<f64>,
    sources: Vec<Source>,
}

/// Reads an expression's text. Numbers and booleans are accepted as
/// literals; anything else is an error.
fn read_raw(sink: &mut Sink<'_>, item: &Item, key: &str) -> Option<Raw> {
    let (src, simple) = match &item.node {
        TNode::Str(s) => {
            let text = &sink.text()[item.span.start..item.span.end];
            let simple = is_simple_string(text);
            (s.clone(), simple)
        }
        TNode::Int(n) => (format!("{n}"), false),
        TNode::Float(x) => {
            if !x.is_finite() {
                sink.span(item.span, key, "number is not finite");
                return None;
            }
            (format!("{x:?}"), false)
        }
        TNode::Bool(b) => (format!("{b}"), false),
        other => {
            sink.span(
                item.span,
                key,
                format!(
                    "expected an expression (a string), found {}",
                    other.type_name()
                ),
            );
            return None;
        }
    };
    Some(Raw {
        src,
        key: key.to_owned(),
        span: item.span,
        simple,
    })
}

fn parse_raw(sink: &mut Sink<'_>, raw: &Raw) -> Option<Ast> {
    match parser::parse(&raw.src) {
        Ok(ast) => Some(ast),
        Err(e) => {
            sink.at(raw.file_offset(e.offset), &raw.key, e.message);
            None
        }
    }
}

fn check_raw(
    sink: &mut Sink<'_>,
    ast: &Ast,
    raw: &Raw,
    scope: &Scope<'_>,
    want: Want,
) -> Option<Comp> {
    let c = match check::check(ast, scope, &raw.src) {
        Ok(c) => c,
        Err(CheckFail::At(off, msg)) => {
            sink.at(raw.file_offset(off), &raw.key, msg);
            return None;
        }
        Err(CheckFail::Poisoned) => return None,
    };
    let ok = match want {
        Want::Any => true,
        Want::Exactly(t) => c.ty == t,
    };
    if !ok {
        let found = scope.names.describe_ty(c.ty);
        let msg = match want {
            Want::Exactly(Ty::Length) if c.ty == Ty::Number => {
                "expected a length, found a number: a length needs a unit (for example 4 in)"
                    .to_owned()
            }
            Want::Exactly(t) => format!("expected {}, found {found}", scope.names.describe_ty(t)),
            Want::Any => String::new(),
        };
        sink.at(raw.file_offset(0), &raw.key, msg);
        return None;
    }
    Some(Comp::from_compiled(
        c, &raw.key, &raw.src, raw.span, raw.simple,
    ))
}

/// Reads, parses and checks an expression in one step.
fn expr_in(
    sink: &mut Sink<'_>,
    item: &Item,
    key: &str,
    scope: &Scope<'_>,
    want: Want,
) -> Option<Comp> {
    let raw = read_raw(sink, item, key)?;
    let ast = parse_raw(sink, &raw)?;
    check_raw(sink, &ast, &raw, scope, want)
}

impl Loader<'_, '_> {
    /// Reads, parses and checks an expression in one step.
    fn expr(&mut self, item: &Item, key: &str, scope: &Scope<'_>, want: Want) -> Option<Comp> {
        expr_in(self.sink, item, key, scope, want)
    }

    /// Evaluates a constant expression now (constants, state bounds, extent).
    fn eval_const(&mut self, comp: &Comp) -> Option<f64> {
        let env = Env {
            consts: &self.consts,
            ..Env::EMPTY
        };
        match eval(&comp.node, &env, &comp.key) {
            Ok(v) => Some(v),
            Err(e) => {
                report_eval_error(self.sink, comp, &e, "");
                None
            }
        }
    }

    fn const_expr(&mut self, item: &Item, key: &str, want: Want) -> Option<(Comp, f64)> {
        let scope = Scope::constants(&self.names);
        let comp = expr_in(self.sink, item, key, &scope, want)?;
        let v = self.eval_const(&comp)?;
        Some((comp, v))
    }

    fn declare(&mut self, name: &str, kind: NameKind, span: Span, key: &str) -> bool {
        match self.names.declare(name, kind) {
            Ok(()) => true,
            Err(msg) => {
                self.sink.span(span, key, msg);
                false
            }
        }
    }

    // ----- sections -------------------------------------------------------

    fn sources(&mut self, item: Option<&Item>) -> Vec<Source> {
        let mut out = Vec::new();
        let Some(item) = item else { return out };
        let Some(arr) = as_array(item, "source", self.sink) else {
            return out;
        };
        for (i, it) in arr.iter().enumerate() {
            let path = indexed("source", i);
            let Some(mut t) = TableReader::new(it, &path, self.sink) else {
                continue;
            };
            let id = t
                .require("id", self.sink)
                .and_then(|v| as_text(v, &t.key_path("id"), self.sink))
                .map(str::to_owned);
            let edition = t
                .require("edition", self.sink)
                .and_then(|v| as_text(v, &t.key_path("edition"), self.sink))
                .map(str::to_owned);
            let url = t
                .get("url")
                .and_then(|v| as_text(v, &t.key_path("url"), self.sink))
                .map(str::to_owned);
            t.finish(self.sink);
            if let (Some(id), Some(edition)) = (id, edition) {
                if out.iter().any(|s: &Source| s.id == id) {
                    self.sink
                        .span(it.span, &path, format!("source id '{id}' is already used"));
                    continue;
                }
                out.push(Source { id, edition, url });
            }
        }
        out
    }

    fn units(&mut self, item: Option<&Item>) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        let Some(item) = item else { return out };
        let Some(mut t) = TableReader::new(item, "units", self.sink) else {
            return out;
        };
        for e in t.all() {
            let key = join("units", &e.key);
            if !reader::is_ident(&e.key) {
                self.sink.span(
                    e.key_span,
                    &key,
                    format!("'{}' is not an identifier", e.key),
                );
                continue;
            }
            let Some(v) = as_number(&e.value, &key, self.sink) else {
                continue;
            };
            if v <= 0.0 {
                self.sink
                    .span(e.value.span, &key, "metres per unit must be > 0");
                continue;
            }
            if self.declare(&e.key, NameKind::Unit(v), e.key_span, &key) {
                out.push((e.key.clone(), v));
            }
        }
        out
    }

    fn enums(&mut self, item: Option<&Item>) -> Vec<EnumDecl> {
        let mut out: Vec<EnumDecl> = Vec::new();
        let Some(item) = item else { return out };
        let Some(mut t) = TableReader::new(item, "enums", self.sink) else {
            return out;
        };
        for e in t.all() {
            let key = join("enums", &e.key);
            if !reader::is_ident(&e.key) {
                self.sink.span(
                    e.key_span,
                    &key,
                    format!("'{}' is not an identifier", e.key),
                );
                continue;
            }
            let Some(arr) = as_array(&e.value, &key, self.sink) else {
                continue;
            };
            if arr.is_empty() {
                self.sink.span(
                    e.value.span,
                    &key,
                    "an enumeration needs at least one variant",
                );
                continue;
            }
            let mut variants = Vec::new();
            let mut ok = true;
            for (i, v) in arr.iter().enumerate() {
                let vkey = indexed(&key, i);
                match as_ident(v, &vkey, self.sink) {
                    Some(s) if variants.iter().any(|x: &String| x == s) => {
                        self.sink
                            .span(v.span, &vkey, format!("variant '{s}' is listed twice"));
                        ok = false;
                    }
                    Some(s) => variants.push(s.to_owned()),
                    None => ok = false,
                }
            }
            if !ok {
                continue;
            }
            let idx = out.len();
            if self.declare(&e.key, NameKind::EnumType(idx), e.key_span, &key) {
                out.push(EnumDecl {
                    name: e.key.clone(),
                    variants,
                });
            }
        }
        out
    }

    fn constants(&mut self, item: Option<&Item>) -> Vec<ConstDef> {
        struct Pending<'a> {
            entry: &'a Entry,
            key: String,
            raw: Option<Raw>,
            basis: Option<Basis>,
            cite: Option<Citation>,
            note: Option<String>,
            table_form: bool,
            ast: Option<Ast>,
            deps: Vec<usize>,
        }
        let Some(item) = item else { return Vec::new() };
        let Some(mut t) = TableReader::new(item, "constants", self.sink) else {
            return Vec::new();
        };
        let entries = t.all();
        // Pass 1: declare every name, read forms and citations.
        let mut pending: Vec<Pending<'_>> = Vec::new();
        for e in entries {
            let key = join("constants", &e.key);
            if !reader::is_ident(&e.key) {
                self.sink.span(
                    e.key_span,
                    &key,
                    format!("'{}' is not an identifier", e.key),
                );
                continue;
            }
            let idx = pending.len();
            let declared = self.declare(&e.key, NameKind::Const(idx), e.key_span, &key);
            let mut p = Pending {
                entry: e,
                key: key.clone(),
                raw: None,
                basis: None,
                cite: None,
                note: None,
                table_form: false,
                ast: None,
                deps: Vec::new(),
            };
            match &e.value.node {
                TNode::Table(_) => {
                    p.table_form = true;
                    let Some(mut ct) = TableReader::new(&e.value, &key, self.sink) else {
                        continue;
                    };
                    let value_key = ct.key_path("value");
                    p.raw = ct
                        .require("value", self.sink)
                        .and_then(|v| read_raw(self.sink, v, &value_key));
                    let basis_key = ct.key_path("basis");
                    let basis_item = ct.require("basis", self.sink);
                    let basis = basis_item.and_then(|b| {
                        as_choice(
                            b,
                            &basis_key,
                            &["documented", "inferred", "choice"],
                            self.sink,
                        )
                    });
                    let source = ct
                        .get("source")
                        .map(|s| (s, as_text(s, &ct.key_path("source"), self.sink)));
                    let rule = ct
                        .get("rule")
                        .and_then(|r| as_text(r, &ct.key_path("rule"), self.sink));
                    p.note = ct
                        .get("note")
                        .and_then(|n| as_text(n, &ct.key_path("note"), self.sink))
                        .map(str::to_owned);
                    ct.finish(self.sink);
                    if let (Some(basis), Some(bi)) = (basis, basis_item) {
                        p.basis = Some(match basis {
                            "documented" => Basis::Documented,
                            "inferred" => Basis::Inferred,
                            _ => Basis::Choice,
                        });
                        match basis {
                            "documented" | "inferred" => match (source, rule) {
                                (Some((_, Some(src))), Some(rule)) => {
                                    if self.sources.iter().any(|s| s.id == src) {
                                        p.cite = Some(Citation {
                                            source: src.to_owned(),
                                            rule: rule.to_owned(),
                                        });
                                    } else {
                                        let ids: Vec<&str> =
                                            self.sources.iter().map(|s| s.id.as_str()).collect();
                                        let span = source.map_or(bi.span, |(s, _)| s.span);
                                        self.sink.span(
                                            span,
                                            &join(&key, "source"),
                                            format!(
                                                "unknown source id '{src}'; declared: {}",
                                                if ids.is_empty() {
                                                    "none".to_owned()
                                                } else {
                                                    ids.join(", ")
                                                }
                                            ),
                                        );
                                    }
                                }
                                (Some((_, None)), _) => {}
                                _ => self.sink.span(
                                    bi.span,
                                    &basis_key,
                                    format!("basis \"{basis}\" needs a source and a rule"),
                                ),
                            },
                            _ => {
                                if p.note.is_none() {
                                    self.sink.span(
                                        bi.span,
                                        &basis_key,
                                        "basis \"choice\" needs a note saying why",
                                    );
                                }
                            }
                        }
                    }
                }
                _ => p.raw = read_raw(self.sink, &e.value, &key),
            }
            if let Some(raw) = &p.raw {
                p.ast = parse_raw(self.sink, raw);
            }
            if !declared {
                p.ast = None;
            }
            pending.push(p);
        }
        // Dependencies between constants, from the unresolved syntax trees.
        for p in &mut pending {
            if let Some(ast) = &p.ast {
                let mut used = Vec::new();
                ast.names(&mut used);
                for n in used {
                    if let Some(NameKind::Const(k)) = self.names.map.get(&n)
                        && !p.deps.contains(k)
                    {
                        p.deps.push(*k);
                    }
                }
            }
        }
        let literal: Vec<bool> = pending.iter().map(|p| p.deps.is_empty()).collect();
        for (p, lit) in pending.iter().zip(&literal) {
            if *lit && p.ast.is_some() {
                if !p.table_form {
                    self.sink.span(
                        p.entry.value.span,
                        &p.key,
                        "a literal constant needs the table form with a basis (documented, inferred or choice) and its citation",
                    );
                } else if p.basis.is_none() {
                    // Already reported as a missing or bad key.
                }
            }
        }
        let deps: Vec<Vec<usize>> = pending.iter().map(|p| p.deps.clone()).collect();
        let (order, cycles) = topo(&deps);
        for cycle in cycles {
            let first = cycle.iter().copied().min().unwrap_or(0);
            let start = cycle.iter().position(|&c| c == first).unwrap_or(0);
            let mut path: Vec<&str> = cycle[start..]
                .iter()
                .chain(&cycle[..start])
                .map(|&c| pending[c].entry.key.as_str())
                .collect();
            path.push(pending[first].entry.key.as_str());
            let p = &pending[first];
            self.sink.span(
                p.entry.key_span,
                &p.key,
                format!("constant cycle: {}", path.join(" -> ")),
            );
        }
        // Pass 2: check and evaluate in dependency order.
        self.names.const_ty = vec![None; pending.len()];
        self.consts = vec![0.0; pending.len()];
        let mut defs: Vec<Option<ConstDef>> = (0..pending.len()).map(|_| None).collect();
        for idx in order {
            let p = &pending[idx];
            let (Some(ast), Some(raw)) = (&p.ast, &p.raw) else {
                continue;
            };
            let scope = Scope::constants(&self.names);
            let Some(comp) = check_raw(self.sink, ast, raw, &scope, Want::Any) else {
                continue;
            };
            let Some(v) = self.eval_const(&comp) else {
                continue;
            };
            self.names.const_ty[idx] = Some(comp.ty);
            self.consts[idx] = v;
            defs[idx] = Some(ConstDef {
                name: p.entry.key.clone(),
                ty: comp.ty,
                value: v,
                basis: p.basis,
                cite: p.cite.clone(),
                note: p.note.clone(),
                literal: literal[idx],
            });
        }
        // Keep indices stable for `Slot::Const`: a failed constant stays as a
        // placeholder (the file is rejected anyway).
        defs.into_iter()
            .enumerate()
            .map(|(i, d)| {
                d.unwrap_or_else(|| ConstDef {
                    name: pending[i].entry.key.clone(),
                    ty: Ty::Number,
                    value: 0.0,
                    basis: None,
                    cite: None,
                    note: None,
                    literal: false,
                })
            })
            .collect()
    }

    fn length_const(&mut self, t: &mut TableReader<'_>, key: &str) -> Option<f64> {
        let path = t.key_path(key);
        let item = t.require(key, self.sink)?;
        self.const_expr(item, &path, Want::Exactly(Ty::Length))
            .map(|(_, v)| v)
    }

    fn frame(&mut self, item: Option<&Item>) -> Option<FieldExtent> {
        let item = item?;
        let mut t = TableReader::new(item, "frame", self.sink)?;
        let ext = t.require("extent", self.sink);
        t.finish(self.sink);
        let mut et = TableReader::new(ext?, "frame.extent", self.sink)?;
        let x_min = self.length_const(&mut et, "x_min");
        let x_max = self.length_const(&mut et, "x_max");
        let y_min = self.length_const(&mut et, "y_min");
        let y_max = self.length_const(&mut et, "y_max");
        let span = et.span();
        et.finish(self.sink);
        let (x_min, x_max, y_min, y_max) = (x_min?, x_max?, y_min?, y_max?);
        let mut ok = true;
        if x_min >= x_max {
            self.sink.span(
                span,
                "frame.extent",
                format!("x_min ({x_min} m) must be less than x_max ({x_max} m)"),
            );
            ok = false;
        }
        if y_min >= y_max {
            self.sink.span(
                span,
                "frame.extent",
                format!("y_min ({y_min} m) must be less than y_max ({y_max} m)"),
            );
            ok = false;
        }
        ok.then_some(FieldExtent {
            x_min_m: x_min,
            x_max_m: x_max,
            y_min_m: y_min,
            y_max_m: y_max,
        })
    }

    fn point(
        &mut self,
        t: &mut TableReader<'_>,
        key: &str,
        scope: &Scope<'_>,
    ) -> Option<PointComp> {
        let path = t.key_path(key);
        let item = t.require(key, self.sink)?;
        self.point_item(item, &path, scope)
    }

    fn point_item(&mut self, item: &Item, path: &str, scope: &Scope<'_>) -> Option<PointComp> {
        let mut pt = TableReader::new(item, path, self.sink)?;
        let x = pt
            .require("x", self.sink)
            .and_then(|v| self.expr(v, &join(path, "x"), scope, Want::Exactly(Ty::Length)));
        let y = pt
            .require("y", self.sink)
            .and_then(|v| self.expr(v, &join(path, "y"), scope, Want::Exactly(Ty::Length)));
        pt.finish(self.sink);
        Some(PointComp {
            x: x?,
            y: y?,
            key: path.to_owned(),
            span: item.span,
        })
    }

    fn vertices(&mut self, t: &mut TableReader<'_>, scope: &Scope<'_>) -> Option<Vec<PointComp>> {
        let path = t.key_path("vertices");
        let item = t.require("vertices", self.sink)?;
        let arr = as_array(item, &path, self.sink)?;
        if arr.len() < 3 || arr.len() > MAX_POLYGON_VERTICES {
            self.sink.span(
                item.span,
                &path,
                format!(
                    "a polygon needs 3 to {MAX_POLYGON_VERTICES} vertices, found {}",
                    arr.len()
                ),
            );
            return None;
        }
        let mut out = Vec::with_capacity(arr.len());
        let mut ok = true;
        for (i, v) in arr.iter().enumerate() {
            match self.point_item(v, &indexed(&path, i), scope) {
                Some(p) => out.push(p),
                None => ok = false,
            }
        }
        ok.then_some(out)
    }

    fn length_opt(
        &mut self,
        t: &mut TableReader<'_>,
        key: &str,
        scope: &Scope<'_>,
    ) -> Option<Comp> {
        let path = t.key_path(key);
        let item = t.require(key, self.sink)?;
        self.expr(item, &path, scope, Want::Exactly(Ty::Length))
    }

    /// The keys of `shape = "arc"`: `centre`, `radius`, `start`, `sweep`,
    /// `width`. Every key is read (so a stripe key on an arc is unknown),
    /// every error reported, and `None` returned when any is missing or bad.
    fn arc(&mut self, t: &mut TableReader<'_>, scope: &Scope<'_>) -> Option<ArcComp> {
        let centre = self.point(t, "centre", scope);
        let radius = self.length_opt(t, "radius", scope);
        let start = self.unit_number(t, "start", scope);
        let sweep = self.unit_number(t, "sweep", scope);
        let width = self.length_opt(t, "width", scope);
        Some(ArcComp {
            centre: centre?,
            radius: radius?,
            start: start?,
            sweep: sweep?,
            width: width?,
        })
    }

    fn families(&mut self, item: Option<&Item>) -> Vec<FamilyDef> {
        let mut out: Vec<FamilyDef> = Vec::new();
        let Some(item) = item else { return out };
        let Some(arr) = as_array(item, "family", self.sink) else {
            return out;
        };
        for (i, it) in arr.iter().enumerate() {
            let path = indexed("family", i);
            let Some(mut t) = TableReader::new(it, &path, self.sink) else {
                continue;
            };
            let id_item = t.require("id", self.sink);
            let id = id_item
                .and_then(|v| as_ident(v, &t.key_path("id"), self.sink))
                .map(str::to_owned);
            let label = t
                .require("label", self.sink)
                .and_then(|v| as_text(v, &t.key_path("label"), self.sink))
                .map(str::to_owned);
            let class = t
                .require("class", self.sink)
                .and_then(|v| {
                    as_choice(
                        v,
                        &t.key_path("class"),
                        &["line", "short_mark", "glyph", "region"],
                        self.sink,
                    )
                })
                .map(|c| match c {
                    "line" => MarkingClass::Line,
                    "short_mark" => MarkingClass::ShortMark,
                    "glyph" => MarkingClass::Glyph,
                    _ => MarkingClass::Region,
                });
            let count = t
                .get("count")
                .and_then(|v| as_int(v, &t.key_path("count"), 1, MAX_FAMILY_COUNT, self.sink))
                .and_then(|n| u32::try_from(n).ok());
            let count_j_item = t.get("count_j");
            let count_j = count_j_item
                .and_then(|v| as_int(v, &t.key_path("count_j"), 1, MAX_FAMILY_COUNT, self.sink))
                .and_then(|n| u32::try_from(n).ok());
            if let (Some(cj), None) = (count_j_item, t.entry("count")) {
                // `entry` re-marks count as read; it was already read above.
                self.sink
                    .span(cj.span, &t.key_path("count_j"), "count_j needs count");
            }
            let names = self.names.clone();
            let scope = Scope::family(&names, count.is_some(), count_j.is_some());
            let when = t
                .get("when")
                .and_then(|v| self.expr(v, &t.key_path("when"), &scope, Want::Exactly(Ty::Bool)));
            let ordinal_key = t.key_path("ordinal");
            let ordinal = match t.get("ordinal") {
                Some(v) => self.expr(v, &ordinal_key, &scope, Want::Exactly(Ty::Number)),
                None if count.is_some() => Some(Comp::synthetic(
                    Node::Ref(Slot::LoopI),
                    Ty::Number,
                    &ordinal_key,
                    it.span,
                )),
                None => None,
            };
            let shape_kind = t.require("shape", self.sink).and_then(|v| {
                as_choice(
                    v,
                    &t.key_path("shape"),
                    &["stripe", "rect", "polygon", "arc"],
                    self.sink,
                )
            });
            let shape = match shape_kind {
                Some("stripe") => {
                    let a = self.point(&mut t, "a", &scope);
                    let b = self.point(&mut t, "b", &scope);
                    let width = self.length_opt(&mut t, "width", &scope);
                    match (a, b, width) {
                        (Some(a), Some(b), Some(width)) => {
                            Some(FamilyShape::Stripe { a, b, width })
                        }
                        _ => None,
                    }
                }
                Some("rect") => {
                    let x_min = self.length_opt(&mut t, "x_min", &scope);
                    let x_max = self.length_opt(&mut t, "x_max", &scope);
                    let y_min = self.length_opt(&mut t, "y_min", &scope);
                    let y_max = self.length_opt(&mut t, "y_max", &scope);
                    match (x_min, x_max, y_min, y_max) {
                        (Some(x_min), Some(x_max), Some(y_min), Some(y_max)) => {
                            Some(FamilyShape::Rect {
                                x_min,
                                x_max,
                                y_min,
                                y_max,
                            })
                        }
                        _ => None,
                    }
                }
                Some("arc") => self.arc(&mut t, &scope).map(FamilyShape::Arc),
                Some(_) => {
                    let key = t.key_path("vertices");
                    let span = t.get("vertices").map_or(it.span, |v| v.span);
                    self.vertices(&mut t, &scope)
                        .map(|vertices| FamilyShape::Polygon {
                            vertices,
                            key,
                            span,
                        })
                }
                None => None,
            };
            let id_span = id_item.map_or(it.span, |v| v.span);
            t.finish(self.sink);
            let (Some(id), Some(label), Some(class), Some(shape)) = (id, label, class, shape)
            else {
                continue;
            };
            if out.iter().any(|f| f.id == id) {
                self.sink.span(
                    id_span,
                    &join(&path, "id"),
                    format!("family id '{id}' is already used"),
                );
                continue;
            }
            out.push(FamilyDef {
                id,
                label,
                class,
                count,
                count_j,
                when,
                ordinal,
                shape,
                key: path,
                span: it.span,
                id_span,
            });
        }
        out
    }

    /// Reads `type`, `enum`, `integer`, `min`, `max` of a state variable or
    /// parameter declaration. `initial` is read by the caller.
    fn var_decl(&mut self, t: &mut TableReader<'_>, name: &str) -> Option<VarDecl> {
        let ty_key = t.key_path("type");
        let ty_word = t.require("type", self.sink).and_then(|v| {
            as_choice(v, &ty_key, &["length", "number", "bool", "enum"], self.sink)
        })?;
        let enum_item = t.get("enum");
        let ty = match ty_word {
            "length" => Ty::Length,
            "number" => Ty::Number,
            "bool" => Ty::Bool,
            _ => {
                let ekey = t.key_path("enum");
                let Some(ei) = enum_item else {
                    self.sink
                        .span(t.span(), &ekey, "type = \"enum\" needs an enum type name");
                    return None;
                };
                let ename = as_ident(ei, &ekey, self.sink)?;
                match self.names.map.get(ename) {
                    Some(NameKind::EnumType(i)) => Ty::Enum(*i),
                    _ => {
                        self.sink.span(
                            ei.span,
                            &ekey,
                            format!("unknown enumeration type '{ename}'"),
                        );
                        return None;
                    }
                }
            }
        };
        if !matches!(ty, Ty::Enum(_))
            && let Some(ei) = enum_item
        {
            self.sink.span(
                ei.span,
                &t.key_path("enum"),
                "'enum' is only allowed with type = \"enum\"",
            );
        }
        let integer = match t.get("integer") {
            Some(v) => {
                let b = as_bool(v, &t.key_path("integer"), self.sink);
                if ty != Ty::Number && b.is_some() {
                    self.sink.span(
                        v.span,
                        &t.key_path("integer"),
                        "'integer' is only allowed with type = \"number\"",
                    );
                }
                b.unwrap_or(false) && ty == Ty::Number
            }
            None => false,
        };
        let bound = |this: &mut Self, t: &mut TableReader<'_>, key: &str| -> Option<f64> {
            let path = t.key_path(key);
            let item = t.get(key)?;
            if !ty.is_numeric() {
                this.sink.span(
                    item.span,
                    &path,
                    format!("'{key}' is only allowed with type = \"number\" or \"length\""),
                );
                return None;
            }
            this.const_expr(item, &path, Want::Exactly(ty))
                .map(|(_, v)| v)
        };
        let min = bound(self, t, "min");
        let max = bound(self, t, "max");
        if let (Some(lo), Some(hi)) = (min, max)
            && lo > hi
        {
            self.sink.span(
                t.span(),
                &t.key_path("min"),
                format!("min ({lo}) is greater than max ({hi})"),
            );
        }
        Some(VarDecl {
            name: name.to_owned(),
            ty,
            integer,
            min,
            max,
        })
    }

    fn state(&mut self, item: Option<&Item>) -> Vec<StateDecl> {
        let mut out = Vec::new();
        let Some(item) = item else { return out };
        let Some(mut st) = TableReader::new(item, "state", self.sink) else {
            return out;
        };
        for e in st.all() {
            let path = join("state", &e.key);
            if !reader::is_ident(&e.key) {
                self.sink.span(
                    e.key_span,
                    &path,
                    format!("'{}' is not an identifier", e.key),
                );
                continue;
            }
            let idx = out.len();
            let declared = self.declare(&e.key, NameKind::State(idx), e.key_span, &path);
            let Some(mut t) = TableReader::new(&e.value, &path, self.sink) else {
                if declared {
                    self.names.state_ty.push(None);
                    out.push(placeholder_state(&e.key));
                }
                continue;
            };
            let decl = self.var_decl(&mut t, &e.key);
            let initial = match (&decl, t.require("initial", self.sink)) {
                (Some(d), Some(init)) => {
                    let ikey = t.key_path("initial");
                    self.const_expr(init, &ikey, Want::Exactly(d.ty))
                        .and_then(|(_, v)| match super::rules::check_bounds(d, v) {
                            Ok(()) => Some(v),
                            Err(msg) => {
                                self.sink.span(init.span, &ikey, msg);
                                None
                            }
                        })
                }
                _ => None,
            };
            t.finish(self.sink);
            if !declared {
                continue;
            }
            match (decl, initial) {
                (Some(var), Some(initial)) => {
                    self.names.state_ty.push(Some(var.ty));
                    out.push(StateDecl { var, initial });
                }
                (Some(var), None) => {
                    // Usable for type checking; the file is rejected anyway.
                    self.names.state_ty.push(Some(var.ty));
                    out.push(StateDecl { var, initial: 0.0 });
                }
                (None, _) => {
                    self.names.state_ty.push(None);
                    out.push(placeholder_state(&e.key));
                }
            }
        }
        out
    }

    fn derived(&mut self, item: Option<&Item>) -> Vec<DerivedDef> {
        let Some(item) = item else { return Vec::new() };
        let Some(mut dt) = TableReader::new(item, "derived", self.sink) else {
            return Vec::new();
        };
        let entries = dt.all();
        let mut raws: Vec<Option<(Raw, Ast)>> = Vec::new();
        let mut keep: Vec<&Entry> = Vec::new();
        for e in entries {
            let path = join("derived", &e.key);
            if !reader::is_ident(&e.key) {
                self.sink.span(
                    e.key_span,
                    &path,
                    format!("'{}' is not an identifier", e.key),
                );
                continue;
            }
            let idx = keep.len();
            let declared = self.declare(&e.key, NameKind::Derived(idx), e.key_span, &path);
            if !declared {
                continue;
            }
            keep.push(e);
            let parsed = read_raw(self.sink, &e.value, &path)
                .and_then(|raw| parse_raw(self.sink, &raw).map(|ast| (raw, ast)));
            raws.push(parsed);
        }
        let mut deps: Vec<Vec<usize>> = vec![Vec::new(); keep.len()];
        for (i, r) in raws.iter().enumerate() {
            if let Some((_, ast)) = r {
                let mut used = Vec::new();
                ast.names(&mut used);
                for n in used {
                    if let Some(NameKind::Derived(k)) = self.names.map.get(&n)
                        && !deps[i].contains(k)
                    {
                        deps[i].push(*k);
                    }
                }
            }
        }
        let (order, cycles) = topo(&deps);
        for cycle in cycles {
            let first = cycle.iter().copied().min().unwrap_or(0);
            let start = cycle.iter().position(|&c| c == first).unwrap_or(0);
            let mut path: Vec<&str> = cycle[start..]
                .iter()
                .chain(&cycle[..start])
                .map(|&c| keep[c].key.as_str())
                .collect();
            path.push(keep[first].key.as_str());
            self.sink.span(
                keep[first].key_span,
                &join("derived", &keep[first].key),
                format!("derived cycle: {}", path.join(" -> ")),
            );
        }
        self.names.derived_ty = vec![None; keep.len()];
        let mut defs: Vec<Option<DerivedDef>> = (0..keep.len()).map(|_| None).collect();
        for idx in order {
            let Some((raw, ast)) = &raws[idx] else {
                continue;
            };
            let scope = Scope::rules(&self.names);
            let Some(comp) = check_raw(self.sink, ast, raw, &scope, Want::Any) else {
                continue;
            };
            self.names.derived_ty[idx] = Some(comp.ty);
            defs[idx] = Some(DerivedDef {
                name: keep[idx].key.clone(),
                comp,
            });
        }
        defs.into_iter()
            .enumerate()
            .map(|(i, d)| {
                d.unwrap_or_else(|| DerivedDef {
                    name: keep[i].key.clone(),
                    comp: Comp::synthetic(Node::Lit(0.0), Ty::Number, "derived", keep[i].key_span),
                })
            })
            .collect()
    }

    fn unit_number(
        &mut self,
        t: &mut TableReader<'_>,
        key: &str,
        scope: &Scope<'_>,
    ) -> Option<Comp> {
        let path = t.key_path(key);
        let item = t.require(key, self.sink)?;
        self.expr(item, &path, scope, Want::Exactly(Ty::Number))
    }

    fn graphics(&mut self, item: Option<&Item>) -> Vec<GraphicTemplate> {
        let mut out: Vec<GraphicTemplate> = Vec::new();
        let Some(item) = item else { return out };
        let Some(arr) = as_array(item, "graphic", self.sink) else {
            return out;
        };
        let names = self.names.clone();
        let scope = Scope::rules(&names);
        for (i, it) in arr.iter().enumerate() {
            let path = indexed("graphic", i);
            let Some(mut t) = TableReader::new(it, &path, self.sink) else {
                continue;
            };
            let id_item = t.require("id", self.sink);
            let id = id_item
                .and_then(|v| as_int(v, &t.key_path("id"), 1, i64::from(u32::MAX), self.sink))
                .and_then(|n| u32::try_from(n).ok())
                .map(GraphicId);
            let name_item = t.require("name", self.sink);
            let name = name_item
                .and_then(|v| as_ident(v, &t.key_path("name"), self.sink))
                .map(str::to_owned);
            let plane = t
                .require("plane", self.sink)
                .and_then(|v| {
                    as_choice(
                        v,
                        &t.key_path("plane"),
                        &["under_foreground", "over_all"],
                        self.sink,
                    )
                })
                .map(|p| {
                    if p == "over_all" {
                        Plane::OverAll
                    } else {
                        Plane::UnderForeground
                    }
                });
            let visible = t.require("visible", self.sink).and_then(|v| {
                self.expr(v, &t.key_path("visible"), &scope, Want::Exactly(Ty::Bool))
            });
            let fade = t
                .require("take_fade_frames", self.sink)
                .and_then(|v| {
                    as_int(
                        v,
                        &t.key_path("take_fade_frames"),
                        0,
                        MAX_FADE_FRAMES,
                        self.sink,
                    )
                })
                .and_then(|n| u32::try_from(n).ok());
            let anchor = match t.get("anchor") {
                None => Some(None),
                Some(a) => {
                    let apath = t.key_path("anchor");
                    TableReader::new(a, &apath, self.sink).and_then(|mut at| {
                        let zero_len =
                            |key: &str| Comp::synthetic(Node::Lit(0.0), Ty::Length, key, a.span);
                        let x = match at.get("x") {
                            Some(v) => {
                                self.expr(v, &at.key_path("x"), &scope, Want::Exactly(Ty::Length))
                            }
                            None => Some(zero_len(&at.key_path("x"))),
                        };
                        let y = match at.get("y") {
                            Some(v) => {
                                self.expr(v, &at.key_path("y"), &scope, Want::Exactly(Ty::Length))
                            }
                            None => Some(zero_len(&at.key_path("y"))),
                        };
                        let heading = match at.get("heading") {
                            Some(v) => self.expr(
                                v,
                                &at.key_path("heading"),
                                &scope,
                                Want::Exactly(Ty::Number),
                            ),
                            None => Some(Comp::synthetic(
                                Node::Lit(0.0),
                                Ty::Number,
                                &at.key_path("heading"),
                                a.span,
                            )),
                        };
                        at.finish(self.sink);
                        match (x, y, heading) {
                            (Some(x), Some(y), Some(heading)) => {
                                Some(Some(AnchorComp { x, y, heading }))
                            }
                            _ => None,
                        }
                    })
                }
            };
            let shape_kind = t.require("shape", self.sink).and_then(|v| {
                as_choice(
                    v,
                    &t.key_path("shape"),
                    &["stripe", "area", "arc"],
                    self.sink,
                )
            });
            let shape = match shape_kind {
                Some("stripe") => {
                    let a = self.point(&mut t, "a", &scope);
                    let b = self.point(&mut t, "b", &scope);
                    let width = self.length_opt(&mut t, "width", &scope);
                    match (a, b, width) {
                        (Some(a), Some(b), Some(width)) => {
                            Some(TemplateShape::Stripe(Box::new(StripeTemplate {
                                a,
                                b,
                                width,
                            })))
                        }
                        _ => None,
                    }
                }
                Some("arc") => self
                    .arc(&mut t, &scope)
                    .map(|arc| TemplateShape::Arc(Box::new(arc))),
                Some(_) => self
                    .vertices(&mut t, &scope)
                    .map(|vertices| TemplateShape::Area { vertices }),
                None => None,
            };
            let colour = {
                let ckey = t.key_path("colour");
                t.require("colour", self.sink)
                    .and_then(|v| as_array(v, &ckey, self.sink).map(|a| (v, a)))
                    .and_then(|(v, a)| {
                        if a.len() != 3 {
                            self.sink.span(
                                v.span,
                                &ckey,
                                format!("colour needs three components, found {}", a.len()),
                            );
                            return None;
                        }
                        let mut comps = Vec::with_capacity(3);
                        for (k, c) in a.iter().enumerate() {
                            comps.push(self.expr(
                                c,
                                &indexed(&ckey, k),
                                &scope,
                                Want::Exactly(Ty::Number),
                            )?);
                        }
                        let mut it = comps.into_iter();
                        match (it.next(), it.next(), it.next()) {
                            (Some(r), Some(g), Some(b)) => Some([r, g, b]),
                            _ => None,
                        }
                    })
            };
            let opacity = self.unit_number(&mut t, "opacity", &scope);
            let texture_through = self.unit_number(&mut t, "texture_through", &scope);
            let edge_px = self.unit_number(&mut t, "edge_px", &scope);
            t.finish(self.sink);
            let (Some(id), Some(name)) = (id, name) else {
                continue;
            };
            if out.iter().any(|g| g.id == id) {
                let span = id_item.map_or(it.span, |v| v.span);
                self.sink.span(
                    span,
                    &join(&path, "id"),
                    format!("graphic id {} is already used", id.0),
                );
                continue;
            }
            if out.iter().any(|g| g.name == name) {
                let span = name_item.map_or(it.span, |v| v.span);
                self.sink.span(
                    span,
                    &join(&path, "name"),
                    format!("graphic name '{name}' is already used"),
                );
                continue;
            }
            let (
                Some(plane),
                Some(visible),
                Some(take_fade_frames),
                Some(anchor),
                Some(shape),
                Some(colour),
                Some(opacity),
                Some(texture_through),
                Some(edge_px),
            ) = (
                plane,
                visible,
                fade,
                anchor,
                shape,
                colour,
                opacity,
                texture_through,
                edge_px,
            )
            else {
                continue;
            };
            out.push(GraphicTemplate {
                id,
                name,
                plane,
                visible,
                take_fade_frames,
                anchor,
                shape,
                colour,
                opacity,
                texture_through,
                edge_px,
            });
        }
        out
    }

    fn actions(&mut self, item: Option<&Item>, state: &[StateDecl]) -> Vec<ActionDef> {
        let mut out: Vec<ActionDef> = Vec::new();
        let Some(item) = item else { return out };
        let Some(arr) = as_array(item, "action", self.sink) else {
            return out;
        };
        for (i, it) in arr.iter().enumerate() {
            let path = indexed("action", i);
            let Some(mut t) = TableReader::new(it, &path, self.sink) else {
                continue;
            };
            let name_item = t.require("name", self.sink);
            let name = name_item
                .and_then(|v| as_ident(v, &t.key_path("name"), self.sink))
                .map(str::to_owned);
            let mut params: Vec<VarDecl> = Vec::new();
            let mut params_ok = true;
            if let Some(p) = t.get("params") {
                let ppath = t.key_path("params");
                if let Some(mut pt) = TableReader::new(p, &ppath, self.sink) {
                    for e in pt.all() {
                        let key = join(&ppath, &e.key);
                        if !reader::is_ident(&e.key) {
                            self.sink.span(
                                e.key_span,
                                &key,
                                format!("'{}' is not an identifier", e.key),
                            );
                            params_ok = false;
                            continue;
                        }
                        if parser::is_keyword(&e.key) {
                            self.sink.span(
                                e.key_span,
                                &key,
                                format!("'{}' is a keyword of the expression language", e.key),
                            );
                            params_ok = false;
                            continue;
                        }
                        if let Some(k) = self.names.map.get(&e.key) {
                            self.sink.span(
                                e.key_span,
                                &key,
                                format!(
                                    "parameter '{}' collides with {} of the same name",
                                    e.key,
                                    k.describe()
                                ),
                            );
                            params_ok = false;
                            continue;
                        }
                        let Some(mut vt) = TableReader::new(&e.value, &key, self.sink) else {
                            params_ok = false;
                            continue;
                        };
                        let decl = self.var_decl(&mut vt, &e.key);
                        vt.finish(self.sink);
                        match decl {
                            Some(d) => params.push(d),
                            None => params_ok = false,
                        }
                    }
                } else {
                    params_ok = false;
                }
            }
            let param_tys: Vec<(String, Ty)> =
                params.iter().map(|p| (p.name.clone(), p.ty)).collect();
            let names = self.names.clone();
            let scope = Scope::action(&names, &param_tys);
            let require = match t.get("require") {
                Some(v) => self
                    .expr(v, &t.key_path("require"), &scope, Want::Exactly(Ty::Bool))
                    .map(Some),
                None => Some(None),
            };
            let mut set: Vec<(usize, Comp)> = Vec::new();
            let mut set_ok = true;
            match t.require("set", self.sink) {
                Some(s) => {
                    let spath = t.key_path("set");
                    match TableReader::new(s, &spath, self.sink) {
                        Some(mut st) => {
                            for e in st.all() {
                                let key = join(&spath, &e.key);
                                let Some(idx) = state.iter().position(|d| d.var.name == e.key)
                                else {
                                    self.sink.span(
                                        e.key_span,
                                        &key,
                                        format!("'{}' is not a state variable", e.key),
                                    );
                                    set_ok = false;
                                    continue;
                                };
                                let Some(ty) = self.names.state_ty.get(idx).copied().flatten()
                                else {
                                    set_ok = false;
                                    continue;
                                };
                                match self.expr(&e.value, &key, &scope, Want::Exactly(ty)) {
                                    Some(c) => set.push((idx, c)),
                                    None => set_ok = false,
                                }
                            }
                        }
                        None => set_ok = false,
                    }
                }
                None => set_ok = false,
            }
            t.finish(self.sink);
            let Some(name) = name else { continue };
            if out.iter().any(|a| a.name == name) {
                let span = name_item.map_or(it.span, |v| v.span);
                self.sink.span(
                    span,
                    &join(&path, "name"),
                    format!("action name '{name}' is already used"),
                );
                continue;
            }
            let Some(require) = require else { continue };
            if !params_ok || !set_ok {
                continue;
            }
            out.push(ActionDef {
                name,
                params,
                require,
                set,
            });
        }
        out
    }
}

fn placeholder_state(name: &str) -> StateDecl {
    StateDecl {
        var: VarDecl {
            name: name.to_owned(),
            ty: Ty::Number,
            integer: false,
            min: None,
            max: None,
        },
        initial: 0.0,
    }
}

/// A single-line `"..."` without escapes, or a single-line `'...'`.
fn is_simple_string(raw: &str) -> bool {
    if raw.contains('\n') || raw.contains('\r') {
        return false;
    }
    if raw.starts_with("\"\"\"") || raw.starts_with("'''") {
        return false;
    }
    if raw.starts_with('"') {
        return raw.len() >= 2 && raw.ends_with('"') && !raw.contains('\\');
    }
    raw.starts_with('\'') && raw.len() >= 2 && raw.ends_with('\'')
}

/// Reports a runtime evaluation error found at load time at the operator's
/// position. `context` ("for i=3, j=0") is appended when non-empty.
pub(crate) fn report_eval_error(
    sink: &mut Sink<'_>,
    comp: &Comp,
    e: &super::EvalError,
    context: &str,
) {
    let (off, msg) = match e {
        super::EvalError::NonFinite { col, .. } => (
            comp.file_offset_of_col(*col),
            "result is not finite (division by zero, overflow or a function outside its domain)"
                .to_owned(),
        ),
        other => (comp.span.start, other.to_string()),
    };
    let msg = if context.is_empty() {
        msg
    } else {
        format!("{msg} {context}")
    };
    sink.at(off, &comp.key, msg);
}

/// Dependency order over `deps` (edges from a node to what it needs).
/// Returns the nodes not on any cycle, dependencies first, and every cycle
/// found as a list of node indices in path order. Iterative, so a long
/// chain cannot overflow the stack.
pub(crate) fn topo(deps: &[Vec<usize>]) -> (Vec<usize>, Vec<Vec<usize>>) {
    const WHITE: u8 = 0;
    const GREY: u8 = 1;
    const BLACK: u8 = 2;
    let n = deps.len();
    let mut colour = vec![WHITE; n];
    let mut in_cycle = vec![false; n];
    let mut order = Vec::with_capacity(n);
    let mut cycles = Vec::new();
    for root in 0..n {
        if colour[root] != WHITE {
            continue;
        }
        let mut stack: Vec<(usize, usize)> = vec![(root, 0)];
        colour[root] = GREY;
        while let Some(&mut (node, ref mut next)) = stack.last_mut() {
            if *next < deps[node].len() {
                let child = deps[node][*next];
                *next += 1;
                match colour.get(child).copied() {
                    Some(WHITE) => {
                        colour[child] = GREY;
                        stack.push((child, 0));
                    }
                    Some(GREY) => {
                        let from = stack.iter().position(|(k, _)| *k == child).unwrap_or(0);
                        let cycle: Vec<usize> = stack[from..].iter().map(|(k, _)| *k).collect();
                        for &k in &cycle {
                            in_cycle[k] = true;
                        }
                        cycles.push(cycle);
                    }
                    _ => {}
                }
            } else {
                colour[node] = BLACK;
                if !in_cycle[node] {
                    order.push(node);
                }
                stack.pop();
            }
        }
    }
    (order, cycles)
}

fn load_inner(sink: &mut Sink<'_>) -> Option<SportDefinition> {
    let text = sink.text();
    if text.len() > MAX_FILE_BYTES {
        sink.at(
            0,
            "file",
            format!(
                "file is {} bytes; the limit is {MAX_FILE_BYTES} (1 MiB)",
                text.len()
            ),
        );
        return None;
    }
    let root = match tree::parse(text) {
        Ok(r) => r,
        Err((off, msg)) => {
            sink.at(off, "toml", format!("TOML syntax: {msg}"));
            return None;
        }
    };
    let mut top = TableReader::new(&root, "", sink)?;
    let format_ok = match top.require("format", sink) {
        Some(f) => match as_str(f, "format", sink) {
            Some(FORMAT) => true,
            Some(s) => {
                sink.span(
                    f.span,
                    "format",
                    format!("expected \"{FORMAT}\", found \"{s}\""),
                );
                false
            }
            None => false,
        },
        None => false,
    };
    let version_ok = match top.require("schema_version", sink) {
        Some(v) => match &v.node {
            TNode::Int(n) if *n == i64::from(SCHEMA_VERSION) => true,
            TNode::Int(n) => {
                sink.span(
                    v.span,
                    "schema_version",
                    format!("unsupported schema_version {n} (this build reads {SCHEMA_VERSION})"),
                );
                false
            }
            other => {
                sink.span(
                    v.span,
                    "schema_version",
                    format!("expected an integer, found {}", other.type_name()),
                );
                false
            }
        },
        None => false,
    };
    if !(format_ok && version_ok) {
        return None;
    }
    let id = top
        .require("id", sink)
        .and_then(|v| as_str(v, "id", sink).map(|s| (v, s)))
        .and_then(|(v, s)| {
            if reader::is_slug(s) {
                Some(s.to_owned())
            } else {
                sink.span(
                    v.span,
                    "id",
                    format!("'{s}' is not a valid id ([a-z0-9-]+)"),
                );
                None
            }
        });
    let name = top
        .require("name", sink)
        .and_then(|v| as_text(v, "name", sink))
        .map(str::to_owned);
    let description = top
        .get("description")
        .and_then(|v| as_text(v, "description", sink))
        .map(str::to_owned);

    let mut ld = Loader {
        sink,
        names: Names::with_loop_vars(),
        consts: Vec::new(),
        sources: Vec::new(),
    };
    ld.sources = ld.sources(top.get("source"));
    let units = ld.units(top.get("units"));
    let enums = ld.enums(top.get("enums"));
    ld.names.enums = enums.clone();
    let constants = ld.constants(top.get("constants"));
    let frame_item = top.require("frame", ld.sink);
    let extent = ld.frame(frame_item);
    let families = ld.families(top.get("family"));
    let state = ld.state(top.get("state"));
    let derived = ld.derived(top.get("derived"));
    let graphics = ld.graphics(top.get("graphic"));
    let actions = ld.actions(top.get("action"), &state);
    top.finish(ld.sink);

    // Layout: generate the markings once every expression is checked.
    let mut markings = Vec::new();
    let mut family_infos = Vec::new();
    if let Some(extent) = extent {
        let mut seen: HashSet<String> = HashSet::new();
        let mut potential: usize = 0;
        let mut capped = false;
        for f in &families {
            let n = usize::try_from(f.count.unwrap_or(1)).unwrap_or(1)
                * usize::try_from(f.count_j.unwrap_or(1)).unwrap_or(1);
            potential = potential.saturating_add(n);
            if potential > MAX_MARKINGS {
                if !capped {
                    ld.sink.span(
                        f.span,
                        &f.key,
                        format!("the families would generate more than {MAX_MARKINGS} markings"),
                    );
                }
                capped = true;
                continue;
            }
            let before = markings.len();
            layout::generate(f, &ld.consts, &extent, ld.sink, &mut markings, &mut seen);
            family_infos.push(FamilyInfo {
                id: f.id.clone(),
                label: f.label.clone(),
                class: f.class,
                markings: markings.len() - before,
            });
        }
    }

    let derived_order = {
        let deps: Vec<Vec<usize>> = derived
            .iter()
            .map(|d| {
                let mut v = Vec::new();
                collect_derived_refs(&d.comp.node, &mut v);
                v
            })
            .collect();
        topo(&deps).0
    };

    let const_infos = constants
        .iter()
        .map(|c| super::ConstantInfo {
            name: c.name.clone(),
            value: super::value_of(&enums, c.ty, c.value),
            basis: c.basis,
            cite: c.cite.clone(),
            note: c.note.clone(),
            literal: c.literal,
        })
        .collect();

    let (Some(id), Some(name), Some(extent)) = (id, name, extent) else {
        return None;
    };
    Some(SportDefinition {
        id,
        name,
        description,
        sources: ld.sources,
        units,
        enums,
        constants: const_infos,
        const_values: constants.iter().map(|c| c.value).collect(),
        extent,
        families: family_infos,
        markings,
        state,
        derived,
        derived_order,
        graphics,
        actions,
    })
}

fn collect_derived_refs(node: &Node, out: &mut Vec<usize>) {
    match node {
        Node::Lit(_) => {}
        Node::Ref(Slot::Derived(k)) => {
            if !out.contains(k) {
                out.push(*k);
            }
        }
        Node::Ref(_) => {}
        Node::Neg(x) | Node::Not(x) => collect_derived_refs(x, out),
        Node::Arith { lhs, rhs, .. } | Node::Cmp { lhs, rhs, .. } => {
            collect_derived_refs(lhs, out);
            collect_derived_refs(rhs, out);
        }
        Node::And(a, b) | Node::Or(a, b) | Node::Min(a, b) | Node::Max(a, b) => {
            collect_derived_refs(a, out);
            collect_derived_refs(b, out);
        }
        Node::If(a, b, c) | Node::Clamp(a, b, c) => {
            collect_derived_refs(a, out);
            collect_derived_refs(b, out);
            collect_derived_refs(c, out);
        }
        Node::Math { args, .. } => args.iter().for_each(|a| collect_derived_refs(a, out)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn topo_orders_dependencies_first_and_finds_cycles() {
        // 0 -> 1 -> 2, 3 -> 4 -> 3 (cycle), 5 -> 3 (depends on the cycle).
        let deps = vec![vec![1], vec![2], vec![], vec![4], vec![3], vec![3]];
        let (order, cycles) = topo(&deps);
        assert_eq!(order, vec![2, 1, 0, 5]);
        assert_eq!(cycles, vec![vec![3, 4]]);
        let (order, cycles) = topo(&[vec![0]]);
        assert!(order.is_empty());
        assert_eq!(cycles, vec![vec![0]]);
    }

    #[test]
    fn topo_handles_a_long_chain_without_recursion() {
        let n = 200_000;
        let deps: Vec<Vec<usize>> = (0..n)
            .map(|i| if i + 1 < n { vec![i + 1] } else { vec![] })
            .collect();
        let (order, cycles) = topo(&deps);
        assert_eq!(order.len(), n);
        assert!(cycles.is_empty());
    }

    #[test]
    fn simple_strings() {
        assert!(is_simple_string("\"a + b\""));
        assert!(is_simple_string("'a + b'"));
        assert!(!is_simple_string("\"a \\n b\""));
        assert!(!is_simple_string("\"\"\"a\"\"\""));
        assert!(!is_simple_string("'''a'''"));
        assert!(!is_simple_string("\"a\nb\""));
    }
}
