//! Sport definitions as data (docs/SPEC.md §9.2, §9.3; brief §2.6 "one
//! engine"): the TOML sport-file format, its loader and validator, the typed
//! pure expression language, and the runtime that turns game state into
//! field markings, derived values and rule graphics.
//!
//! Nothing in this module names a sport. The football presets live in
//! `data/sports/*.toml`; the toy sport for T-ONE-ENGINE is
//! `data/sports/toy.toml`. Loading is [`SportDefinition::from_toml_str`];
//! every problem in a file is reported as a [`LoadError`] with its line,
//! column and TOML key.
//!
//! Implemented by card M1-03. The `toml` crate is used inside the loader
//! only; no third-party type appears in a public item (docs/SPEC.md §16).

mod def;
mod error;
mod expr;
pub mod graphics;
mod layout;
mod load;
pub(crate) mod planes;
mod reader;
mod rules;
mod tree;

#[cfg(test)]
mod tests;

// The court file's tests (card M2-10) run under `sport::basketball::`, the
// docs/PLAN.md Prove filter; the file lives under `tests/`, which
// `lint-sport` skips, and may name the sport.
#[cfg(test)]
#[path = "tests/basketball.rs"]
mod basketball;

// The baseball file's tests (card MB-02) run under `sport::baseball::` in
// the same way.
#[cfg(test)]
#[path = "tests/baseball.rs"]
mod baseball;

use std::collections::BTreeSet;
use std::fmt;

pub use error::{LoadError, LoadErrors};
pub use expr::eval::EvalError;
pub use rules::{ActionError, StateError};

use crate::field::{
    FieldExtent, FieldModel, Marking, MarkingClass, PlaneId, SurfaceModel, SurfacePlane, SurfaceRef,
};
use crate::scene::GraphicId;

/// The newest sport-file schema (`schema_version`): 2 adds surface planes,
/// the frame convention, `surface`, `verify`, the outline shape and
/// per-graphic limits (card MB-01, docs/SPEC.md §9.3.1).
pub const SCHEMA_VERSION: u32 = 2;
/// Every schema this build reads. A schema-1 file loads exactly as before
/// (golden digests, `sport/tests/golden.rs`); a schema-2 key in it is a
/// located error naming the key.
pub const READ_SCHEMA_VERSIONS: [u32; 2] = [1, 2];

/// Where the field frame's origin and `+x` are (`[frame] convention`,
/// docs/SPEC.md §4.1).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum FrameConvention {
    /// The default: origin where the two centre lines cross, `+x` along
    /// the length, the reference sideline on `-y` (recorded per venue).
    #[default]
    CentreLines,
    /// The sport file fixes the origin and `+x`; `origin_note` says where
    /// (prose). A venue then records no reference-sideline choice.
    Stated { origin_note: String },
}

/// A rule book or other source a constant cites (`[[source]]`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    pub edition: String,
    pub url: Option<String>,
}

/// Where a constant's value comes from (docs/SPEC.md §9.3 "basis").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Basis {
    /// Stated by the cited rule.
    Documented,
    /// Read from a diagram, derived by arithmetic, or chosen where the rule
    /// is silent; replaced by the venue survey where it matters.
    Inferred,
    /// A presentation or engineering choice, not a rule-book value.
    Choice,
}

impl fmt::Display for Basis {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Basis::Documented => "documented",
            Basis::Inferred => "inferred",
            Basis::Choice => "choice",
        })
    }
}

/// A rule reference: the source id and the rule number within it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Citation {
    pub source: String,
    pub rule: String,
}

/// One `[constants]` entry after evaluation.
#[derive(Clone, Debug, PartialEq)]
pub struct ConstantInfo {
    pub name: String,
    pub value: Value,
    /// `None` for a constant computed from other constants.
    pub basis: Option<Basis>,
    pub cite: Option<Citation>,
    pub note: Option<String>,
    /// References no other constant.
    pub literal: bool,
}

