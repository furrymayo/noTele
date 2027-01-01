//! Private TOML adapter and deterministic writer; no third-party public types.
use super::{FieldPoint, FileError, PlanRole};
use std::collections::BTreeMap;
use toml::de::{DeTable, DeValue};

pub(super) enum Value {
    String(String),
    Integer(String, u32),
    Float(f64),
    Bool(bool),
    Array(Vec<Value>),
    Table(BTreeMap<String, Value>),
    Other,
}

fn convert(v: &DeValue<'_>) -> Value {
    match v {
        DeValue::String(s) => Value::String(s.to_string()),
        DeValue::Integer(i) => Value::Integer(i.as_str().to_owned(), i.radix()),
        DeValue::Float(f) => Value::Float(f.as_str().parse().unwrap_or(f64::NAN)),
        DeValue::Boolean(b) => Value::Bool(*b),
        DeValue::Array(a) => Value::Array(a.iter().map(|v| convert(v.get_ref())).collect()),
        DeValue::Table(t) => Value::Table(convert_table(t)),
        DeValue::Datetime(_) => Value::Other,
    }
}

fn convert_table(t: &DeTable<'_>) -> BTreeMap<String, Value> {
    t.iter()
        .map(|(k, v)| (k.get_ref().to_string(), convert(v.get_ref())))
        .collect()
}

pub(super) struct Table {
    pub path: String,
    values: BTreeMap<String, Value>,
}

pub(super) trait Decode: Sized {
    fn decode(value: Value, key: &str) -> Result<Self, FileError>;
}

impl Table {
    pub fn root(text: &str, format: &str) -> Result<Self, FileError> {
        Self::root_versions(text, format, &[1]).map(|(t, _)| t)
    }
    /// The root table of a file whose `schema_version` is one of `versions`
    /// (ascending), and that version.
    pub fn root_versions(
        text: &str,
        format: &str,
        versions: &[u64],
    ) -> Result<(Self, u64), FileError> {
        let t = DeTable::parse(text).map_err(|e| FileError::new("toml", e.to_string()))?;
        let mut t = Self {
            path: String::new(),
            values: convert_table(t.get_ref()),
        };
        let actual: String = t.get("format")?;
        if actual != format {
            return Err(FileError::new(
                "format",
                format!("expected {format:?}, found {actual:?}"),
            ));
        }
        let version: u64 = t.get("schema_version")?;
        if !versions.contains(&version) {
            let reads = versions
                .iter()
                .map(u64::to_string)
                .collect::<Vec<_>>()
                .join(" and ");
            return Err(FileError::new(
                "schema_version",
                format!("unsupported {version}; this build reads {reads}"),
            ));
        }
        Ok((t, version))
    }
    pub fn key(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.into()
        } else {
            format!("{}.{key}", self.path)
        }
    }
    pub fn get<T: Decode>(&mut self, key: &str) -> Result<T, FileError> {
        let path = self.key(key);
        let value = self
            .values
            .remove(key)
            .ok_or_else(|| FileError::new(&path, "missing required key"))?;
        T::decode(value, &path)
    }
    pub fn optional<T: Decode>(&mut self, key: &str) -> Result<Option<T>, FileError> {
        let path = self.key(key);
        self.values
            .remove(key)
            .map(|v| T::decode(v, &path))
            .transpose()
    }
    /// The keys still in the table, in order.
    pub fn keys(&self) -> Vec<String> {
        self.values.keys().cloned().collect()
    }
    pub fn has(&self, key: &str) -> bool {
        self.values.contains_key(key)
    }
    pub fn finish(self) -> Result<(), FileError> {
        if let Some(key) = self.values.keys().next() {
            Err(FileError::new(self.key(key), "unknown key"))
        } else {
            Ok(())
        }
    }
}

