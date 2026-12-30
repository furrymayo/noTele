//! The loader: TOML text to a validated [`SportDefinition`]
//! (docs/SPEC.md §9.3 "file layout"). Every independent problem is
//! collected as a located error; nothing is accepted with errors present.

use std::collections::HashSet;

use super::def::{
    ActionDef, AnchorComp, ArcComp, Comp, ConstDef, DerivedDef, FamilyDef, FamilyShape,
    GraphicTemplate, ImageComp, OutlineTemplate, ParamDef, PointComp, PresetDef, StateDecl,
    StripeTemplate, TemplateShape, VarDecl,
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
use super::{
    Basis, Citation, FamilyInfo, FrameConvention, LoadOptions, ParameterInfo, ParameterSource,
    PresetInfo, READ_SCHEMA_VERSIONS, SCHEMA_VERSION, Source, SportDefinition, layout,
};
use crate::field::{FieldExtent, MarkingClass, PlaneId, SurfacePlane, SurfaceRef};
use crate::gate::{WRONG_LIMIT_MAX_M, WRONG_LIMIT_MIN_M, WRONG_LINE_LIMIT_M};
use crate::geometry::SurfacePoint;
use crate::scene::{GraphicId, Plane};

/// Largest sport file, bytes.
pub(crate) const MAX_FILE_BYTES: usize = 1024 * 1024;
const FORMAT: &str = "notele-sport";
pub(crate) const MAX_FAMILY_COUNT: i64 = 1000;
pub(crate) const MAX_MARKINGS: usize = 10_000;
pub(crate) const MAX_POLYGON_VERTICES: usize = 64;
pub(crate) const MAX_FADE_FRAMES: i64 = 600;

pub(crate) fn load(
    origin: &str,
    text: &str,
    options: &LoadOptions,
) -> Result<SportDefinition, LoadErrors> {
    let mut sink = Sink::new(origin, text);
    let def = load_inner(&mut sink, options);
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

pub(super) struct Loader<'s, 't> {
    sink: &'s mut Sink<'t>,
    names: Names,
    /// Parameter values, then constant values, by `Slot::Const` index.
    consts: Vec<f64>,
    /// How many parameters lead `consts` (the constants start there).
    param_count: usize,
    sources: Vec<Source>,
    /// The file's `schema_version` (1 or 2): schema-2 keys are refused in a
    /// schema-1 file, naming the key (card MB-01).
    pub(super) schema: u32,
    /// The surface planes families and graphics may name (`surface`).
    pub(super) planes: Vec<SurfacePlane>,
    /// The sport's wrong-graphic limit, the ceiling of a graphic's own
    /// `wrong_limit` (docs/SPEC.md §8.4).
    pub(super) sport_limit_m: f64,
}

/// How `[[graphic]]` tables are read: in a sport file (rule graphics, with
/// state in scope) or in a graphics file (docs/SPEC.md §9.5: constants and
/// parameters only, `visible` a literal, `area.image` allowed).
pub(super) enum GraphicsMode<'a> {
    Sport,
    File(&'a GraphicsFileContext),
}

/// What a graphics file's `[[graphic]]` tables may refer to.
pub(super) struct GraphicsFileContext {
    /// `[[image]]` ids in file order, each with the `ImageId` it was given.
    pub images: Vec<(String, crate::scene::ImageId)>,
    /// The sport's rule graphics (id, name): a collision is an error.
    pub sport_graphics: Vec<(GraphicId, String)>,
}

impl<'s, 't> Loader<'s, 't> {
    /// A loader whose names and values are a loaded sport's units,
    /// parameters and constants (for graphics files, docs/SPEC.md §9.5).
    pub(super) fn for_sport(sink: &'s mut Sink<'t>, sport: &SportDefinition) -> Self {
        let mut names = Names::with_loop_vars();
        for (u, m) in &sport.units {
            let _ = names.declare(u, NameKind::Unit(*m));
        }
        for (i, e) in sport.enums.iter().enumerate() {
            let _ = names.declare(&e.name, NameKind::EnumType(i));
        }
        names.enums = sport.enums.clone();
        let base = sport.parameters.len();
        for (i, p) in sport.parameters.iter().enumerate() {
            let _ = names.declare(&p.name, NameKind::Param(i));
            names
                .const_ty
                .push(Some(ty_of_value(&sport.enums, &p.value)));
        }
        for (i, c) in sport.constants.iter().enumerate() {
            let _ = names.declare(&c.name, NameKind::Const(base + i));
            names
                .const_ty
                .push(Some(ty_of_value(&sport.enums, &c.value)));
        }
        Loader {
            sink,
            names,
            consts: sport.const_values.clone(),
            param_count: base,
            sources: Vec::new(),
            schema: SCHEMA_VERSION,
            planes: sport.planes.clone(),
            sport_limit_m: sport.wrong_limit_m,
        }
    }

    pub(super) fn consts(&self) -> &[f64] {
        &self.consts
    }
}

/// The expression type of a public value.
fn ty_of_value(enums: &[EnumDecl], v: &super::Value) -> Ty {
    match v {
        super::Value::Number(_) => Ty::Number,
        super::Value::Length(_) => Ty::Length,
        super::Value::Bool(_) => Ty::Bool,
        super::Value::Enum(e) => Ty::Enum(enums.iter().position(|d| d.name == e.ty).unwrap_or(0)),
    }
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
        self.const_expr_in(item, key, want, false)
    }

    /// A constant expression evaluated now. With `values_only` it is a
    /// parameter value (docs/SPEC.md §9.3.1): literals, units and
    /// enumerations only, no constants and no parameters.
    fn const_expr_in(
        &mut self,
        item: &Item,
        key: &str,
        want: Want,
        values_only: bool,
    ) -> Option<(Comp, f64)> {
        let scope = if values_only {
            Scope::parameter_values(&self.names)
        } else {
            Scope::constants(&self.names)
        };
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

    /// Reads `basis`, `source`, `rule` and `note` of a cited literal (the
    /// table form of a constant, or a parameter; docs/SPEC.md §9.3.6) from
    /// `ct`, whose dotted path is `key`. `basis` is required; `documented`
    /// and `inferred` need a declared `source` and a `rule`; `choice` needs
    /// a `note`. The caller finishes `ct`.
    fn citation(
        &mut self,
        ct: &mut TableReader<'_>,
        key: &str,
    ) -> (Option<Basis>, Option<Citation>, Option<String>) {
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
        let note = ct
            .get("note")
            .and_then(|n| as_text(n, &ct.key_path("note"), self.sink))
            .map(str::to_owned);
        let mut out_basis = None;
        let mut cite = None;
        if let (Some(basis), Some(bi)) = (basis, basis_item) {
            out_basis = Some(match basis {
                "documented" => Basis::Documented,
                "inferred" => Basis::Inferred,
                _ => Basis::Choice,
            });
            match basis {
                "documented" | "inferred" => match (source, rule) {
                    (Some((_, Some(src))), Some(rule)) => {
                        if self.sources.iter().any(|s| s.id == src) {
                            cite = Some(Citation {
                                source: src.to_owned(),
                                rule: rule.to_owned(),
                            });
                        } else {
                            let ids: Vec<&str> =
                                self.sources.iter().map(|s| s.id.as_str()).collect();
                            let span = source.map_or(bi.span, |(s, _)| s.span);
                            self.sink.span(
                                span,
                                &join(key, "source"),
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
                    if note.is_none() {
                        self.sink.span(
                            bi.span,
                            &basis_key,
                            "basis \"choice\" needs a note saying why",
                        );
                    }
                }
            }
        }
        (out_basis, cite, note)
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
            /// Constants this one uses, as indices into `pending`.
            deps: Vec<usize>,
            /// Uses a parameter, so it is not a literal.
            uses_param: bool,
        }
        let base = self.param_count;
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
            let declared = self.declare(&e.key, NameKind::Const(base + idx), e.key_span, &key);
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
                uses_param: false,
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
                    let (basis, cite, note) = self.citation(&mut ct, &key);
                    ct.finish(self.sink);
                    p.basis = basis;
                    p.cite = cite;
                    p.note = note;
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
                    match self.names.map.get(&n) {
                        Some(NameKind::Const(k)) => {
                            let local = k.saturating_sub(base);
                            if !p.deps.contains(&local) {
                                p.deps.push(local);
                            }
                        }
                        Some(NameKind::Param(_)) => p.uses_param = true,
                        _ => {}
                    }
                }
            }
        }
        let literal: Vec<bool> = pending
            .iter()
            .map(|p| p.deps.is_empty() && !p.uses_param)
            .collect();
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
        // Pass 2: check and evaluate in dependency order. The parameters keep
        // their slots before the constants.
        self.names.const_ty.truncate(base);
        self.names
            .const_ty
            .extend(std::iter::repeat_n(None, pending.len()));
        self.consts.truncate(base);
        self.consts.extend(std::iter::repeat_n(0.0, pending.len()));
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
            self.names.const_ty[base + idx] = Some(comp.ty);
            self.consts[base + idx] = v;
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

    /// A key that exists only from schema 2 (card MB-01): `true` when the
    /// file's schema has it, else a located error naming the key and the
    /// file's schema.
    pub(super) fn needs_schema2(&mut self, item: &Item, key: &str) -> bool {
        if self.schema >= 2 {
            return true;
        }
        self.sink.span(
            item.span,
            key,
            format!(
                "needs schema_version 2 (this file is schema_version {})",
                self.schema
            ),
        );
        false
    }

    /// `[frame]`: `extent`, and from schema 2 `convention`
    /// (`"centre-lines"`, the default, or `"stated"`, which needs
    /// `origin_note`; docs/SPEC.md §4.1).
    fn frame(&mut self, item: Option<&Item>) -> (Option<FieldExtent>, FrameConvention) {
        let Some(item) = item else {
            return (None, FrameConvention::CentreLines);
        };
        let Some(mut t) = TableReader::new(item, "frame", self.sink) else {
            return (None, FrameConvention::CentreLines);
        };
        let ext = t.require("extent", self.sink);
        let convention_item = t.get("convention");
        let note_item = t.get("origin_note");
        let mut convention = FrameConvention::CentreLines;
        let conv = convention_item.and_then(|c| {
            if !self.needs_schema2(c, "frame.convention") {
                return None;
            }
            as_choice(
                c,
                "frame.convention",
                &["centre-lines", "stated"],
                self.sink,
            )
            .map(|v| (c, v))
        });
        let note = note_item.and_then(|n| {
            if !self.needs_schema2(n, "frame.origin_note") {
                return None;
            }
            as_text(n, "frame.origin_note", self.sink).map(|v| (n, v.to_owned()))
        });
        match (conv, note) {
            (Some((_, "stated")), Some((_, note))) => {
                convention = FrameConvention::Stated { origin_note: note };
            }
            (Some((c, "stated")), None) => {
                if note_item.is_none() {
                    self.sink.span(
                        c.span,
                        "frame.convention",
                        "convention \"stated\" needs origin_note (where the origin and +x are)",
                    );
                }
            }
            (_, Some((n, _))) => self.sink.span(
                n.span,
                "frame.origin_note",
                "origin_note is only for convention = \"stated\"",
            ),
            _ => {}
        }
        t.finish(self.sink);
        let Some(ext) = ext else {
            return (None, convention);
        };
        let Some(mut et) = TableReader::new(ext, "frame.extent", self.sink) else {
            return (None, convention);
        };
        let x_min = self.length_const(&mut et, "x_min");
        let x_max = self.length_const(&mut et, "x_max");
        let y_min = self.length_const(&mut et, "y_min");
        let y_max = self.length_const(&mut et, "y_max");
        let span = et.span();
        et.finish(self.sink);
        let (Some(x_min), Some(x_max), Some(y_min), Some(y_max)) = (x_min, x_max, y_min, y_max)
        else {
            return (None, convention);
        };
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
        (
            ok.then_some(FieldExtent {
                x_min_m: x_min,
                x_max_m: x_max,
                y_min_m: y_min,
                y_max_m: y_max,
            }),
            convention,
        )
    }

    /// A length constant expression at `key` of `t` (required).
    fn length_at(&mut self, t: &mut TableReader<'_>, key: &str) -> Option<f64> {
        self.length_const(t, key)
    }

    /// A `{ x, y }` point of constant length expressions at `key` of `t`.
    fn const_point(&mut self, t: &mut TableReader<'_>, key: &str) -> Option<SurfacePoint> {
        let path = t.key_path(key);
        let item = t.require(key, self.sink)?;
        let mut pt = TableReader::new(item, &path, self.sink)?;
        let x = self.length_const(&mut pt, "x");
        let y = self.length_const(&mut pt, "y");
        pt.finish(self.sink);
        Some(SurfacePoint::new(x?, y?))
    }

    /// A graphic's optional `wrong_limit` (schema 2; docs/SPEC.md §8.4): a
    /// length constant expression with `1 in <= w <=` the sport's limit.
    /// `Some(None)` when absent, `None` after an error.
    fn graphic_limit(&mut self, t: &mut TableReader<'_>) -> Option<Option<f64>> {
        let Some(item) = t.get("wrong_limit") else {
            return Some(None);
        };
        let key = t.key_path("wrong_limit");
        if !self.needs_schema2(item, &key) {
            return None;
        }
        let (_, w) = self.const_expr(item, &key, Want::Exactly(Ty::Length))?;
        let sport = self.sport_limit_m;
        if !(WRONG_LIMIT_MIN_M..=sport).contains(&w) {
            self.sink.span(
                item.span,
                &key,
                format!(
                    "wrong_limit {w} m is outside [{WRONG_LIMIT_MIN_M} m, {sport} m]: a graphic's limit is at least 1 in and never above the sport's"
                ),
            );
            return None;
        }
        Some(Some(w))
    }

    /// A family's optional `verify` (schema 2, default `true`).
    fn verify(&mut self, t: &mut TableReader<'_>) -> Option<bool> {
        let Some(item) = t.get("verify") else {
            return Some(true);
        };
        let key = t.key_path("verify");
        if !self.needs_schema2(item, &key) {
            return None;
        }
        as_bool(item, &key, self.sink)
    }

    /// `[[plane]]` (schema 2; docs/SPEC.md §4.2, §9.3.1): `id`
    /// (`[a-z0-9_]+`, unique), `base_a`, `base_b` (points), `base_z`
    /// (length), `tilt` (number, radians, `0..=pi/2`), `v_min`, `v_max`
    /// (lengths, min < max), all constant expressions.
    fn planes(&mut self, item: &Item) -> Vec<SurfacePlane> {
        let mut out: Vec<SurfacePlane> = Vec::new();
        let Some(arr) = as_array(item, "plane", self.sink) else {
            return out;
        };
        for (i, it) in arr.iter().enumerate() {
            let path = indexed("plane", i);
            let Some(mut t) = TableReader::new(it, &path, self.sink) else {
                continue;
            };
            let id_item = t.require("id", self.sink);
            let id = id_item
                .and_then(|v| as_str(v, &t.key_path("id"), self.sink).map(|s| (v, s)))
                .and_then(|(v, s)| match PlaneId::new(s) {
                    Some(id) => Some(id),
                    None => {
                        self.sink.span(
                            v.span,
                            &t.key_path("id"),
                            format!(
                                "'{s}' is not a plane id ([a-z0-9_]+, at most {} characters)",
                                crate::field::plane::MAX_PLANE_ID_LEN
                            ),
                        );
                        None
                    }
                });
            let base_a = self.const_point(&mut t, "base_a");
            let base_b = self.const_point(&mut t, "base_b");
            let base_z = self.length_at(&mut t, "base_z");
            let tilt_key = t.key_path("tilt");
            let tilt = t.require("tilt", self.sink).and_then(|v| {
                self.const_expr(v, &tilt_key, Want::Exactly(Ty::Number))
                    .map(|(_, x)| x)
            });
            let v_min = self.length_at(&mut t, "v_min");
            let v_max = self.length_at(&mut t, "v_max");
            t.finish(self.sink);
            let (
                Some(id),
                Some(base_a),
                Some(base_b),
                Some(base_z),
                Some(tilt),
                Some(v_min),
                Some(v_max),
            ) = (id, base_a, base_b, base_z, tilt, v_min, v_max)
            else {
                continue;
            };
            let plane = SurfacePlane {
                id,
                base_a,
                base_b,
                base_z_m: base_z,
                tilt_rad: tilt,
                v_min_m: v_min,
                v_max_m: v_max,
            };
            if let Err(e) = plane.check() {
                self.sink.span(it.span, &path, format!("plane '{id}': {e}"));
                continue;
            }
            if out.iter().any(|p| p.id == id) {
                let span = id_item.map_or(it.span, |v| v.span);
                self.sink.span(
                    span,
                    &join(&path, "id"),
                    format!("plane id '{id}' is already used"),
                );
                continue;
            }
            out.push(plane);
        }
        out
    }

    /// The optional `surface = "<plane id>"` of a family or graphic
    /// (schema 2): ground when absent; a located error when the plane is
    /// not declared. `None` after an error.
    fn surface(&mut self, t: &mut TableReader<'_>) -> Option<SurfaceRef> {
        let Some(item) = t.get("surface") else {
            return Some(SurfaceRef::Ground);
        };
        let key = t.key_path("surface");
        if !self.needs_schema2(item, &key) {
            return None;
        }
        let s = as_str(item, &key, self.sink)?;
        match PlaneId::new(s).filter(|id| self.planes.iter().any(|p| p.id == *id)) {
            Some(id) => Some(SurfaceRef::Plane(id)),
            None => {
                let ids: Vec<String> = self.planes.iter().map(|p| p.id.to_string()).collect();
                self.sink.span(
                    item.span,
                    &key,
                    format!(
                        "no [[plane]] has id '{s}'; declared: {}",
                        if ids.is_empty() {
                            "none".to_owned()
                        } else {
                            ids.join(", ")
                        }
                    ),
                );
                None
            }
        }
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

    /// The optional `image = { id, x_min, x_max, y_min, y_max }` of an area
    /// in a graphics file (docs/SPEC.md §9.5). `Some(None)` when absent,
    /// `None` when present and bad.
    fn area_image(
        &mut self,
        t: &mut TableReader<'_>,
        scope: &Scope<'_>,
        ctx: &GraphicsFileContext,
    ) -> Option<Option<ImageComp>> {
        let Some(item) = t.get("image") else {
            return Some(None);
        };
        let path = t.key_path("image");
        let mut it = TableReader::new(item, &path, self.sink)?;
        let id = it
            .require("id", self.sink)
            .and_then(|v| as_str(v, &join(&path, "id"), self.sink).map(|s| (v, s)))
            .and_then(
                |(v, s)| match ctx.images.iter().find(|(name, _)| name == s) {
                    Some((_, id)) => Some(*id),
                    None => {
                        self.sink.span(
                            v.span,
                            &join(&path, "id"),
                            format!("no [[image]] has id '{s}'"),
                        );
                        None
                    }
                },
            );
        let len = |it: &mut TableReader<'_>, key: &str, this: &mut Self| {
            let k = join(&path, key);
            let item = it.require(key, this.sink)?;
            this.expr(item, &k, scope, Want::Exactly(Ty::Length))
        };
        let x_min = len(&mut it, "x_min", self);
        let x_max = len(&mut it, "x_max", self);
        let y_min = len(&mut it, "y_min", self);
        let y_max = len(&mut it, "y_max", self);
        it.finish(self.sink);
        Some(Some(ImageComp {
            id: id?,
            x_min: x_min?,
            x_max: x_max?,
            y_min: y_min?,
            y_max: y_max?,
            key: path,
        }))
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
            let surface = self.surface(&mut t);
            let verify = self.verify(&mut t);
            let id_span = id_item.map_or(it.span, |v| v.span);
            t.finish(self.sink);
            let (Some(id), Some(label), Some(class), Some(shape), Some(surface), Some(verify)) =
                (id, label, class, shape, surface, verify)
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
                surface,
                verify,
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
        self.var_decl_in(t, name, false)
    }

    /// [`var_decl`](Self::var_decl); with `values_only` the bounds may use
    /// only numbers, units and enumerations (a parameter declaration).
    fn var_decl_in(
        &mut self,
        t: &mut TableReader<'_>,
        name: &str,
        values_only: bool,
    ) -> Option<VarDecl> {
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
            this.const_expr_in(item, &path, Want::Exactly(ty), values_only)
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

    /// `[parameter.<name>]` (docs/SPEC.md §9.3.1): declared and evaluated
    /// before the constants, so constants may use them. Each takes its slot
    /// `Slot::Const(i)` with `i` its position here. The default is checked
    /// against the declaration like a preset value would be.
    fn parameters(&mut self, item: Option<&Item>) -> Vec<ParamDef> {
        let mut out: Vec<ParamDef> = Vec::new();
        let Some(item) = item else { return out };
        let Some(mut pt) = TableReader::new(item, "parameter", self.sink) else {
            return out;
        };
        for e in pt.all() {
            let path = join("parameter", &e.key);
            if !reader::is_ident(&e.key) {
                self.sink.span(
                    e.key_span,
                    &path,
                    format!("'{}' is not an identifier", e.key),
                );
                continue;
            }
            let idx = out.len();
            let declared = self.declare(&e.key, NameKind::Param(idx), e.key_span, &path);
            let Some(mut t) = TableReader::new(&e.value, &path, self.sink) else {
                if declared {
                    self.names.const_ty.push(None);
                    self.consts.push(0.0);
                    out.push(placeholder_param(&e.key, &path, e.value.span));
                }
                continue;
            };
            let decl = self.var_decl_in(&mut t, &e.key, true);
            let default = match (&decl, t.require("default", self.sink)) {
                (Some(d), Some(init)) => {
                    let dkey = t.key_path("default");
                    self.const_expr_in(init, &dkey, Want::Exactly(d.ty), true)
                        .and_then(|(_, v)| match super::rules::check_bounds(d, v) {
                            Ok(()) => Some(v),
                            Err(msg) => {
                                self.sink.span(init.span, &dkey, msg);
                                None
                            }
                        })
                }
                _ => None,
            };
            let (basis, cite, note) = self.citation(&mut t, &path);
            let span = t.span();
            t.finish(self.sink);
            if !declared {
                continue;
            }
            match decl {
                Some(decl) => {
                    self.names.const_ty.push(Some(decl.ty));
                    self.consts.push(default.unwrap_or(0.0));
                    out.push(ParamDef {
                        decl,
                        default: default.unwrap_or(0.0),
                        basis,
                        cite,
                        note,
                        key: path,
                        span,
                    });
                }
                None => {
                    // Keep the slot; the file is rejected anyway.
                    self.names.const_ty.push(None);
                    self.consts.push(0.0);
                    out.push(placeholder_param(&e.key, &path, span));
                }
            }
        }
        self.param_count = out.len();
        out
    }

    /// One parameter value from a preset or an override: a value-only
    /// expression of the parameter's type, within its bounds.
    fn param_value(
        &mut self,
        params: &[ParamDef],
        pidx: usize,
        item: &Item,
        key: &str,
    ) -> Option<f64> {
        let d = params[pidx].decl.clone();
        let (_, v) = self.const_expr_in(item, key, Want::Exactly(d.ty), true)?;
        match super::rules::check_bounds(&d, v) {
            Ok(()) => Some(v),
            Err(msg) => {
                self.sink.span(item.span, key, msg);
                None
            }
        }
    }

    /// `[preset.<name>]` (docs/SPEC.md §9.3.1): every value is checked
    /// against its parameter's declaration whether or not the preset is the
    /// one chosen; a name that is not a parameter is an error.
    fn presets(&mut self, item: Option<&Item>, params: &[ParamDef]) -> Vec<PresetDef> {
        let mut out: Vec<PresetDef> = Vec::new();
        let Some(item) = item else { return out };
        let Some(mut pt) = TableReader::new(item, "preset", self.sink) else {
            return out;
        };
        for e in pt.all() {
            let path = join("preset", &e.key);
            if !reader::is_slug(&e.key) {
                self.sink.span(
                    e.key_span,
                    &path,
                    format!("'{}' is not a valid preset name ([a-z0-9-]+)", e.key),
                );
                continue;
            }
            if out.iter().any(|p: &PresetDef| p.name == e.key) {
                self.sink.span(
                    e.key_span,
                    &path,
                    format!("preset '{}' is declared twice", e.key),
                );
                continue;
            }
            let Some(mut t) = TableReader::new(&e.value, &path, self.sink) else {
                continue;
            };
            let mut values = Vec::new();
            for v in t.all() {
                let vkey = join(&path, &v.key);
                let Some(pidx) = params.iter().position(|p| p.decl.name == v.key) else {
                    let names: Vec<&str> = params.iter().map(|p| p.decl.name.as_str()).collect();
                    self.sink.span(
                        v.key_span,
                        &vkey,
                        format!(
                            "'{}' is not a parameter; declared: {}",
                            v.key,
                            if names.is_empty() {
                                "none".to_owned()
                            } else {
                                names.join(", ")
                            }
                        ),
                    );
                    continue;
                };
                if let Some(val) = self.param_value(params, pidx, &v.value, &vkey) {
                    values.push((pidx, val));
                }
            }
            t.finish(self.sink);
            out.push(PresetDef {
                name: e.key.clone(),
                values,
            });
        }
        out
    }

    /// Applies the chosen preset and then the overrides to the parameter
    /// slots, in that order, and returns where each parameter's value came
    /// from. Reported at the `[parameter]` table (or the file head when there
    /// is none), since the request comes from outside the file.
    fn apply_options(
        &mut self,
        options: &LoadOptions,
        params: &[ParamDef],
        presets: &[PresetDef],
        at: Span,
    ) -> (Vec<ParameterSource>, Option<String>) {
        let mut set_by = vec![ParameterSource::Default; params.len()];
        let mut chosen = None;
        match (&options.preset, presets.is_empty()) {
            (None, true) => {}
            (None, false) => {
                let names: Vec<&str> = presets.iter().map(|p| p.name.as_str()).collect();
                self.sink.span(
                    at,
                    "preset",
                    format!(
                        "this sport has presets; load it with one of: {}",
                        names.join(", ")
                    ),
                );
            }
            (Some(want), true) => {
                self.sink.span(
                    at,
                    "preset",
                    format!("preset '{want}' requested, but this sport declares no presets"),
                );
            }
            (Some(want), false) => match presets.iter().find(|p| &p.name == want) {
                Some(p) => {
                    for &(pidx, v) in &p.values {
                        self.consts[pidx] = v;
                        set_by[pidx] = ParameterSource::Preset;
                    }
                    chosen = Some(p.name.clone());
                }
                None => {
                    let names: Vec<&str> = presets.iter().map(|p| p.name.as_str()).collect();
                    self.sink.span(
                        at,
                        "preset",
                        format!(
                            "unknown preset '{want}'; this sport has: {}",
                            names.join(", ")
                        ),
                    );
                }
            },
        }
        for (name, text) in &options.overrides {
            let key = format!("param.{name}");
            let Some(pidx) = params.iter().position(|p| p.decl.name == *name) else {
                let names: Vec<&str> = params.iter().map(|p| p.decl.name.as_str()).collect();
                self.sink.span(
                    at,
                    &key,
                    format!(
                        "'{name}' is not a parameter of this sport; declared: {}",
                        if names.is_empty() {
                            "none".to_owned()
                        } else {
                            names.join(", ")
                        }
                    ),
                );
                continue;
            };
            // The override text is parsed like a file value, but it has no
            // span in the file: report at the parameter's declaration.
            let span = params[pidx].span;
            let item = Item {
                node: TNode::Str(text.clone()),
                span,
            };
            if let Some(v) = self.param_value(params, pidx, &item, &key) {
                self.consts[pidx] = v;
                set_by[pidx] = ParameterSource::Override;
            }
        }
        (set_by, chosen)
    }

    /// `[gate] wrong_limit` (docs/SPEC.md §8.4, §9.3.1; D-031 d): a length
    /// expression over constants and parameters, within
    /// `[WRONG_LIMIT_MIN_M, WRONG_LIMIT_MAX_M]`; `WRONG_LINE_LIMIT_M` (6 in)
    /// when the table is absent. Read after the constants.
    fn gate(&mut self, item: Option<&Item>) -> f64 {
        let Some(item) = item else {
            return WRONG_LINE_LIMIT_M;
        };
        let Some(mut t) = TableReader::new(item, "gate", self.sink) else {
            return WRONG_LINE_LIMIT_M;
        };
        let key = t.key_path("wrong_limit");
        let limit = t.require("wrong_limit", self.sink).and_then(|v| {
            let (_, w) = self.const_expr(v, &key, Want::Exactly(Ty::Length))?;
            if !(WRONG_LIMIT_MIN_M..=WRONG_LIMIT_MAX_M).contains(&w) {
                self.sink.span(
                    v.span,
                    &key,
                    format!(
                        "wrong_limit {w} m is outside [{WRONG_LIMIT_MIN_M} m, {WRONG_LIMIT_MAX_M} m] (1 in to 12 in)"
                    ),
                );
                return None;
            }
            Some(w)
        });
        t.finish(self.sink);
        limit.unwrap_or(WRONG_LINE_LIMIT_M)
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

    pub(super) fn graphics(
        &mut self,
        item: Option<&Item>,
        mode: &GraphicsMode<'_>,
    ) -> Vec<GraphicTemplate> {
        let mut out: Vec<GraphicTemplate> = Vec::new();
        let Some(item) = item else { return out };
        let Some(arr) = as_array(item, "graphic", self.sink) else {
            return out;
        };
        let names = self.names.clone();
        let scope = match mode {
            GraphicsMode::Sport => Scope::rules(&names),
            GraphicsMode::File(_) => Scope::constants(&names),
        };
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
            let plane_item = t.get("plane");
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
            let visible = t.require("visible", self.sink).and_then(|v| match mode {
                GraphicsMode::Sport => {
                    self.expr(v, &t.key_path("visible"), &scope, Want::Exactly(Ty::Bool))
                }
                // A graphics file has no state: `visible` is a literal.
                GraphicsMode::File(_) => as_bool(v, &t.key_path("visible"), self.sink).map(|b| {
                    Comp::synthetic(
                        Node::Lit(if b { 1.0 } else { 0.0 }),
                        Ty::Bool,
                        &t.key_path("visible"),
                        v.span,
                    )
                }),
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
                let key = t.key_path("shape");
                let k = as_choice(v, &key, &["stripe", "area", "arc", "outline"], self.sink)?;
                (k != "outline" || self.needs_schema2(v, &key)).then_some(k)
            });
            let shape = match shape_kind {
                Some("outline") => {
                    let vertices = self.vertices(&mut t, &scope);
                    let width = self.length_opt(&mut t, "width", &scope);
                    match (vertices, width) {
                        (Some(vertices), Some(width)) => {
                            Some(TemplateShape::Outline(Box::new(OutlineTemplate {
                                vertices,
                                width,
                            })))
                        }
                        _ => None,
                    }
                }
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
                Some(_) => {
                    let vertices = self.vertices(&mut t, &scope);
                    let image = match mode {
                        GraphicsMode::Sport => Some(None),
                        GraphicsMode::File(ctx) => self.area_image(&mut t, &scope, ctx),
                    };
                    match (vertices, image) {
                        (Some(vertices), Some(image)) => Some(TemplateShape::Area {
                            vertices,
                            image: image.map(Box::new),
                        }),
                        _ => None,
                    }
                }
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
            let surface = self.surface(&mut t);
            // Matte on surface planes is not built (SPEC §21.6, card MB-08):
            // a graphic on a plane is drawn over everything until it is.
            let plane = match (surface, plane, plane_item) {
                (Some(SurfaceRef::Plane(_)), Some(Plane::UnderForeground), Some(v)) => {
                    self.sink.span(
                        v.span,
                        &t.key_path("plane"),
                        "matte on surface planes is not built yet (SPEC §21.6, card MB-08): a graphic on a plane must be plane = \"over_all\"",
                    );
                    None
                }
                (_, p, _) => p,
            };
            let wrong_limit = self.graphic_limit(&mut t);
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
            if let GraphicsMode::File(ctx) = mode {
                if let Some((_, taken)) = ctx.sport_graphics.iter().find(|(sid, _)| *sid == id) {
                    let span = id_item.map_or(it.span, |v| v.span);
                    self.sink.span(
                        span,
                        &join(&path, "id"),
                        format!("graphic id {} is the sport's rule graphic '{taken}'", id.0),
                    );
                    continue;
                }
                if ctx.sport_graphics.iter().any(|(_, n)| *n == name) {
                    let span = name_item.map_or(it.span, |v| v.span);
                    self.sink.span(
                        span,
                        &join(&path, "name"),
                        format!("graphic name '{name}' is one of the sport's rule graphics"),
                    );
                    continue;
                }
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
                Some(surface),
                Some(wrong_limit_m),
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
                surface,
                wrong_limit,
            )
            else {
                continue;
            };
            out.push(GraphicTemplate {
                id,
                name,
                key: path.clone(),
                span: it.span,
                plane,
                surface,
                wrong_limit_m,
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

fn placeholder_param(name: &str, key: &str, span: Span) -> ParamDef {
    ParamDef {
        decl: placeholder_state(name).var,
        default: 0.0,
        basis: None,
        cite: None,
        note: None,
        key: key.to_owned(),
        span,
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

fn load_inner(sink: &mut Sink<'_>, options: &LoadOptions) -> Option<SportDefinition> {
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
    let schema = read_schema_version(&mut top, sink);
    let version_ok = schema.is_some();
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
        param_count: 0,
        sources: Vec::new(),
        schema: schema.unwrap_or(SCHEMA_VERSION),
        planes: Vec::new(),
        sport_limit_m: WRONG_LINE_LIMIT_M,
    };
    ld.sources = ld.sources(top.get("source"));
    let units = ld.units(top.get("units"));
    let enums = ld.enums(top.get("enums"));
    ld.names.enums = enums.clone();
    // Parameters take their values (default, preset, overrides) before the
    // constants are evaluated, so a constant may use a parameter.
    let param_item = top.get("parameter");
    let params = ld.parameters(param_item);
    let presets = ld.presets(top.get("preset"), &params);
    let options_at = param_item.map_or(Span::default(), |i| i.span);
    let (set_by, chosen_preset) = ld.apply_options(options, &params, &presets, options_at);
    let param_values: Vec<f64> = ld.consts[..params.len()].to_vec();
    let constants = ld.constants(top.get("constants"));
    let wrong_limit_m = ld.gate(top.get("gate"));
    ld.sport_limit_m = wrong_limit_m;
    let frame_item = top.require("frame", ld.sink);
    let (extent, frame) = ld.frame(frame_item);
    if let Some(item) = top.get("plane")
        && ld.needs_schema2(item, "plane")
    {
        ld.planes = ld.planes(item);
    }
    let families = ld.families(top.get("family"));
    let state = ld.state(top.get("state"));
    let derived = ld.derived(top.get("derived"));
    let graphics = ld.graphics(top.get("graphic"), &GraphicsMode::Sport);
    let actions = ld.actions(top.get("action"), &state);
    top.finish(ld.sink);

    // Layout: generate the markings once every expression is checked. A
    // family on a plane is laid out in the plane's (u, v) and checked
    // against the plane's extent; its markings are kept apart from the
    // ground's (`FieldModel::plane_markings`).
    let mut markings = Vec::new();
    let mut plane_markings = Vec::new();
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
            let (bounds, out) = match f.surface {
                SurfaceRef::Ground => (layout::Bounds::Ground(extent), &mut markings),
                SurfaceRef::Plane(id) => match ld.planes.iter().find(|p| p.id == id) {
                    Some(p) => (layout::Bounds::Plane(p.extent(), id), &mut plane_markings),
                    // Reported when the family was read.
                    None => continue,
                },
            };
            let before = out.len();
            layout::generate(f, &ld.consts, &bounds, ld.sink, out, &mut seen);
            family_infos.push(FamilyInfo {
                id: f.id.clone(),
                label: f.label.clone(),
                class: f.class,
                markings: out.len() - before,
                surface: f.surface,
                verify: f.verify,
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
    let param_infos: Vec<ParameterInfo> = params
        .iter()
        .zip(&param_values)
        .zip(&set_by)
        .map(|((p, &v), &set_by)| {
            let ty = p.decl.ty;
            ParameterInfo {
                name: p.decl.name.clone(),
                ty: super::value_of(&enums, ty, 0.0).value_type(),
                integer: p.decl.integer,
                min: p.decl.min.map(|m| super::value_of(&enums, ty, m)),
                max: p.decl.max.map(|m| super::value_of(&enums, ty, m)),
                default: super::value_of(&enums, ty, p.default),
                value: super::value_of(&enums, ty, v),
                set_by,
                basis: p.basis,
                cite: p.cite.clone(),
                note: p.note.clone(),
            }
        })
        .collect();
    let preset_infos: Vec<PresetInfo> = presets
        .iter()
        .map(|p| PresetInfo {
            name: p.name.clone(),
            values: p
                .values
                .iter()
                .map(|&(i, v)| {
                    let d = &params[i].decl;
                    (d.name.clone(), super::value_of(&enums, d.ty, v))
                })
                .collect(),
        })
        .collect();

    let (Some(id), Some(name), Some(extent), Some(schema)) = (id, name, extent, schema) else {
        return None;
    };
    let def = SportDefinition {
        id,
        name,
        description,
        schema_version: schema,
        frame,
        sources: ld.sources,
        units,
        enums,
        parameters: param_infos,
        presets: preset_infos,
        preset: chosen_preset,
        constants: const_infos,
        const_values: ld.consts.clone(),
        wrong_limit_m,
        extent,
        planes: ld.planes.clone(),
        families: family_infos,
        markings,
        plane_markings,
        state,
        derived,
        derived_order,
        graphics,
        actions,
    };
    // Rule graphics on planes must stay on their plane over the declared
    // state range (docs/SPEC.md §9.3.1), once everything else is clean.
    if ld.sink.is_clean() {
        def.check_plane_graphics(ld.sink);
    }
    Some(def)
}

/// `schema_version` of a sport or graphics file: one of
/// [`READ_SCHEMA_VERSIONS`], else a located error (`None`).
pub(super) fn read_schema_version(top: &mut TableReader<'_>, sink: &mut Sink<'_>) -> Option<u32> {
    let v = top.require("schema_version", sink)?;
    match &v.node {
        TNode::Int(n) => match READ_SCHEMA_VERSIONS
            .iter()
            .copied()
            .find(|r| i64::from(*r) == *n)
        {
            Some(r) => Some(r),
            None => {
                sink.span(
                    v.span,
                    "schema_version",
                    format!("unsupported schema_version {n} (this build reads 1 and 2)"),
                );
                None
            }
        },
        other => {
            sink.span(
                v.span,
                "schema_version",
                format!("expected an integer, found {}", other.type_name()),
            );
            None
        }
    }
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
