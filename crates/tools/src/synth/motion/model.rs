//! The operated-camera motion model file (card MB-06a;
//! `data/motion/cf-operated.toml`, docs/ACCEPTANCE.md §11.1, D-073).
//!
//! The committed file is embedded as the default ([`DEFAULT_MODEL`]);
//! `--model-file` replaces it and `--param <group>.<name>=<value>` overrides
//! one value: a parameter's `value`, or any fixed choice (a number, a
//! boolean, a string or a list of strings) outside `[model]` and the
//! parameter tables. Every value is read from the file: the code holds no
//! second copy of a range or a default.

use serde_json::{Map, Value, json};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// The committed model file, the default of `synth motion` and of the
/// report's range check.
pub const DEFAULT_MODEL: &str = include_str!("../../../../../data/motion/cf-operated.toml");
/// Where [`DEFAULT_MODEL`] lives in the repository.
pub const DEFAULT_MODEL_PATH: &str = "data/motion/cf-operated.toml";
/// `[model] format` of a model file.
pub const MODEL_FORMAT: &str = "notele-opcam-model";
/// The model names `--model` accepts.
pub const MODEL_NAMES: [&str; 1] = ["cf-operated"];
/// The parameter groups, in sweep order (D-073).
pub const MOTION_GROUPS: [&str; 6] = [
    "reframe",
    "zoom",
    "return",
    "corrections",
    "shake",
    "shimmer",
];
/// Sweep levels: 0, 25, 50, 75 and 100 % of a range.
pub const LEVELS: u32 = 5;

/// Every parameter the generator and the report read; a model file must
/// define each of them.
pub const REQUIRED: [&str; 19] = [
    "reframe.pan_offset_ft",
    "reframe.tilt_offset_ft",
    "zoom.frame_width_ft",
    "zoom.step",
    "return.spread_pan_tilt_fw",
    "return.spread_zoom",
    "corrections.drift_px",
    "corrections.delivery_s",
    "corrections.rate_px_s",
    "corrections.zoom_creep",
    "shake.amplitude_px",
    "shake.frequency_hz",
    "shimmer.displacement_px",
    "shimmer.correlation_px",
    "shimmer.frequency_hz",
    "lighting.time_since_references_h",
    "lighting.dusk_min",
    "lighting.cloud_step_stops",
    "lighting.cloud_step_s",
];

/// One ranged parameter of the model.
#[derive(Clone, Debug, PartialEq)]
pub struct Param {
    pub group: String,
    pub name: String,
    pub unit: String,
    pub lo: f64,
    pub hi: f64,
    pub mid: f64,
    /// The value in force (the file's `value`, or a `--param` override).
    pub value: f64,
    /// The worst end is `hi` (else `lo`).
    pub worst_hi: bool,
    /// Judged by a row of the report's range check.
    pub judged: bool,
    /// The card that renders it, when this one does not (lighting).
    pub rendered_by: Option<String>,
    pub row: String,
    pub definition: String,
}

impl Param {
    /// `group.name`.
    pub fn key(&self) -> String {
        format!("{}.{}", self.group, self.name)
    }

    /// The value at sweep level `k` (0..=4): `lo + k / 4 * (hi - lo)`.
    pub fn level(&self, k: u32) -> f64 {
        if k == 0 {
            return self.lo;
        }
        if k + 1 >= LEVELS {
            return self.hi;
        }
        self.lo + f64::from(k) / f64::from(LEVELS - 1) * (self.hi - self.lo)
    }

    /// The worst end of the range.
    pub fn worst(&self) -> f64 {
        if self.worst_hi { self.hi } else { self.lo }
    }

    /// Whether this card renders the parameter (lighting is MB-03a's).
    pub fn rendered(&self) -> bool {
        self.rendered_by.is_none()
    }

    /// `value` against the range: `None` inside, else how far outside
    /// (`value - hi` above, `value - lo` below).
    pub fn outside_by(&self, value: f64) -> Option<f64> {
        if value > self.hi {
            Some(value - self.hi)
        } else if value < self.lo {
            Some(value - self.lo)
        } else {
            None
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "key": self.key(),
            "unit": self.unit,
            "lo": self.lo,
            "hi": self.hi,
            "mid": self.mid,
            "worst": if self.worst_hi { "hi" } else { "lo" },
            "value": self.value,
            "judged": self.judged,
            "rendered_by": self.rendered_by,
            "row": self.row,
            "definition": self.definition,
        })
    }
}