/// One `[[family]]` and how many markings it produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FamilyInfo {
    pub id: String,
    pub label: String,
    pub class: MarkingClass,
    pub markings: usize,
    /// Ground or the plane the family is on.
    pub surface: SurfaceRef,
    /// `false`: calibration only, never the live verifier.
    pub verify: bool,
}

/// The type of a state variable, parameter or value.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum ValueType {
    Number,
    Length,
    Bool,
    /// The enumeration's name.
    Enum(String),
}

impl fmt::Display for ValueType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ValueType::Number => f.write_str("a number"),
            ValueType::Length => f.write_str("a length"),
            ValueType::Bool => f.write_str("a bool"),
            ValueType::Enum(n) => write!(f, "enumeration {n}"),
        }
    }
}

/// A runtime value. Lengths are metres.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Number(f64),
    Length(f64),
    Bool(bool),
    Enum(EnumValue),
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::Number(v) => write!(f, "{v}"),
            Value::Length(v) => write!(f, "{v} m"),
            Value::Bool(b) => write!(f, "{b}"),
            Value::Enum(e) => write!(f, "{}.{}", e.ty, e.variant),
        }
    }
}

/// A variant of a sport's enumeration, by name.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct EnumValue {
    pub ty: String,
    pub variant: String,
}

/// A parameter of an action.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub name: String,
    pub ty: ValueType,
    pub integer: bool,
    pub min: Option<Value>,
    pub max: Option<Value>,
}

/// Where a sport parameter's loaded value came from (docs/SPEC.md §9.3.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ParameterSource {
    /// The declaration's `default`.
    Default,
    /// The chosen preset.
    Preset,
    /// A venue-file or command-line override ([`LoadOptions::overrides`]).
    Override,
}

impl fmt::Display for ParameterSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ParameterSource::Default => "default",
            ParameterSource::Preset => "preset",
            ParameterSource::Override => "override",
        })
    }
}

/// One `[parameter.<name>]` (docs/SPEC.md §9.3.1, D-031 a2) with the value
/// it took in this load.
#[derive(Clone, Debug, PartialEq)]
pub struct ParameterInfo {
    pub name: String,
    pub ty: ValueType,
    pub integer: bool,
    pub min: Option<Value>,
    pub max: Option<Value>,
    /// The declaration's `default`.
    pub default: Value,
    /// The value in force after the preset and the overrides.
    pub value: Value,
    pub set_by: ParameterSource,
    pub basis: Option<Basis>,
    pub cite: Option<Citation>,
    pub note: Option<String>,
}

/// One `[preset.<name>]`: the parameter values it sets, in file order.
#[derive(Clone, Debug, PartialEq)]
pub struct PresetInfo {
    pub name: String,
    pub values: Vec<(String, Value)>,
}

/// How a sport file is loaded (docs/SPEC.md §9.3.1 `[preset.<name>]`,
/// `[parameter.<name>]`): which preset, and which parameter overrides.
///
/// A file with presets must be loaded with one; a file without presets
/// with none. `overrides` are `(parameter name, value expression)` pairs
/// applied in order after the preset: a venue file's values first, then
/// `--param name=value` from the command line, so a later entry for the same
/// name replaces an earlier one. Every value, replaced or not, is checked
/// against the parameter's declaration; the expression may use only
/// numbers, units and enumerations (`"94 ft"`, `"true"`, `"rules.a"`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LoadOptions {
    pub preset: Option<String>,
    pub overrides: Vec<(String, String)>,
}

impl LoadOptions {
    pub fn preset(name: &str) -> Self {
        LoadOptions {
            preset: Some(name.to_owned()),
            overrides: Vec::new(),
        }
    }

    /// Adds `name = value` after the overrides already listed.
    pub fn with_override(mut self, name: &str, value: &str) -> Self {
        self.overrides.push((name.to_owned(), value.to_owned()));
        self
    }
}

