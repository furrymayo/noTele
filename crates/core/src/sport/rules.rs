//! The runtime: game state, derived values, actions and rule graphics
//! (docs/SPEC.md §9.3 "evaluation", §9.4).
//!
//! Fail closed: a graphic whose expressions cannot be evaluated, whose arc
//! is not a valid band, or whose style values fall outside their ranges, is
//! left out of the scene and listed as a failure. Nothing is clamped into
//! range (brief §2.1).

use std::collections::BTreeSet;
use std::fmt;

use super::def::{Comp, TemplateShape, VarDecl};
use super::expr::Ty;
use super::expr::eval::{Env, EvalError, eval, is_true};
use super::layout::normalise_ccw;
use super::{
    EnumValue, GameState, GraphicFailure, GraphicsBuild, SportDefinition, Value, ValueType,
};
use crate::field::{ArcBand, OutlineBand};
use crate::geometry::SurfacePoint;
use crate::scene::{Anchor, AreaImage, Graphic, GraphicId, Rgb709, Shape, Style};

/// A value rejected by a state variable or parameter declaration.
#[derive(Clone, Debug, PartialEq)]
pub enum StateError {
    UnknownVariable(String),
    /// The value's type is not the variable's type.
    Type {
        name: String,
        expected: ValueType,
        found: ValueType,
    },
    /// An enumeration value names a variant the type does not have.
    UnknownVariant {
        name: String,
        variant: String,
    },
    NotFinite {
        name: String,
        value: f64,
    },
    NotInteger {
        name: String,
        value: f64,
    },
    OutOfRange {
        name: String,
        value: f64,
        min: Option<f64>,
        max: Option<f64>,
    },
    /// The game state was made by another sport definition.
    ForeignState,
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateError::UnknownVariable(n) => write!(f, "no state variable named '{n}'"),
            StateError::Type {
                name,
                expected,
                found,
            } => write!(f, "'{name}' is {expected}, found {found}"),
            StateError::UnknownVariant { name, variant } => {
                write!(f, "'{name}' has no variant '{variant}'")
            }
            StateError::NotFinite { name, value } => write!(f, "'{name}' = {value} is not finite"),
            StateError::NotInteger { name, value } => {
                write!(f, "'{name}' = {value} is not an integer")
            }
            StateError::OutOfRange {
                name,
                value,
                min,
                max,
            } => {
                write!(f, "'{name}' = {value} is outside ")?;
                match (min, max) {
                    (Some(lo), Some(hi)) => write!(f, "{lo}..={hi}"),
                    (Some(lo), None) => write!(f, "{lo}.."),
                    (None, Some(hi)) => write!(f, "..={hi}"),
                    (None, None) => write!(f, "its range"),
                }
            }
            StateError::ForeignState => write!(f, "the game state belongs to another sport"),
        }
    }
}

impl std::error::Error for StateError {}

/// Why an action was not applied. The state is unchanged in every case.
#[derive(Clone, Debug, PartialEq)]
pub enum ActionError {
    UnknownAction(String),
    UnknownParameter {
        action: String,
        param: String,
    },
    MissingParameter {
        action: String,
        param: String,
    },
    DuplicateParameter {
        action: String,
        param: String,
    },
    /// A parameter value failed its declaration.
    Parameter {
        param: String,
        error: StateError,
    },
    /// The action's `require` expression is false.
    Refused {
        action: String,
    },
    /// An expression could not be evaluated.
    Eval(EvalError),
    /// A new value failed the state variable's declaration.
    Assign {
        variable: String,
        error: StateError,
    },
    ForeignState,
}