/// A loaded model: its ranged parameters in file order and every other
/// table (the fixed choices) as JSON.
#[derive(Clone, Debug, PartialEq)]
pub struct OpcamModel {
    pub name: String,
    /// Where it came from: the embedded default or a path.
    pub source: String,
    pub params: Vec<Param>,
    /// Every table but `param`, with `--param` overrides applied.
    pub choices: Value,
    /// `--param` overrides applied, in order.
    pub overrides: Vec<(String, String)>,
}

/// An ordered TOML node (file order kept, unlike `serde_json::Map`).
#[derive(Clone, Debug)]
enum Node {
    Str(String),
    Num(f64),
    Bool(bool),
    Array(Vec<Node>),
    Table(Vec<(String, Node)>),
    Other(&'static str),
}

fn convert(v: &Spanned<DeValue<'_>>) -> Node {
    match v.get_ref() {
        DeValue::String(s) => Node::Str(s.to_string()),
        DeValue::Integer(i) => match i64::from_str_radix(i.as_str(), i.radix()) {
            Ok(n) => Node::Num(n as f64),
            Err(_) => Node::Other("integer beyond 64 bits"),
        },
        DeValue::Float(f) => match f.as_str().parse::<f64>() {
            Ok(x) => Node::Num(x),
            Err(_) => Node::Other("unreadable float"),
        },
        DeValue::Boolean(b) => Node::Bool(*b),
        DeValue::Datetime(_) => Node::Other("date-time"),
        DeValue::Array(a) => Node::Array(a.iter().map(convert).collect()),
        DeValue::Table(t) => convert_table(t),
    }
}

fn convert_table(t: &DeTable<'_>) -> Node {
    let mut entries: Vec<(usize, String, Node)> = t
        .iter()
        .map(|(k, v)| (k.span().start, k.get_ref().to_string(), convert(v)))
        .collect();
    entries.sort_by_key(|e| e.0);
    Node::Table(entries.into_iter().map(|(_, k, v)| (k, v)).collect())
}

fn to_json(n: &Node) -> Result<Value, String> {
    Ok(match n {
        Node::Str(s) => json!(s),
        Node::Num(x) => json!(x),
        Node::Bool(b) => json!(b),
        Node::Array(a) => Value::Array(a.iter().map(to_json).collect::<Result<_, _>>()?),
        Node::Table(t) => {
            let mut m = Map::new();
            for (k, v) in t {
                m.insert(k.clone(), to_json(v)?);
            }
            Value::Object(m)
        }
        Node::Other(what) => return Err(format!("{what} values are not allowed")),
    })
}

fn table<'n>(n: &'n Node, key: &str) -> Option<&'n [(String, Node)]> {
    match n {
        Node::Table(t) => t.iter().find(|(k, _)| k == key).and_then(|(_, v)| match v {
            Node::Table(t) => Some(t.as_slice()),
            _ => None,
        }),
        _ => None,
    }
}

impl OpcamModel {
    /// The embedded default model.
    pub fn default_model() -> Result<OpcamModel, String> {
        OpcamModel::parse(DEFAULT_MODEL, &format!("{DEFAULT_MODEL_PATH} (embedded)"))
    }

    /// Reads a model file.
    pub fn load(path: &std::path::Path) -> Result<OpcamModel, String> {
        let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
        OpcamModel::parse(&text, &path.display().to_string())
    }