/// An operator action: a named state transition with typed parameters.
#[derive(Clone, Debug, PartialEq)]
pub struct ActionInfo {
    pub name: String,
    pub params: Vec<ParamInfo>,
}

/// The game state: every state variable's value, in declaration order.
/// Made only by [`SportDefinition::initial_state`], [`SportDefinition::with_value`]
/// and [`SportDefinition::apply`], so it always satisfies the declarations.
#[derive(Clone, Debug, PartialEq)]
pub struct GameState {
    vars: Vec<(String, Value)>,
}

impl GameState {
    pub fn get(&self, name: &str) -> Option<&Value> {
        self.vars.iter().find(|(n, _)| n == name).map(|(_, v)| v)
    }

    /// `(name, value)` pairs in declaration order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.vars.iter().map(|(n, v)| (n.as_str(), v))
    }

    pub fn len(&self) -> usize {
        self.vars.len()
    }

    pub fn is_empty(&self) -> bool {
        self.vars.is_empty()
    }
}

/// A graphic template that could not be evaluated for the current state. It
/// is left out of the scene (fail closed, brief §2.1).
#[derive(Clone, Debug, PartialEq)]
pub struct GraphicFailure {
    pub id: GraphicId,
    pub name: String,
    pub message: String,
}

/// The rule graphics for one game state.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphicsBuild {
    /// Visible graphics, in template order, with `taken` set from the
    /// caller's set.
    pub graphics: Vec<crate::scene::Graphic>,
    /// Templates omitted because an expression failed or a value was out of
    /// range. Invisible templates are not failures.
    pub failures: Vec<GraphicFailure>,
}

/// A loaded, validated sport file.
#[derive(Clone, Debug, PartialEq)]
pub struct SportDefinition {
    id: String,
    name: String,
    description: Option<String>,
    /// The file's `schema_version`.
    schema_version: u32,
    frame: FrameConvention,
    sources: Vec<Source>,
    units: Vec<(String, f64)>,
    enums: Vec<expr::check::EnumDecl>,
    /// `[parameter.*]` with the values of this load; they occupy the first
    /// `parameters.len()` entries of `const_values`.
    parameters: Vec<ParameterInfo>,
    presets: Vec<PresetInfo>,
    /// The preset this load used, if the file has presets.
    preset: Option<String>,
    constants: Vec<ConstantInfo>,
    /// Parameter values, then constant values, by `Slot::Const` index.
    const_values: Vec<f64>,
    /// `[gate] wrong_limit` in metres, or `WRONG_LINE_LIMIT_M` when the file
    /// sets none (docs/SPEC.md §8.4, §9.3.1; D-031 d).
    wrong_limit_m: f64,
    extent: FieldExtent,
    planes: Vec<SurfacePlane>,
    families: Vec<FamilyInfo>,
    /// Ground markings only.
    markings: Vec<Marking>,
    /// Markings on planes, in plane coordinates.
    plane_markings: Vec<Marking>,
    state: Vec<def::StateDecl>,
    derived: Vec<def::DerivedDef>,
    /// Derived indices in dependency order.
    derived_order: Vec<usize>,
    graphics: Vec<def::GraphicTemplate>,
    actions: Vec<def::ActionDef>,
}

impl SportDefinition {
    /// Parses and validates a sport file with no preset and no overrides
    /// (`LoadOptions::default()`); a file that declares presets is an error
    /// here, naming them. `origin` (normally the file path) is used only in
    /// error messages.
    pub fn from_toml_str(origin: &str, text: &str) -> Result<SportDefinition, LoadErrors> {
        load::load(origin, text, &LoadOptions::default())
    }

    /// Parses and validates a sport file with a preset and parameter
    /// overrides (docs/SPEC.md §9.3.1). Every preset in the file and every
    /// override is checked against the parameter declarations, whether or
    /// not it is the one in force.
    pub fn from_toml_str_with(
        origin: &str,
        text: &str,
        options: &LoadOptions,
    ) -> Result<SportDefinition, LoadErrors> {
        load::load(origin, text, options)
    }

