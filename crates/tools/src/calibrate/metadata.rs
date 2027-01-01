//! Calibration metadata of a sport (card MB-04; `data/calibration/<sport
//! id>.toml`, `format = "notele-calibration-metadata"`): per marking id of
//! the sport whether it calibrates (optionally with a nuisance offset and its
//! sigmas) or is excluded (with its reason), the planes solved from the
//! image, and where a standing pole's foot is. A sport with no file
//! calibrates every ground marking as the sport file describes it.
//!
//! Reading is strict: unknown keys, missing keys, wrong types and bad values
//! are errors naming the key. Lengths are strings with a unit (`3 in`,
//! `50 ft`, `12 m`).

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use toml::de::{DeTable, DeValue};

pub const FORMAT: &str = "notele-calibration-metadata";

/// How one marking takes part in a calibration.
#[derive(Clone, Debug, PartialEq)]
pub enum Use {
    Calibrate {
        /// `(group, sigma_x_m, sigma_y_m)`: markings of one group share one
        /// offset.
        nuisance: Option<(String, f64, f64)>,
        /// A polygon marking's turn about its first vertex: the sigma of how
        /// far its farthest vertex moves, metres (with a nuisance only).
        turn_m: Option<f64>,
        basis: String,
        source: String,
    },
    Exclude {
        reason: String,
    },
}