    /// Parses and validates model text; `origin` names it in errors.
    pub fn parse(text: &str, origin: &str) -> Result<OpcamModel, String> {
        let root = DeTable::parse(text).map_err(|e| {
            format!(
                "{origin}: TOML syntax at byte {}: {}",
                e.span().map_or(0, |s| s.start),
                e.message()
            )
        })?;
        let root = convert_table(root.get_ref());
        let model = table(&root, "model").ok_or_else(|| format!("{origin}: no [model] table"))?;
        let get_str = |t: &[(String, Node)], k: &str| {
            t.iter().find(|(n, _)| n == k).and_then(|(_, v)| match v {
                Node::Str(s) => Some(s.clone()),
                _ => None,
            })
        };
        if get_str(model, "format").as_deref() != Some(MODEL_FORMAT) {
            return Err(format!(
                "{origin}: [model] format is not \"{MODEL_FORMAT}\""
            ));
        }
        if get_str(model, "label").as_deref() != Some("synthetic") {
            return Err(format!(
                "{origin}: [model] label must be \"synthetic\" (every output of this model is synthetic)"
            ));
        }
        let name =
            get_str(model, "name").ok_or_else(|| format!("{origin}: [model] has no name"))?;
        let mut params = Vec::new();
        if let Some(groups) = table(&root, "param") {
            for (group, g) in groups {
                let Node::Table(entries) = g else {
                    return Err(format!("{origin}: param.{group} is not a table"));
                };
                for (pname, p) in entries {
                    let Node::Table(fields) = p else {
                        return Err(format!("{origin}: param.{group}.{pname} is not a table"));
                    };
                    params.push(parse_param(origin, group, pname, fields)?);
                }
            }
        }
        for key in REQUIRED {
            if !params.iter().any(|p| p.key() == key) {
                return Err(format!("{origin}: missing [param.{key}]"));
            }
        }
        let mut choices = Map::new();
        if let Node::Table(t) = &root {
            for (k, v) in t {
                if k != "param" {
                    choices.insert(
                        k.clone(),
                        to_json(v).map_err(|e| format!("{origin}: {k}: {e}"))?,
                    );
                }
            }
        }
        let m = OpcamModel {
            name,
            source: origin.to_owned(),
            params,
            choices: Value::Object(choices),
            overrides: Vec::new(),
        };
        m.check_choices()?;
        Ok(m)
    }

    /// A parameter by `group.name`.
    pub fn param(&self, key: &str) -> Option<&Param> {
        self.params.iter().find(|p| p.key() == key)
    }

    /// The value of `group.name` (0 for an unknown key: every caller names
    /// a key of [`REQUIRED`], which loading checked).
    pub fn value(&self, key: &str) -> f64 {
        self.param(key).map_or(0.0, |p| p.value)
    }

    /// Sets a parameter's value (sweeps; `--param`).
    pub fn set_value(&mut self, key: &str, v: f64) -> Result<(), String> {
        let p = self
            .params
            .iter_mut()
            .find(|p| p.key() == key)
            .ok_or_else(|| format!("synth motion: no parameter '{key}'"))?;
        p.value = v;
        Ok(())
    }

    /// A fixed choice by dotted path (`timeline.lead_in_s`).
    pub fn choice(&self, path: &str) -> Option<&Value> {
        let mut v = &self.choices;
        for part in path.split('.') {
            v = v.get(part)?;
        }
        Some(v)
    }

    /// A numeric fixed choice; loading checked every one the code reads.
    pub fn num(&self, path: &str) -> f64 {
        self.choice(path)
            .and_then(Value::as_f64)
            .unwrap_or(f64::NAN)
    }

    /// A boolean fixed choice.
    pub fn flag(&self, path: &str) -> bool {
        self.choice(path).and_then(Value::as_bool).unwrap_or(false)
    }

    /// A list-of-numbers fixed choice.
    pub fn nums(&self, path: &str) -> Vec<f64> {
        self.choice(path)
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default()
    }