    /// A definition with nothing in it; only used where a value is needed
    /// after errors made the real one unreachable.
    pub(crate) fn empty() -> Self {
        SportDefinition {
            id: String::new(),
            name: String::new(),
            description: None,
            schema_version: SCHEMA_VERSION,
            frame: FrameConvention::CentreLines,
            sources: Vec::new(),
            units: Vec::new(),
            enums: Vec::new(),
            parameters: Vec::new(),
            presets: Vec::new(),
            preset: None,
            constants: Vec::new(),
            const_values: Vec::new(),
            wrong_limit_m: crate::gate::WRONG_LINE_LIMIT_M,
            extent: FieldExtent {
                x_min_m: 0.0,
                x_max_m: 0.0,
                y_min_m: 0.0,
                y_max_m: 0.0,
            },
            planes: Vec::new(),
            families: Vec::new(),
            markings: Vec::new(),
            plane_markings: Vec::new(),
            state: Vec::new(),
            derived: Vec::new(),
            derived_order: Vec::new(),
            graphics: Vec::new(),
            actions: Vec::new(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    /// The file's `schema_version` (1 or 2).
    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    /// `[frame] convention` (docs/SPEC.md §4.1).
    pub fn frame_convention(&self) -> &FrameConvention {
        &self.frame
    }

    /// The `[[plane]]` entries, in file order (docs/SPEC.md §4.2).
    pub fn planes(&self) -> &[SurfacePlane] {
        &self.planes
    }

    /// The plane with this id.
    pub fn plane(&self, id: &PlaneId) -> Option<&SurfacePlane> {
        self.planes.iter().find(|p| p.id == *id)
    }

    /// The markings on surface planes, in plane coordinates; never part of
    /// [`markings`](Self::markings).
    pub fn plane_markings(&self) -> &[Marking] {
        &self.plane_markings
    }

    /// The `[[source]]` entries.
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }

    /// `[units]`: name and metres per unit, in declaration order.
    pub fn units(&self) -> &[(String, f64)] {
        &self.units
    }

    /// Enumeration types: name and variants, in declaration order.
    pub fn enums(&self) -> impl Iterator<Item = (&str, &[String])> {
        self.enums
            .iter()
            .map(|e| (e.name.as_str(), e.variants.as_slice()))
    }

    /// Every constant with its evaluated value and citation. Parameters are
    /// not listed here; see [`parameters`](Self::parameters).
    pub fn constants(&self) -> &[ConstantInfo] {
        &self.constants
    }

    /// Every `[parameter.<name>]`, in declaration order, with the value this
    /// load gave it.
    pub fn parameters(&self) -> &[ParameterInfo] {
        &self.parameters
    }

    /// Every `[preset.<name>]`, in file order.
    pub fn presets(&self) -> &[PresetInfo] {
        &self.presets
    }

    /// The preset this load used; `None` for a file without presets.
    pub fn preset(&self) -> Option<&str> {
        self.preset.as_deref()
    }

    /// The sport's wrong-graphic limit in metres (`[gate] wrong_limit`, or
    /// [`WRONG_LINE_LIMIT_M`](crate::gate::WRONG_LINE_LIMIT_M) when the file
    /// sets none): no aired frame may show a field graphic farther than this
    /// from where it belongs (docs/SPEC.md §8.1, D-031 d).
    pub fn wrong_limit_m(&self) -> f64 {
        self.wrong_limit_m
    }

    /// The gate thresholds for this sport:
    /// [`GateThresholds::for_limit`](crate::gate::GateThresholds::for_limit)
    /// of [`wrong_limit_m`](Self::wrong_limit_m) (docs/SPEC.md §8.4).
    pub fn gate_thresholds(&self) -> crate::gate::GateThresholds {
        crate::gate::GateThresholds::for_limit(self.wrong_limit_m)
    }

    /// The marking families, with how many markings each produced.
    pub fn families(&self) -> &[FamilyInfo] {
        &self.families
    }

    /// The nominal layout on the ground: every marking the ground families
    /// generate. Markings on planes are [`plane_markings`](Self::plane_markings).
    pub fn markings(&self) -> &[Marking] {
        &self.markings
    }

    pub fn extent(&self) -> FieldExtent {
        self.extent
    }

    /// The nominal `FieldModel`: the sport's layout on the given surface.
    /// Venue corrections arrive with the venue file (card M2-03); `sport`
    /// is [`id`](Self::id).
    pub fn field_model(&self, surface: SurfaceModel, venue_revision: u64) -> FieldModel {
        FieldModel {
            sport: self.id.clone(),
            venue_revision,
            extent: self.extent,
            surface,
            markings: self.markings.clone(),
            planes: self.planes.clone(),
            plane_markings: self.plane_markings.clone(),
        }
    }

    /// State variable names in declaration order.
    pub fn state_names(&self) -> impl Iterator<Item = &str> {
        self.state.iter().map(|d| d.var.name.as_str())
    }

    /// Every variable at its declared `initial`.
    pub fn initial_state(&self) -> GameState {
        self.make_state(&self.initial_values())
    }

    /// `state` with one variable replaced, after the type, range and
    /// integer checks of its declaration.
    pub fn with_value(
        &self,
        state: &GameState,
        name: &str,
        v: Value,
    ) -> Result<GameState, StateError> {
        self.set_value(state, name, v)
    }

    /// Derived value names in declaration order.
    pub fn derived_names(&self) -> impl Iterator<Item = &str> {
        self.derived.iter().map(|d| d.name.as_str())
    }

    /// Evaluates one derived value for `state`.
    pub fn derived(&self, state: &GameState, name: &str) -> Result<Value, EvalError> {
        self.derived_value(state, name)
    }

    /// The operator actions.
    pub fn actions(&self) -> impl Iterator<Item = ActionInfo> + '_ {
        self.actions.iter().map(|a| ActionInfo {
            name: a.name.clone(),
            params: a
                .params
                .iter()
                .map(|p| ParamInfo {
                    name: p.name.clone(),
                    ty: self.value_type(p.ty),
                    integer: p.integer,
                    min: p.min.map(|v| self.to_value(p.ty, v)),
                    max: p.max.map(|v| self.to_value(p.ty, v)),
                })
                .collect(),
        })
    }

    /// Applies an action: parameters are checked, `require` is evaluated,
    /// every right-hand side is evaluated against the old state and the
    /// results are applied together after passing the declarations. On any
    /// error the state is unchanged.
    pub fn apply(
        &self,
        state: &GameState,
        action: &str,
        args: &[(&str, Value)],
    ) -> Result<GameState, ActionError> {
        self.apply_action(state, action, args)
    }

    /// The `[[graphic]]` templates: id and name.
    pub fn graphic_templates(&self) -> impl Iterator<Item = (GraphicId, &str)> {
        self.graphics.iter().map(|g| (g.id, g.name.as_str()))
    }

    /// The rule graphics for `state`. A template whose `visible` is false
    /// is omitted; one whose expressions fail or whose style values are out
    /// of range is omitted and listed in `failures`. `taken` marks the
    /// graphics the operator has taken.
    pub fn graphics(&self, state: &GameState, taken: &BTreeSet<GraphicId>) -> GraphicsBuild {
        self.build_graphics(state, taken)
    }
}

/// Test-only entry points that run a standalone expression through the real
/// parser, checker and evaluator in the scope of derived values (constants,
/// state and derived values visible).
#[cfg(test)]
impl SportDefinition {
    /// `Err` is `(byte offset, message)` of the first syntax or type error.
    pub(crate) fn compile_for_test(&self, src: &str) -> Result<def::Comp, (usize, String)> {
        let mut names = expr::check::Names::with_loop_vars();
        for (u, m) in &self.units {
            let _ = names.declare(u, expr::check::NameKind::Unit(*m));
        }
        for (i, e) in self.enums.iter().enumerate() {
            let _ = names.declare(&e.name, expr::check::NameKind::EnumType(i));
        }
        names.enums = self.enums.clone();
        let base = self.parameters.len();
        for (i, p) in self.parameters.iter().enumerate() {
            let _ = names.declare(&p.name, expr::check::NameKind::Param(i));
            names.const_ty.push(Some(self.ty_of_value(&p.value)));
        }
        for (i, c) in self.constants.iter().enumerate() {
            let _ = names.declare(&c.name, expr::check::NameKind::Const(base + i));
            names.const_ty.push(Some(self.ty_of_value(&c.value)));
        }
        for (i, s) in self.state.iter().enumerate() {
            let _ = names.declare(&s.var.name, expr::check::NameKind::State(i));
            names.state_ty.push(Some(s.var.ty));
        }
        for (i, d) in self.derived.iter().enumerate() {
            let _ = names.declare(&d.name, expr::check::NameKind::Derived(i));
            names.derived_ty.push(Some(d.comp.ty));
        }
        let ast = expr::parser::parse(src).map_err(|e| (e.offset, e.message))?;
        let scope = expr::check::Scope::rules(&names);
        match expr::check::check(&ast, &scope, src) {
            Ok(c) => Ok(def::Comp::from_compiled(
                c,
                "test",
                src,
                error::Span::default(),
                false,
            )),
            Err(expr::check::CheckFail::At(o, m)) => Err((o, m)),
            Err(expr::check::CheckFail::Poisoned) => Err((0, "poisoned".into())),
        }
    }