impl fmt::Display for ActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ActionError::UnknownAction(a) => write!(f, "no action named '{a}'"),
            ActionError::UnknownParameter { action, param } => {
                write!(f, "action '{action}' has no parameter '{param}'")
            }
            ActionError::MissingParameter { action, param } => {
                write!(f, "action '{action}' needs parameter '{param}'")
            }
            ActionError::DuplicateParameter { action, param } => {
                write!(f, "action '{action}': parameter '{param}' given twice")
            }
            ActionError::Parameter { param, error } => write!(f, "parameter {error} ({param})"),
            ActionError::Refused { action } => {
                write!(f, "action '{action}' is not allowed in this state")
            }
            ActionError::Eval(e) => write!(f, "{e}"),
            ActionError::Assign { variable, error } => {
                write!(f, "new value of '{variable}': {error}")
            }
            ActionError::ForeignState => write!(f, "the game state belongs to another sport"),
        }
    }
}

impl std::error::Error for ActionError {}

/// Integer and range check of a numeric value against a declaration; the
/// message is for the loader.
pub(crate) fn check_bounds(d: &VarDecl, v: f64) -> Result<(), String> {
    if !v.is_finite() {
        return Err(format!("{v} is not finite"));
    }
    if d.integer && v.fract() != 0.0 {
        return Err(format!("{v} is not an integer"));
    }
    if let Some(lo) = d.min
        && v < lo
    {
        return Err(format!("{v} is below the minimum {lo}"));
    }
    if let Some(hi) = d.max
        && v > hi
    {
        return Err(format!("{v} is above the maximum {hi}"));
    }
    Ok(())
}

fn bounds_error(d: &VarDecl, v: f64) -> Result<(), StateError> {
    if !v.is_finite() {
        return Err(StateError::NotFinite {
            name: d.name.clone(),
            value: v,
        });
    }
    if d.integer && v.fract() != 0.0 {
        return Err(StateError::NotInteger {
            name: d.name.clone(),
            value: v,
        });
    }
    let below = d.min.is_some_and(|lo| v < lo);
    let above = d.max.is_some_and(|hi| v > hi);
    if below || above {
        return Err(StateError::OutOfRange {
            name: d.name.clone(),
            value: v,
            min: d.min,
            max: d.max,
        });
    }
    Ok(())
}

impl SportDefinition {
    pub(crate) fn value_type(&self, ty: Ty) -> ValueType {
        match ty {
            Ty::Number => ValueType::Number,
            Ty::Length => ValueType::Length,
            Ty::Bool => ValueType::Bool,
            Ty::Enum(i) => ValueType::Enum(
                self.enums
                    .get(i)
                    .map_or_else(String::new, |e| e.name.clone()),
            ),
        }
    }

    pub(crate) fn to_value(&self, ty: Ty, v: f64) -> Value {
        super::value_of(&self.enums, ty, v)
    }

    /// Converts and checks a value against a declaration.
    pub(crate) fn coerce(&self, d: &VarDecl, v: &Value) -> Result<f64, StateError> {
        let found = v.value_type();
        let f = match (d.ty, v) {
            (Ty::Number, Value::Number(x)) | (Ty::Length, Value::Length(x)) => *x,
            (Ty::Bool, Value::Bool(b)) => f64::from(*b),
            (Ty::Enum(i), Value::Enum(ev)) => {
                let Some(decl) = self.enums.get(i) else {
                    return Err(StateError::ForeignState);
                };
                if decl.name != ev.ty {
                    return Err(StateError::Type {
                        name: d.name.clone(),
                        expected: self.value_type(d.ty),
                        found,
                    });
                }
                match decl.variants.iter().position(|x| *x == ev.variant) {
                    Some(k) => k as f64,
                    None => {
                        return Err(StateError::UnknownVariant {
                            name: d.name.clone(),
                            variant: ev.variant.clone(),
                        });
                    }
                }
            }
            _ => {
                return Err(StateError::Type {
                    name: d.name.clone(),
                    expected: self.value_type(d.ty),
                    found,
                });
            }
        };
        bounds_error(d, f)?;
        Ok(f)
    }

    /// The state as slot values, after checking it belongs to this sport.
    pub(crate) fn state_vec(&self, state: &GameState) -> Result<Vec<f64>, StateError> {
        if state.vars.len() != self.state.len() {
            return Err(StateError::ForeignState);
        }
        let mut out = Vec::with_capacity(self.state.len());
        for (d, (name, v)) in self.state.iter().zip(&state.vars) {
            if *name != d.var.name {
                return Err(StateError::ForeignState);
            }
            out.push(
                self.coerce(&d.var, v)
                    .map_err(|_| StateError::ForeignState)?,
            );
        }
        Ok(out)
    }