    /// The batters' handedness list (`timeline.batters`).
    pub fn batters(&self) -> Vec<String> {
        self.choice("timeline.batters")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Applies one `--param name=value`: a parameter's value, or a fixed
    /// choice of the same type (a list is given comma-separated).
    pub fn apply_override(&mut self, name: &str, value: &str) -> Result<(), String> {
        let bad = || format!("synth motion: --param {name}: '{value}' is not a valid value");
        if self.param(name).is_some() {
            let v: f64 = value
                .parse()
                .ok()
                .filter(|v: &f64| v.is_finite())
                .ok_or_else(bad)?;
            self.set_value(name, v)?;
        } else {
            if name.starts_with("model.") {
                return Err(format!(
                    "synth motion: --param {name}: the [model] table is not overridable"
                ));
            }
            let mut slot = &mut self.choices;
            for part in name.split('.') {
                slot = slot.get_mut(part).ok_or_else(|| {
                    format!("synth motion: --param {name}: no such parameter or choice")
                })?;
            }
            *slot = match slot {
                Value::Number(_) => json!(
                    value
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .ok_or_else(bad)?
                ),
                Value::Bool(_) => json!(value.parse::<bool>().map_err(|_| bad())?),
                Value::String(_) => json!(value),
                Value::Array(a) if a.iter().all(Value::is_string) => Value::Array(
                    value
                        .split(',')
                        .map(|s| json!(s.trim()))
                        .collect::<Vec<_>>(),
                ),
                Value::Array(_) => Value::Array(
                    value
                        .split(',')
                        .map(|s| {
                            s.trim()
                                .parse::<f64>()
                                .ok()
                                .filter(|v| v.is_finite())
                                .map(|v| json!(v))
                                .ok_or_else(bad)
                        })
                        .collect::<Result<Vec<_>, _>>()?,
                ),
                _ => {
                    return Err(format!(
                        "synth motion: --param {name}: a table is not one value"
                    ));
                }
            };
        }
        self.check_choices()?;
        self.overrides.push((name.to_owned(), value.to_owned()));
        Ok(())
    }

    /// The fixed choices the code reads exist, are finite and are sane.
    fn check_choices(&self) -> Result<(), String> {
        let positive = [
            "geometry.distance_ft",
            "geometry.height_ft",
            "optics.focal_min_px",
            "optics.focal_max_px",
            "optics.max_valid_radius",
            "shutter.open_s",
            "shutter.px_per_subframe",
            "shutter.max_subframes",
            "timeline.pitches_per_batter",
            "timeline.reframe_s",
            "excursion.wider",
            "excursion.out_s",
            "excursion.back_s",
            "events.whip.duration_s",
            "events.cut.frames",
        ];
        let non_negative = [
            "geometry.offset_ft",
            "geometry.nodal_offset_m",
            "noise.sigma_y_codes",
            "timeline.lead_in_s",
            "excursion.aside_fw",
            "excursion.hold_s",
            "events.whip.at_pitch",
            "events.whip.distance_fw",
            "events.whip.hold_s",
            "events.cut.at_pitch",
        ];
        let finite = [
            "geometry.plate_x_m",
            "geometry.plate_y_m",
            "events.cut.pan_ft",
        ];
        for k in positive {
            let v = self.num(k);
            if !(v.is_finite() && v > 0.0) {
                return Err(format!("motion model: {k} must be a number > 0"));
            }
        }
        for k in non_negative {
            let v = self.num(k);
            if !(v.is_finite() && v >= 0.0) {
                return Err(format!("motion model: {k} must be a number >= 0"));
            }
        }
        for k in finite {
            if !self.num(k).is_finite() {
                return Err(format!("motion model: {k} must be a number"));
            }
        }
        for k in ["events.whip.enabled", "events.cut.enabled"] {
            if !self.choice(k).is_some_and(Value::is_boolean) {
                return Err(format!("motion model: {k} must be true or false"));
            }
        }
        let batters = self.batters();
        if batters.is_empty() || batters.iter().any(|b| b != "L" && b != "R") {
            return Err("motion model: timeline.batters must be a list of \"L\" and \"R\"".into());
        }
        let (f, k) = (
            self.nums("optics.sample_focal_px"),
            self.nums("optics.sample_k1"),
        );
        if f.is_empty() || f.len() != k.len() {
            return Err(
                "motion model: optics.sample_focal_px and optics.sample_k1 need the same, non-zero length"
                    .into(),
            );
        }
        if self.num("optics.focal_min_px") >= self.num("optics.focal_max_px") {
            return Err("motion model: optics.focal_min_px must be below focal_max_px".into());
        }
        Ok(())
    }

    /// Every parameter's key and value in force.
    pub fn values_json(&self) -> Value {
        let mut m = Map::new();
        for p in &self.params {
            m.insert(p.key(), json!(p.value));
        }
        Value::Object(m)
    }

    /// The whole model as recorded in `clip.json` and the manifest.
    pub fn to_json(&self) -> Value {
        json!({
            "name": self.name,
            "source": self.source,
            "params": self.params.iter().map(Param::to_json).collect::<Vec<_>>(),
            "choices": self.choices,
            "overrides": self.overrides.iter().map(|(k, v)| json!({ "name": k, "value": v })).collect::<Vec<_>>(),
        })
    }

    /// Reads [`OpcamModel::to_json`] back (`eval camera-motion` rebuilds
    /// a synth clip's shot from its `clip.json`).
    pub fn from_json(v: &Value) -> Result<OpcamModel, String> {
        let bad = |what: &str| format!("clip.json opcam.model: {what}");
        let params = v["params"]
            .as_array()
            .ok_or_else(|| bad("no params"))?
            .iter()
            .map(|p| {
                let key = p["key"].as_str().ok_or_else(|| bad("a param has no key"))?;
                let (group, name) = key.split_once('.').ok_or_else(|| bad("a param key"))?;
                let num = |k: &str| p[k].as_f64().ok_or_else(|| bad(&format!("{key}.{k}")));
                let text = |k: &str| p[k].as_str().unwrap_or("").to_owned();
                Ok(Param {
                    group: group.to_owned(),
                    name: name.to_owned(),
                    unit: text("unit"),
                    lo: num("lo")?,
                    hi: num("hi")?,
                    mid: num("mid")?,
                    value: num("value")?,
                    worst_hi: p["worst"] == "hi",
                    judged: p["judged"].as_bool().unwrap_or(true),
                    rendered_by: p["rendered_by"].as_str().map(str::to_owned),
                    row: text("row"),
                    definition: text("definition"),
                })
            })
            .collect::<Result<Vec<_>, String>>()?;
        let m = OpcamModel {
            name: v["name"].as_str().unwrap_or("").to_owned(),
            source: v["source"].as_str().unwrap_or("").to_owned(),
            params,
            choices: v["choices"].clone(),
            overrides: v["overrides"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .map(|o| {
                            (
                                o["name"].as_str().unwrap_or("").to_owned(),
                                o["value"].as_str().unwrap_or("").to_owned(),
                            )
                        })
                        .collect()
                })
                .unwrap_or_default(),
        };
        for key in REQUIRED {
            if m.param(key).is_none() {
                return Err(bad(&format!("missing {key}")));
            }
        }
        m.check_choices()?;
        Ok(m)
    }
}