    pub(crate) fn eval_for_test(
        &self,
        comp: &def::Comp,
        state: &GameState,
    ) -> Result<Value, EvalError> {
        let values = self.state_vec(state).map_err(|_| EvalError::ForeignState)?;
        let derived = self.eval_derived(&values);
        let env = expr::eval::Env {
            consts: &self.const_values,
            state: &values,
            derived: &derived,
            ..expr::eval::Env::EMPTY
        };
        let v = expr::eval::eval(&comp.node, &env, &comp.key)?;
        Ok(self.to_value(comp.ty, v))
    }

    pub(crate) fn ty_for_test(comp: &def::Comp) -> ValueType {
        match comp.ty {
            expr::Ty::Number => ValueType::Number,
            expr::Ty::Length => ValueType::Length,
            expr::Ty::Bool => ValueType::Bool,
            expr::Ty::Enum(_) => ValueType::Enum(String::new()),
        }
    }

    fn ty_of_value(&self, v: &Value) -> expr::Ty {
        match v {
            Value::Number(_) => expr::Ty::Number,
            Value::Length(_) => expr::Ty::Length,
            Value::Bool(_) => expr::Ty::Bool,
            Value::Enum(e) => {
                expr::Ty::Enum(self.enums.iter().position(|d| d.name == e.ty).unwrap_or(0))
            }
        }
    }
}

/// A runtime `f64` as a public value of type `ty`.
pub(crate) fn value_of(enums: &[expr::check::EnumDecl], ty: expr::Ty, v: f64) -> Value {
    match ty {
        expr::Ty::Number => Value::Number(v),
        expr::Ty::Length => Value::Length(v),
        expr::Ty::Bool => Value::Bool(v != 0.0),
        expr::Ty::Enum(i) => {
            let decl = enums.get(i);
            let idx = if v.is_finite() && v >= 0.0 {
                v as usize
            } else {
                0
            };
            Value::Enum(EnumValue {
                ty: decl.map_or_else(String::new, |d| d.name.clone()),
                variant: decl
                    .and_then(|d| d.variants.get(idx).cloned())
                    .unwrap_or_default(),
            })
        }
    }
}