    pub(crate) fn make_state(&self, values: &[f64]) -> GameState {
        GameState {
            vars: self
                .state
                .iter()
                .zip(values)
                .map(|(d, v)| (d.var.name.clone(), self.to_value(d.var.ty, *v)))
                .collect(),
        }
    }

    /// Every derived value for `state`, in slot order.
    pub(crate) fn eval_derived(&self, state: &[f64]) -> Vec<Result<f64, EvalError>> {
        let mut out: Vec<Result<f64, EvalError>> = vec![Ok(0.0); self.derived.len()];
        for &k in &self.derived_order {
            let d = &self.derived[k];
            let env = Env {
                consts: &self.const_values,
                state,
                derived: &out,
                ..Env::EMPTY
            };
            let r = eval(&d.comp.node, &env, &d.comp.key);
            out[k] = r;
        }
        out
    }

    pub(crate) fn initial_values(&self) -> Vec<f64> {
        self.state.iter().map(|d| d.initial).collect()
    }

    pub(crate) fn set_value(
        &self,
        state: &GameState,
        name: &str,
        v: Value,
    ) -> Result<GameState, StateError> {
        let mut values = self.state_vec(state)?;
        let Some(idx) = self.state.iter().position(|d| d.var.name == name) else {
            return Err(StateError::UnknownVariable(name.to_owned()));
        };
        values[idx] = self.coerce(&self.state[idx].var, &v)?;
        Ok(self.make_state(&values))
    }

    pub(crate) fn derived_value(&self, state: &GameState, name: &str) -> Result<Value, EvalError> {
        let values = self.state_vec(state).map_err(|_| EvalError::ForeignState)?;
        let Some(idx) = self.derived.iter().position(|d| d.name == name) else {
            return Err(EvalError::UnknownDerived(name.to_owned()));
        };
        let all = self.eval_derived(&values);
        let v = all[idx].clone()?;
        Ok(self.to_value(self.derived[idx].comp.ty, v))
    }

    pub(crate) fn apply_action(
        &self,
        state: &GameState,
        action: &str,
        args: &[(&str, Value)],
    ) -> Result<GameState, ActionError> {
        let Some(a) = self.actions.iter().find(|a| a.name == action) else {
            return Err(ActionError::UnknownAction(action.to_owned()));
        };
        let values = self
            .state_vec(state)
            .map_err(|_| ActionError::ForeignState)?;
        let mut params: Vec<Option<f64>> = vec![None; a.params.len()];
        for (pname, pv) in args {
            let Some(k) = a.params.iter().position(|p| p.name == *pname) else {
                return Err(ActionError::UnknownParameter {
                    action: action.to_owned(),
                    param: (*pname).to_owned(),
                });
            };
            if params[k].is_some() {
                return Err(ActionError::DuplicateParameter {
                    action: action.to_owned(),
                    param: (*pname).to_owned(),
                });
            }
            let f = self
                .coerce(&a.params[k], pv)
                .map_err(|error| ActionError::Parameter {
                    param: (*pname).to_owned(),
                    error,
                })?;
            params[k] = Some(f);
        }
        let mut pvals = Vec::with_capacity(params.len());
        for (p, v) in a.params.iter().zip(params) {
            match v {
                Some(f) => pvals.push(f),
                None => {
                    return Err(ActionError::MissingParameter {
                        action: action.to_owned(),
                        param: p.name.clone(),
                    });
                }
            }
        }
        let derived = self.eval_derived(&values);
        let env = Env {
            consts: &self.const_values,
            state: &values,
            derived: &derived,
            params: &pvals,
            i: 0.0,
            j: 0.0,
        };
        if let Some(req) = &a.require {
            let ok = eval(&req.node, &env, &req.key).map_err(ActionError::Eval)?;
            if !is_true(ok) {
                return Err(ActionError::Refused {
                    action: action.to_owned(),
                });
            }
        }
        // Every right-hand side against the old state, then applied together.
        let mut next = values.clone();
        for (idx, comp) in &a.set {
            let v = eval(&comp.node, &env, &comp.key).map_err(ActionError::Eval)?;
            let decl = &self.state[*idx].var;
            bounds_error(decl, v).map_err(|error| ActionError::Assign {
                variable: decl.name.clone(),
                error,
            })?;
            next[*idx] = v;
        }
        Ok(self.make_state(&next))
    }