fn parse_param(
    origin: &str,
    group: &str,
    name: &str,
    fields: &[(String, Node)],
) -> Result<Param, String> {
    let at = format!("{origin}: param.{group}.{name}");
    let field = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v);
    let num = |k: &str| match field(k) {
        Some(Node::Num(x)) if x.is_finite() => Ok(*x),
        _ => Err(format!("{at}: `{k}` must be a finite number")),
    };
    let text = |k: &str| match field(k) {
        Some(Node::Str(s)) => Ok(s.clone()),
        _ => Err(format!("{at}: `{k}` must be a string")),
    };
    let (lo, hi, mid) = (num("lo")?, num("hi")?, num("mid")?);
    if !(lo <= mid && mid <= hi && lo < hi) {
        return Err(format!("{at}: needs lo <= mid <= hi and lo < hi"));
    }
    let value = match field("value") {
        None => mid,
        Some(_) => num("value")?,
    };
    let worst_hi = match text("worst")?.as_str() {
        "hi" => true,
        "lo" => false,
        _ => return Err(format!("{at}: `worst` must be \"lo\" or \"hi\"")),
    };
    let judged = match field("judged") {
        None => true,
        Some(Node::Bool(b)) => *b,
        Some(_) => return Err(format!("{at}: `judged` must be true or false")),
    };
    let rendered_by = match field("rendered_by") {
        None => None,
        Some(Node::Str(s)) => Some(s.clone()),
        Some(_) => return Err(format!("{at}: `rendered_by` must be a string")),
    };
    Ok(Param {
        group: group.to_owned(),
        name: name.to_owned(),
        unit: text("unit")?,
        lo,
        hi,
        mid,
        value,
        worst_hi,
        judged,
        rendered_by,
        row: text("row")?,
        definition: text("definition")?,
    })
}