/// How a plane is solved from the image.
#[derive(Clone, Debug, PartialEq)]
pub enum PlaneKind {
    Vertical {
        origin: [f64; 2],
        facing: [f64; 2],
        half_width_m: f64,
        height_without_top_m: f64,
        distance_start_m: f64,
    },
    /// Hangs from the top (`v_max`) edge of this sport plane.
    Hinged { hinge: String },
    /// A sport plane that moves with a marking's nuisance offset (the
    /// plate's front plane with the plate).
    Attached { nuisance: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct PlaneMeta {
    pub id: String,
    pub kind: PlaneKind,
    pub dependent: bool,
    /// The `--prior` name that constrains it.
    pub prior: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Metadata {
    pub sport: String,
    pub markings: BTreeMap<String, Use>,
    pub planes: Vec<PlaneMeta>,
    /// The polygon marking whose centroid a pole stands on.
    pub pole_foot: Option<String>,
    /// Where it was read from.
    pub path: Option<PathBuf>,
}

impl Metadata {
    /// No file: every ground marking calibrates as the sport describes it.
    pub fn none(sport: &str) -> Metadata {
        Metadata {
            sport: sport.to_owned(),
            markings: BTreeMap::new(),
            planes: Vec::new(),
            pole_foot: None,
            path: None,
        }
    }

    pub fn use_of(&self, marking: &str) -> Option<&Use> {
        self.markings.get(marking)
    }

    pub fn excluded(&self, marking: &str) -> bool {
        matches!(self.markings.get(marking), Some(Use::Exclude { .. }))
    }
}

/// A length string: a number and `in`, `ft` or `m`.
pub fn length(v: &str) -> Option<f64> {
    let v = v.trim();
    let (num, scale) = if let Some(n) = v.strip_suffix("in") {
        (n, 0.0254)
    } else if let Some(n) = v.strip_suffix("ft") {
        (n, 0.3048)
    } else {
        (v.strip_suffix('m')?, 1.0)
    };
    num.trim()
        .parse::<f64>()
        .ok()
        .filter(|x| x.is_finite())
        .map(|x| x * scale)
}

fn convert(v: &DeValue<'_>) -> Value {
    match v {
        DeValue::String(s) => json!(s.to_string()),
        DeValue::Integer(i) => {
            i64::from_str_radix(i.as_str(), i.radix()).map_or(Value::Null, |n| json!(n as f64))
        }
        DeValue::Float(f) => f.as_str().parse::<f64>().map_or(Value::Null, |x| json!(x)),
        DeValue::Boolean(b) => json!(b),
        DeValue::Datetime(_) => Value::Null,
        DeValue::Array(a) => Value::Array(a.iter().map(|x| convert(x.get_ref())).collect()),
        DeValue::Table(t) => {
            let mut m = Map::new();
            for (k, x) in t.iter() {
                m.insert(k.get_ref().to_string(), convert(x.get_ref()));
            }
            Value::Object(m)
        }
    }
}

/// A strict table reader: every key must be taken.
struct Obj<'a> {
    at: String,
    map: &'a Map<String, Value>,
    taken: Vec<&'static str>,
}

impl<'a> Obj<'a> {
    fn new(v: &'a Value, at: String) -> Result<Obj<'a>, String> {
        match v {
            Value::Object(map) => Ok(Obj {
                at,
                map,
                taken: Vec::new(),
            }),
            _ => Err(format!("{at}: expected a table")),
        }
    }

    fn opt(&mut self, key: &'static str) -> Option<&'a Value> {
        self.taken.push(key);
        self.map.get(key)
    }

    fn str(&mut self, key: &'static str) -> Result<String, String> {
        let at = format!("{}.{key}", self.at);
        self.opt(key)
            .ok_or_else(|| format!("{at}: missing"))?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{at}: expected a string"))
    }

    fn opt_str(&mut self, key: &'static str) -> Result<Option<String>, String> {
        let at = format!("{}.{key}", self.at);
        self.opt(key)
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{at}: expected a string"))
            })
            .transpose()
    }

    fn len(&mut self, key: &'static str) -> Result<f64, String> {
        let at = format!("{}.{key}", self.at);
        let s = self.str(key)?;
        length(&s).filter(|x| *x > 0.0).ok_or_else(|| {
            format!("{at}: `{s}` is not a positive length with a unit (in, ft or m)")
        })
    }

    fn pair(&mut self, key: &'static str) -> Result<[f64; 2], String> {
        let at = format!("{}.{key}", self.at);
        let a = self
            .opt(key)
            .and_then(Value::as_array)
            .ok_or_else(|| format!("{at}: expected [x, y]"))?;
        match a.as_slice() {
            [x, y] => Ok([
                x.as_f64()
                    .ok_or_else(|| format!("{at}: expected numbers"))?,
                y.as_f64()
                    .ok_or_else(|| format!("{at}: expected numbers"))?,
            ]),
            _ => Err(format!("{at}: expected [x, y]")),
        }
    }

    fn bool(&mut self, key: &'static str) -> Result<bool, String> {
        let at = format!("{}.{key}", self.at);
        self.opt(key)
            .ok_or_else(|| format!("{at}: missing"))?
            .as_bool()
            .ok_or_else(|| format!("{at}: expected true or false"))
    }

    fn finish(self) -> Result<(), String> {
        match self.map.keys().find(|k| !self.taken.contains(&k.as_str())) {
            Some(k) => Err(format!("{}.{k}: unknown key", self.at)),
            None => Ok(()),
        }
    }
}

/// Parses a metadata file's text.
pub fn parse(text: &str) -> Result<Metadata, String> {
    let t = DeTable::parse(text).map_err(|e| format!("toml: {e}"))?;
    let mut root = Map::new();
    for (k, x) in t.get_ref().iter() {
        root.insert(k.get_ref().to_string(), convert(x.get_ref()));
    }
    let root = Value::Object(root);
    let mut o = Obj::new(&root, "metadata".into())?;
    let format = o.str("format")?;
    if format != FORMAT {
        return Err(format!(
            "metadata.format: expected {FORMAT:?}, found {format:?}"
        ));
    }
    if o.opt("schema_version").and_then(Value::as_f64) != Some(1.0) {
        return Err("metadata.schema_version: expected 1".into());
    }
    let sport = o.str("sport")?;
    let mut markings = BTreeMap::new();
    let mut groups: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    for (i, m) in o
        .opt("marking")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let mut mo = Obj::new(m, format!("marking[{i}]"))?;
        let id = mo.str("id")?;
        let u = match mo.str("use")?.as_str() {
            "calibrate" => {
                let nuisance = match mo.opt_str("nuisance")? {
                    Some(g) => {
                        let (sx, sy) = (mo.len("sigma_x")?, mo.len("sigma_y")?);
                        if let Some(&(px, py)) = groups.get(&g)
                            && (px, py) != (sx, sy)
                        {
                            return Err(format!(
                                "marking[{i}]: nuisance group {g} has two different sigmas"
                            ));
                        }
                        groups.insert(g.clone(), (sx, sy));
                        Some((g, sx, sy))
                    }
                    None => None,
                };
                let turn_m = match mo.opt("sigma_turn") {
                    Some(_) if nuisance.is_none() => {
                        return Err(format!("marking[{i}].sigma_turn: needs a nuisance group"));
                    }
                    Some(_) => Some(mo.len("sigma_turn")?),
                    None => None,
                };
                Use::Calibrate {
                    nuisance,
                    turn_m,
                    basis: mo.str("basis")?,
                    source: mo.str("source")?,
                }
            }
            "exclude" => Use::Exclude {
                reason: mo.str("reason")?,
            },
            other => {
                return Err(format!(
                    "marking[{i}].use: `{other}` is not calibrate or exclude"
                ));
            }
        };
        mo.finish()?;
        if markings.insert(id.clone(), u).is_some() {
            return Err(format!("marking[{i}]: `{id}` listed twice"));
        }
    }
    let mut planes = Vec::new();
    for (i, p) in o
        .opt("plane")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
    {
        let mut po = Obj::new(p, format!("plane[{i}]"))?;
        let id = po.str("id")?;
        if notele_core::field::PlaneId::new(&id).is_none() {
            return Err(format!("plane[{i}].id: `{id}` is not a plane id"));
        }
        let kind = match po.str("kind")?.as_str() {
            "vertical" => {
                let facing = po.pair("facing")?;
                if facing[0].hypot(facing[1]) < 1e-9 {
                    return Err(format!("plane[{i}].facing: expected a non-zero direction"));
                }
                PlaneKind::Vertical {
                    origin: po.pair("origin")?,
                    facing,
                    half_width_m: po.len("half_width")?,
                    height_without_top_m: po.len("height_without_top")?,
                    distance_start_m: po.len("distance_start")?,
                }
            }
            "hinged" => PlaneKind::Hinged {
                hinge: po.str("hinge")?,
            },
            "attached" => PlaneKind::Attached {
                nuisance: po.str("nuisance")?,
            },
            other => {
                return Err(format!(
                    "plane[{i}].kind: `{other}` is not vertical, hinged or attached"
                ));
            }
        };
        let dependent = po.bool("dependent")?;
        let prior = po.opt_str("prior")?;
        po.finish()?;
        planes.push(PlaneMeta {
            id,
            kind,
            dependent,
            prior,
        });
    }
    for p in &planes {
        if let PlaneKind::Attached { nuisance } = &p.kind
            && !groups.contains_key(nuisance)
        {
            return Err(format!(
                "plane {}: nuisance group {nuisance} is not any marking's",
                p.id
            ));
        }
    }
    let pole_foot = match o.opt("pole") {
        Some(p) => {
            let mut po = Obj::new(p, "pole".into())?;
            let f = po.str("foot")?;
            po.finish()?;
            Some(f)
        }
        None => None,
    };
    o.finish()?;
    Ok(Metadata {
        sport,
        markings,
        planes,
        pole_foot,
        path: None,
    })
}

/// Loads `path`, or `data/calibration/<sport id>.toml` next to the sport
/// file's `data/` when `path` is `None` and that file exists, or none.
pub fn load(path: Option<&Path>, sport_file: &Path, sport_id: &str) -> Result<Metadata, String> {
    let default = sport_file
        .parent()
        .and_then(Path::parent)
        .map(|d| d.join("calibration").join(format!("{sport_id}.toml")));
    let chosen = match path {
        Some(p) => Some(p.to_path_buf()),
        None => default.filter(|p| p.is_file()),
    };
    let Some(p) = chosen else {
        return Ok(Metadata::none(sport_id));
    };
    let text = std::fs::read_to_string(&p).map_err(|e| format!("{}: {e}", p.display()))?;
    let mut m = parse(&text).map_err(|e| format!("{}: {e}", p.display()))?;
    if m.sport != sport_id {
        return Err(format!(
            "{}: metadata for sport `{}`, calibrating `{sport_id}`",
            p.display(),
            m.sport
        ));
    }
    m.path = Some(p);
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shipped() -> Metadata {
        parse(include_str!("../../../../data/calibration/baseball.toml")).unwrap()
    }

    #[test]
    fn the_shipped_file_pins_the_stated_values() {
        let m = shipped();
        assert_eq!(m.sport, "baseball");
        for box_i in [0, 1] {
            for id in [
                format!("batters_box_side#{box_i}.0"),
                format!("batters_box_side#{box_i}.1"),
                format!("batters_box_end#{box_i}.0"),
                format!("batters_box_end#{box_i}.1"),
            ] {
                match m.use_of(&id) {
                    Some(Use::Calibrate {
                        nuisance: Some((g, sx, sy)),
                        basis,
                        ..
                    }) => {
                        assert_eq!(g, &format!("batters_box_{box_i}"), "{id}");
                        assert_eq!(*sx, 3.0 * 0.0254, "{id}");
                        assert_eq!(*sy, 0.0254, "{id}");
                        assert_eq!(basis, "inferred");
                    }
                    other => panic!("{id}: {other:?}"),
                }
            }
        }
        for k in 0..3 {
            assert!(m.excluded(&format!("catchers_box#{k}")));
        }
        match m.use_of("home_plate") {
            Some(Use::Calibrate {
                nuisance: Some((g, sx, sy)),
                turn_m,
                basis,
                ..
            }) => {
                assert_eq!(g, "plate");
                assert_eq!((*sx, *sy), (0.0254, 0.0254));
                assert_eq!(*turn_m, Some(0.0254));
                assert_eq!(basis, "choice");
            }
            other => panic!("home_plate: {other:?}"),
        }
        assert_eq!(m.markings.len(), 12);
        let front = m.planes.iter().find(|p| p.id == "plate_front").unwrap();
        assert_eq!(
            front.kind,
            PlaneKind::Attached {
                nuisance: "plate".into()
            }
        );
        let pad = m.planes.iter().find(|p| p.id == "backstop_pad").unwrap();
        assert!(pad.dependent);
        assert_eq!(pad.prior.as_deref(), Some("pad-distance"));
        let slope = m.planes.iter().find(|p| p.id == "mound_back").unwrap();
        assert!(!slope.dependent);
        assert_eq!(
            slope.kind,
            PlaneKind::Hinged {
                hinge: "mound_table".into()
            }
        );
        assert_eq!(m.pole_foot.as_deref(), Some("home_plate"));
    }

    #[test]
    fn strict_reading_names_the_key() {
        let text = include_str!("../../../../data/calibration/baseball.toml");
        let e = parse(&text.replacen("sigma_x = \"3 in\"", "sigma_x = \"3\"", 1)).unwrap_err();
        assert!(e.contains("marking[0].sigma_x"), "{e}");
        let e = parse(&text.replacen("use = \"exclude\"", "use = \"maybe\"", 1)).unwrap_err();
        assert!(e.contains(".use"), "{e}");
        let e = parse(&text.replacen("kind = \"hinged\"", "kind = \"hinged\"\ntypo = 1", 1))
            .unwrap_err();
        assert!(e.contains("typo"), "{e}");
        assert_eq!(length("3 in"), Some(3.0 * 0.0254));
        assert_eq!(length("50 ft"), Some(15.24));
        assert_eq!(length("3"), None);
    }
}