    pub(crate) fn build_graphics(
        &self,
        state: &GameState,
        taken: &BTreeSet<GraphicId>,
    ) -> GraphicsBuild {
        let mut build = GraphicsBuild {
            graphics: Vec::new(),
            failures: Vec::new(),
        };
        let values = match self.state_vec(state) {
            Ok(v) => v,
            Err(e) => {
                for g in &self.graphics {
                    build.failures.push(GraphicFailure {
                        id: g.id,
                        name: g.name.clone(),
                        message: e.to_string(),
                    });
                }
                return build;
            }
        };
        let derived = self.eval_derived(&values);
        let env = Env {
            consts: &self.const_values,
            state: &values,
            derived: &derived,
            ..Env::EMPTY
        };
        for g in &self.graphics {
            match evaluate_template(g, &env) {
                // A graphic on a plane must stay inside the plane's extent
                // in every state (fail closed, docs/SPEC.md §9.3.3).
                Ok(Some(mut graphic)) => match self.plane_error(&graphic) {
                    Some(message) => build.failures.push(GraphicFailure {
                        id: g.id,
                        name: g.name.clone(),
                        message,
                    }),
                    None => {
                        graphic.taken = taken.contains(&graphic.id);
                        build.graphics.push(graphic);
                    }
                },
                Ok(None) => {}
                Err(message) => build.failures.push(GraphicFailure {
                    id: g.id,
                    name: g.name.clone(),
                    message,
                }),
            }
        }
        build
    }
}

fn ev(c: &Comp, env: &Env<'_>) -> Result<f64, String> {
    eval(&c.node, env, &c.key).map_err(|e| e.to_string())
}

fn unit_range(c: &Comp, env: &Env<'_>, what: &str) -> Result<f32, String> {
    let v = ev(c, env)?;
    if !(0.0..=1.0).contains(&v) {
        return Err(format!("{what} = {v} is outside 0..=1 ({})", c.key));
    }
    Ok(v as f32)
}