impl Decode for Table {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match value {
            Value::Table(values) => Ok(Self {
                path: key.into(),
                values,
            }),
            _ => Err(FileError::new(key, "expected table")),
        }
    }
}
impl Decode for String {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match value {
            Value::String(s) => Ok(s),
            _ => Err(FileError::new(key, "expected string")),
        }
    }
}
impl Decode for bool {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match value {
            Value::Bool(b) => Ok(b),
            _ => Err(FileError::new(key, "expected boolean")),
        }
    }
}
impl Decode for f64 {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match value {
            Value::Float(f) if f.is_finite() => Ok(f),
            Value::Float(_) => Err(FileError::new(key, "expected finite float")),
            _ => Err(FileError::new(
                key,
                "expected float (include a decimal point or exponent)",
            )),
        }
    }
}
impl Decode for u64 {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        if let Value::Integer(s, radix) = value {
            // toml exposes the digits without radix prefix or separators.
            return u64::from_str_radix(s.trim_start_matches('+'), radix)
                .map_err(|_| FileError::new(key, "expected integer in 0..=u64::MAX"));
        }
        Err(FileError::new(key, "expected unsigned integer"))
    }
}
impl Decode for u32 {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        u32::try_from(u64::decode(value, key)?)
            .map_err(|_| FileError::new(key, "expected integer in 0..=u32::MAX"))
    }
}
impl<T: Decode> Decode for Vec<T> {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match value {
            Value::Array(values) => values
                .into_iter()
                .enumerate()
                .map(|(i, v)| T::decode(v, &format!("{key}[{i}]")))
                .collect(),
            _ => Err(FileError::new(key, "expected array")),
        }
    }
}
impl<T: Decode, const N: usize> Decode for [T; N] {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        Vec::<T>::decode(value, key)?
            .try_into()
            .map_err(|_| FileError::new(key, format!("expected {N} values")))
    }
}
impl Decode for FieldPoint {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        let [x, y, z] = <[f64; 3]>::decode(value, key)?;
        Ok(Self { x, y, z })
    }
}
impl Decode for BTreeMap<String, String> {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match value {
            Value::Table(values) => values
                .into_iter()
                .map(|(k, v)| {
                    let s = String::decode(v, &format!("{key}.{k}"))?;
                    Ok((k, s))
                })
                .collect(),
            _ => Err(FileError::new(key, "expected table of strings")),
        }
    }
}
impl Decode for PlanRole {
    fn decode(value: Value, key: &str) -> Result<Self, FileError> {
        match String::decode(value, key)?.as_str() {
            "sweep" => Ok(Self::Sweep),
            "locked" => Ok(Self::Locked),
            "moving" => Ok(Self::Moving),
            _ => Err(FileError::new(key, "expected sweep, locked or moving")),
        }
    }
}
impl PlanRole {
    pub(super) fn as_str(self) -> &'static str {
        match self {
            Self::Sweep => "sweep",
            Self::Locked => "locked",
            Self::Moving => "moving",
        }
    }
}

pub(super) fn require(ok: bool, key: &str, message: &str) -> Result<(), FileError> {
    if ok {
        Ok(())
    } else {
        Err(FileError::new(key, message))
    }
}
pub(super) fn hash(value: &str, key: &str) -> Result<(), FileError> {
    require(
        value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit()),
        key,
        "expected 64 hexadecimal digits",
    )
}
pub(super) fn filename(value: &str, key: &str) -> Result<(), FileError> {
    require(
        !value.is_empty()
            && value != "."
            && !value.contains(['/', '\\', ':', '\0'])
            && !value.contains(".."),
        key,
        "expected a file name only, without directories or '..'",
    )
}
pub(super) fn relative(value: &str, key: &str) -> Result<(), FileError> {
    require(
        !value.is_empty() && !value.starts_with(['/', '\\']) && !value.contains([':', '\\', '\0']),
        key,
        "expected a relative slash-separated lens file path",
    )
}
pub(super) fn shot(role: PlanRole, value: Option<&str>, key: &str) -> Result<(), FileError> {
    match (role, value) {
        (PlanRole::Locked, Some(s)) if !s.is_empty() => Ok(()),
        (PlanRole::Locked, _) => Err(FileError::new(key, "locked file requires a non-empty shot")),
        (_, None) => Ok(()),
        _ => Err(FileError::new(key, "shot is allowed only on locked files")),
    }
}

pub(super) fn quote(value: &str) -> String {
    let mut s = String::from("\"");
    for c in value.chars() {
        match c {
            '"' => s.push_str("\\\""),
            '\\' => s.push_str("\\\\"),
            '\n' => s.push_str("\\n"),
            '\r' => s.push_str("\\r"),
            '\t' => s.push_str("\\t"),
            c if c.is_control() => s.push_str(&format!("\\u{:04x}", c as u32)),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

pub(super) struct Writer(pub String);
impl Writer {
    pub fn new(format: &str) -> Self {
        Self::with_schema(format, 1)
    }
    pub fn with_schema(format: &str, schema: u64) -> Self {
        Self(format!(
            "format = {}\nschema_version = {schema}\n",
            quote(format)
        ))
    }
    pub fn table(&mut self, key: &str) {
        self.0.push_str(&format!("\n[{key}]\n"));
    }
    pub fn entry(&mut self, key: &str) {
        self.0.push_str(&format!("\n[[{key}]]\n"));
    }
    pub fn raw(&mut self, key: &str, value: impl fmt::Display) {
        self.0.push_str(&format!("{key} = {value}\n"));
    }
    pub fn string(&mut self, key: &str, value: &str) {
        self.raw(key, quote(value));
    }
    pub fn float(&mut self, key: &str, value: f64) {
        self.raw(key, format!("{value:?}"));
    }
    pub fn array<T: fmt::Debug>(&mut self, key: &str, value: &T) {
        self.raw(key, format!("{value:?}"));
    }
    pub fn strings(&mut self, key: &str, values: &[String]) {
        self.raw(
            key,
            format!(
                "[{}]",
                values
                    .iter()
                    .map(|s| quote(s))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    pub fn empty(&mut self, key: &str, is_empty: bool) {
        if is_empty {
            self.raw(key, "[]");
        }
    }
}
use std::fmt;