/// `Ok(None)` when not visible.
pub(crate) fn evaluate_template(
    g: &super::def::GraphicTemplate,
    env: &Env<'_>,
) -> Result<Option<Graphic>, String> {
    if !is_true(ev(&g.visible, env)?) {
        return Ok(None);
    }
    let anchor = match &g.anchor {
        None => Anchor::Field {
            origin: SurfacePoint::default(),
            heading_rad: 0.0,
            surface: g.surface,
        },
        Some(a) => Anchor::Field {
            origin: SurfacePoint {
                x: ev(&a.x, env)?,
                y: ev(&a.y, env)?,
            },
            heading_rad: ev(&a.heading, env)?,
            surface: g.surface,
        },
    };
    let shape = match &g.shape {
        TemplateShape::Stripe(st) => {
            let (a, b, width) = (&st.a, &st.b, &st.width);
            let w = ev(width, env)?;
            if w <= 0.0 {
                return Err(format!("stripe width = {w} m is not > 0 ({})", width.key));
            }
            Shape::Stripe {
                a: SurfacePoint {
                    x: ev(&a.x, env)?,
                    y: ev(&a.y, env)?,
                },
                b: SurfacePoint {
                    x: ev(&b.x, env)?,
                    y: ev(&b.y, env)?,
                },
                width_m: w,
            }
        }
        TemplateShape::Area { vertices, image } => {
            let mut pts = Vec::with_capacity(vertices.len());
            for v in vertices {
                pts.push(SurfacePoint {
                    x: ev(&v.x, env)?,
                    y: ev(&v.y, env)?,
                });
            }
            if let Err(area) = normalise_ccw(&mut pts) {
                return Err(format!("area polygon is degenerate (area {area:e} m^2)"));
            }
            let image = match image {
                None => None,
                Some(im) => {
                    let ai = AreaImage {
                        image: im.id,
                        x_min_m: ev(&im.x_min, env)?,
                        x_max_m: ev(&im.x_max, env)?,
                        y_min_m: ev(&im.y_min, env)?,
                        y_max_m: ev(&im.y_max, env)?,
                    };
                    if !ai.is_valid() {
                        return Err(format!(
                            "image rectangle is empty or not finite (x {}..{} m, y {}..{} m; {})",
                            ai.x_min_m, ai.x_max_m, ai.y_min_m, ai.y_max_m, im.key
                        ));
                    }
                    Some(ai)
                }
            };
            Shape::Area {
                vertices: pts,
                image,
            }
        }
        TemplateShape::Arc(arc) => {
            let centre = SurfacePoint {
                x: ev(&arc.centre.x, env)?,
                y: ev(&arc.centre.y, env)?,
            };
            let radius_m = ev(&arc.radius, env)?;
            let start_rad = ev(&arc.start, env)?;
            let sweep_rad = ev(&arc.sweep, env)?;
            let width_m = ev(&arc.width, env)?;
            // Validated as a band; the drawn shape keeps the signed sweep.
            if let Err(e) = ArcBand::new(centre, radius_m, start_rad, sweep_rad, width_m) {
                return Err(format!(
                    "{e} (radius = {radius_m} m, sweep = {sweep_rad} rad, width = {width_m} m; {})",
                    arc.radius.key
                ));
            }
            Shape::Arc {
                centre,
                radius_m,
                start_rad,
                sweep_rad,
                width_m,
            }
        }
        TemplateShape::Outline(o) => {
            let mut pts = Vec::with_capacity(o.vertices.len());
            for v in &o.vertices {
                pts.push(SurfacePoint {
                    x: ev(&v.x, env)?,
                    y: ev(&v.y, env)?,
                });
            }
            let width_m = ev(&o.width, env)?;
            if let Err(e) = OutlineBand::new(&pts, width_m) {
                return Err(format!("{e} (width = {width_m} m; {})", o.width.key));
            }
            Shape::Outline {
                vertices: pts,
                width_m,
            }
        }
    };
    let r = unit_range(&g.colour[0], env, "colour[0]")?;
    let gr = unit_range(&g.colour[1], env, "colour[1]")?;
    let b = unit_range(&g.colour[2], env, "colour[2]")?;
    let opacity = unit_range(&g.opacity, env, "opacity")?;
    let texture_through = unit_range(&g.texture_through, env, "texture_through")?;
    let edge = ev(&g.edge_px, env)?;
    if edge < 0.0 {
        return Err(format!("edge_px = {edge} is negative ({})", g.edge_px.key));
    }
    Ok(Some(Graphic {
        id: g.id,
        anchor,
        plane: g.plane,
        shape,
        style: Style {
            colour: Rgb709 { r, g: gr, b },
            opacity,
            texture_through,
            edge_px: edge as f32,
        },
        taken: false,
        take_fade_frames: g.take_fade_frames,
        wrong_limit_m: g.wrong_limit_m,
    }))
}

impl Value {
    /// The type of this value, by name for enumerations.
    pub fn value_type(&self) -> ValueType {
        match self {
            Value::Number(_) => ValueType::Number,
            Value::Length(_) => ValueType::Length,
            Value::Bool(_) => ValueType::Bool,
            Value::Enum(e) => ValueType::Enum(e.ty.clone()),
        }
    }
}

impl EnumValue {
    pub fn new(ty: &str, variant: &str) -> Self {
        EnumValue {
            ty: ty.to_owned(),
            variant: variant.to_owned(),
        }
    }
}
