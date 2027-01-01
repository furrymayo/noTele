//! The annotation file (docs/DECISIONS.md D-028): one JSON file per clip,
//! `format = "notele-annotations"`, `schema_version = 2` (D-043, card
//! M2-13a).
//!
//! Version 2 binds the file to what it annotates: `clip.sha256` (the clip
//! file's bytes), `sport.params` (the resolved parameter overrides, a
//! sorted name -> number map) and `sport.field_digest` (SHA-256 of the
//! canonical text of the resolved field geometry, see
//! [`super::check::field_digest`]), so a file is never continued over
//! another clip, preset or geometry. It adds the optional top-level
//! `split` (`tuning` or `held-out`, fixed once set), and per frame
//! `reflections` (polygons of strong floor reflections, the shape and
//! rules of `occluders`) and the optional `shot` (`locked` or `moving`).
//! Version 1 files are still read (for `annotate check`); they carry no
//! identity, so `annotate` refuses to continue one.
//!
//! Image positions are in the image frame of docs/SPEC.md §4.4: pixels of
//! the full raster, origin at the top-left corner of the top-left pixel,
//! pixel `(i, j)` centred at `(i + 0.5, j + 0.5)`. Field features are named
//! by marking id (docs/SPEC.md §9.3.1); the file holds no field
//! coordinates, so a later venue survey (card M2-03) changes where a
//! feature is without touching the annotations.
//!
//! Reading is strict, like the sport format: unknown keys, missing keys,
//! wrong types and non-finite numbers are errors, each with its location.
//! Writing is deterministic: the same annotations always give the same
//! bytes, and every `f64` reads back bit for bit (serde_json
//! `float_roundtrip`, D-022).

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

pub const FORMAT: &str = "notele-annotations";
/// The version written.
pub const SCHEMA_VERSION: u64 = 2;
/// The versions read.
pub const READ_VERSIONS: [u64; 2] = [1, 2];

/// The clip the annotations belong to.
#[derive(Clone, Debug, PartialEq)]
pub struct ClipRef {
    /// Path of the clip relative to the annotation set's root (the
    /// directory holding the manifest), `/`-separated.
    pub path: String,
    /// Frames in the clip; annotated frame numbers are below this.
    pub frames: u32,
    pub width: u32,
    pub height: u32,
    pub rate_num: u32,
    pub rate_den: u32,
    /// Lowercase hex SHA-256 of the clip file's bytes (empty in a version
    /// 1 file, which has none).
    pub sha256: String,
}

/// The sport whose marking ids the annotations use.
#[derive(Clone, Debug, PartialEq)]
pub struct SportRef {
    /// The sport file's `id` (for example `football-ncaa`).
    pub id: String,
    /// The preset name or sport file it was loaded from.
    pub preset: String,
    /// The resolved parameter overrides (`--param`), by name (empty when
    /// none).
    pub params: BTreeMap<String, f64>,
    /// SHA-256 of the canonical text of the resolved field geometry
    /// (empty in a version 1 file).
    pub field_digest: String,
}

/// Which set of the annotated footage a file belongs to
/// (docs/ACCEPTANCE.md §10.1: fixed before tuning, never changed).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Split {
    Tuning,
    HeldOut,
}

impl Split {
    pub fn as_str(self) -> &'static str {
        match self {
            Split::Tuning => "tuning",
            Split::HeldOut => "held-out",
        }
    }

    pub fn parse(s: &str) -> Option<Split> {
        match s {
            "tuning" => Some(Split::Tuning),
            "held-out" => Some(Split::HeldOut),
            _ => None,
        }
    }
}

/// Whether the camera was still on a frame (M2-03 fixed poses, M3-07
/// stillness use locked frames).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shot {
    Locked,
    Moving,
}

impl Shot {
    pub fn as_str(self) -> &'static str {
        match self {
            Shot::Locked => "locked",
            Shot::Moving => "moving",
        }
    }

    pub fn parse(s: &str) -> Option<Shot> {
        match s {
            "locked" => Some(Shot::Locked),
            "moving" => Some(Shot::Moving),
            _ => None,
        }
    }
}

/// What an annotated spot is on the field.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Feature {
    /// Where the centre lines of two markings (stripes or arcs) cross: two
    /// stripes on their extended centre lines; with an arc involved, within
    /// the paint of both. A circle and a line, or two circles, can meet
    /// twice: `which` (card M2-13a) is the index into the candidates
    /// ordered by angle along the first arc's sweep from its start,
    /// required when there are two or more, absent when there is one.
    Crossing {
        a: String,
        b: String,
        which: Option<u32>,
    },
    /// The centre of a stripe marking (the midpoint of its centre line);
    /// meant for short marks.
    Centre { marking: String },
}

impl Feature {
    pub fn kind(&self) -> &'static str {
        match self {
            Feature::Crossing { .. } => "crossing",
            Feature::Centre { .. } => "centre",
        }
    }

    /// A short human-readable name, for messages.
    pub fn describe(&self) -> String {
        match self {
            Feature::Crossing { a, b, which: None } => format!("crossing {a} x {b}"),
            Feature::Crossing {
                a,
                b,
                which: Some(k),
            } => format!("crossing {a} x {b} #{k}"),
            Feature::Centre { marking } => format!("centre of {marking}"),
        }
    }

    /// The same feature whatever the order of a crossing's markings.
    pub fn canonical(&self) -> Feature {
        match self {
            Feature::Crossing { a, b, which } if b < a => Feature::Crossing {
                a: b.clone(),
                b: a.clone(),
                which: *which,
            },
            other => other.clone(),
        }
    }
}

/// One image position: where it was put and where the user clicked.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    pub u: f64,
    pub v: f64,
    /// Where the user clicked; differs from `(u, v)` when snapped.
    pub click_u: f64,
    pub click_v: f64,
    /// `true` when the position was refined from the image (snap).
    pub snapped: bool,
}

impl Placed {
    /// A position placed by hand, exactly where clicked.
    #[cfg(test)]
    pub fn at(u: f64, v: f64) -> Placed {
        Placed {
            u,
            v,
            click_u: u,
            click_v: v,
            snapped: false,
        }
    }
}

/// An annotated field feature on one frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub feature: Feature,
    pub at: Placed,
}

/// Samples on the centre line of one stripe marking (a true line
/// position, docs/ACCEPTANCE.md `REAL-ANN`).
#[derive(Clone, Debug, PartialEq)]
pub struct Trace {
    pub marking: String,
    pub samples: Vec<Placed>,
}

/// A labelled image polyline of one feature (card MB-04; docs/SPEC.md
/// §21.4): a region's vertex or edge, a plane's foot, upright edge, top or
/// hinge, or a standing pole. The label is `<kind>:<name>` from the fixed
/// vocabulary of [`super::curves`]; samples are in the image frame.
#[derive(Clone, Debug, PartialEq)]
pub struct Curve {
    pub label: String,
    pub samples: Vec<Placed>,
}

/// An occluder outline (docs/ACCEPTANCE.md T-MATTE): a closed polygon in
/// image coordinates. A pixel belongs to the occluder when its centre is
/// inside (even-odd rule).
#[derive(Clone, Debug, PartialEq)]
pub struct OccluderMask {
    pub label: String,
    pub vertices: Vec<(f64, f64)>,
}

/// Everything annotated on one frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FrameAnn {
    pub spots: Vec<Spot>,
    pub traces: Vec<Trace>,
    pub occluders: Vec<OccluderMask>,
    /// Strong floor reflections (docs/ACCEPTANCE.md §10.1): outlines like
    /// `occluders`, kept apart (M2-15 measures keying inside them; they
    /// do not change snapping).
    pub reflections: Vec<OccluderMask>,
    /// Feature curves (card MB-04); written only when present, so a file
    /// without them reads and writes exactly as before.
    pub curves: Vec<Curve>,
    pub shot: Option<Shot>,
    pub note: String,
}

impl FrameAnn {
    pub fn is_empty(&self) -> bool {
        self.spots.is_empty()
            && self.traces.is_empty()
            && self.occluders.is_empty()
            && self.reflections.is_empty()
            && self.curves.is_empty()
            && self.shot.is_none()
            && self.note.is_empty()
    }
}

/// One annotation file.
#[derive(Clone, Debug, PartialEq)]
pub struct Annotations {
    /// The `schema_version` the file was read with (`SCHEMA_VERSION` for
    /// a new one); always written as `SCHEMA_VERSION`.
    pub schema_version: u64,
    pub clip: ClipRef,
    pub sport: SportRef,
    pub split: Option<Split>,
    /// Annotated frames by frame number (0 = the clip's first frame).
    pub frames: BTreeMap<u32, FrameAnn>,
}

/// Written into every file so a reader without this source knows the
/// coordinate convention.
pub const ABOUT: &str = "notele-tools annotate (docs/DECISIONS.md D-028, D-043). Image positions use docs/SPEC.md 4.4: full-raster pixels, origin at the top-left corner of the top-left pixel, pixel (i, j) centred at (i + 0.5, j + 0.5). Frame numbers are zero-based decoded frames of the clip file as written (the n-th frame FFmpeg decodes from the file), not camera timecode. Features are named by marking id. A crossing of two markings that meet twice (an arc and a line, two arcs) carries `which`: the index of the crossing meant, ordered by angle along the first arc's sweep from its start. clip.sha256 is the SHA-256 of the clip file; sport.field_digest the SHA-256 of the canonical text of the resolved field geometry (marking ids and geometry, 6 decimals); the file belongs to that clip and geometry only.";

// ---------------------------------------------------------------------------
// Writing
// ---------------------------------------------------------------------------

fn placed_json(p: &Placed) -> Value {
    json!({
        "u": p.u,
        "v": p.v,
        "snapped": p.snapped,
        "click": { "u": p.click_u, "v": p.click_v },
    })
}

fn spot_json(s: &Spot) -> Value {
    let mut m = Map::new();
    m.insert("kind".into(), json!(s.feature.kind()));
    match &s.feature {
        Feature::Crossing { a, b, which } => {
            m.insert("a".into(), json!(a));
            m.insert("b".into(), json!(b));
            if let Some(k) = which {
                m.insert("which".into(), json!(k));
            }
        }
        Feature::Centre { marking } => {
            m.insert("marking".into(), json!(marking));
        }
    }
    if let Value::Object(p) = placed_json(&s.at) {
        m.extend(p);
    }
    Value::Object(m)
}

fn masks_json(masks: &[OccluderMask]) -> Vec<Value> {
    masks
        .iter()
        .map(|o| {
            json!({
                "label": o.label,
                "polygon": o.vertices.iter().map(|&(u, v)| json!({ "u": u, "v": v })).collect::<Vec<_>>(),
            })
        })
        .collect()
}

/// The JSON value of a set of annotations. Frames with nothing on them
/// are left out.
pub fn to_json(a: &Annotations) -> Value {
    let frames: Vec<Value> = a
        .frames
        .iter()
        .filter(|(_, f)| !f.is_empty())
        .map(|(n, f)| {
            let mut m = Map::new();
            m.insert("frame".into(), json!(n));
            m.insert(
                "points".into(),
                json!(f.spots.iter().map(spot_json).collect::<Vec<_>>()),
            );
            m.insert(
                "lines".into(),
                json!(
                    f.traces
                        .iter()
                        .map(|t| json!({
                            "marking": t.marking,
                            "samples": t.samples.iter().map(placed_json).collect::<Vec<_>>(),
                        }))
                        .collect::<Vec<_>>()
                ),
            );
            m.insert("occluders".into(), json!(masks_json(&f.occluders)));
            m.insert("reflections".into(), json!(masks_json(&f.reflections)));
            if !f.curves.is_empty() {
                m.insert(
                    "curves".into(),
                    json!(
                        f.curves
                            .iter()
                            .map(|c| json!({
                                "label": c.label,
                                "samples": c.samples.iter().map(placed_json).collect::<Vec<_>>(),
                            }))
                            .collect::<Vec<_>>()
                    ),
                );
            }
            if let Some(s) = f.shot {
                m.insert("shot".into(), json!(s.as_str()));
            }
            m.insert("note".into(), json!(f.note));
            Value::Object(m)
        })
        .collect();
    let mut top = Map::new();
    top.insert("format".into(), json!(FORMAT));
    top.insert("schema_version".into(), json!(SCHEMA_VERSION));
    top.insert("about".into(), json!(ABOUT));
    top.insert(
        "clip".into(),
        json!({
            "path": a.clip.path,
            "frames": a.clip.frames,
            "width": a.clip.width,
            "height": a.clip.height,
            "frame_rate": { "num": a.clip.rate_num, "den": a.clip.rate_den },
            "sha256": a.clip.sha256,
        }),
    );
    top.insert(
        "sport".into(),
        json!({
            "id": a.sport.id,
            "preset": a.sport.preset,
            "params": a.sport.params,
            "field_digest": a.sport.field_digest,
        }),
    );
    if let Some(s) = a.split {
        top.insert("split".into(), json!(s.as_str()));
    }
    top.insert("frames".into(), json!(frames));
    Value::Object(top)
}

/// One frame's JSON as the file writes it (tests of the feature curves).
#[cfg(test)]
pub fn frame_json_for_test(n: u32, f: &FrameAnn) -> Value {
    let a = Annotations {
        schema_version: SCHEMA_VERSION,
        clip: ClipRef {
            path: "c".into(),
            frames: 10,
            width: 1920,
            height: 1080,
            rate_num: 60000,
            rate_den: 1001,
            sha256: String::new(),
        },
        sport: SportRef {
            id: "s".into(),
            preset: "p".into(),
            params: BTreeMap::new(),
            field_digest: String::new(),
        },
        split: None,
        frames: BTreeMap::from([(n, f.clone())]),
    };
    to_json(&a)["frames"][0].clone()
}

/// Reads one frame's JSON back (tests of the feature curves).
#[cfg(test)]
pub fn frame_from_json_for_test(v: &Value) -> Result<(u32, FrameAnn), String> {
    read_frame(v, "frames[0]", SCHEMA_VERSION)
}

/// The file text: pretty JSON with a trailing newline.
pub fn to_text(a: &Annotations) -> String {
    let mut s = serde_json::to_string_pretty(&to_json(a)).unwrap_or_default();
    s.push('\n');
    s
}

// ---------------------------------------------------------------------------
// Reading
// ---------------------------------------------------------------------------

/// A strict reader over one JSON object: every key must be taken, and
/// [`Obj::finish`] reports the ones nobody asked for.
struct Obj<'a> {
    at: String,
    map: &'a Map<String, Value>,
    taken: Vec<&'static str>,
}

impl<'a> Obj<'a> {
    fn new(v: &'a Value, at: impl Into<String>) -> Result<Obj<'a>, String> {
        let at = at.into();
        match v {
            Value::Object(map) => Ok(Obj {
                at,
                map,
                taken: Vec::new(),
            }),
            _ => Err(format!("{at}: expected an object")),
        }
    }

    fn get(&mut self, key: &'static str) -> Result<&'a Value, String> {
        self.taken.push(key);
        self.map
            .get(key)
            .ok_or_else(|| format!("{}: missing key `{key}`", self.at))
    }

    /// An optional key: `None` when absent.
    fn maybe(&mut self, key: &'static str) -> Option<&'a Value> {
        self.taken.push(key);
        self.map.get(key)
    }

    fn here(&self, key: &str) -> String {
        format!("{}.{key}", self.at)
    }

    /// An optional string key.
    fn maybe_str(&mut self, key: &'static str) -> Result<Option<String>, String> {
        let at = self.here(key);
        self.maybe(key)
            .map(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .ok_or_else(|| format!("{at}: expected a string"))
            })
            .transpose()
    }

    fn str(&mut self, key: &'static str) -> Result<String, String> {
        let at = self.here(key);
        self.get(key)?
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| format!("{at}: expected a string"))
    }

    fn bool(&mut self, key: &'static str) -> Result<bool, String> {
        let at = self.here(key);
        self.get(key)?
            .as_bool()
            .ok_or_else(|| format!("{at}: expected true or false"))
    }

    fn u32(&mut self, key: &'static str) -> Result<u32, String> {
        let at = self.here(key);
        self.get(key)?
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| format!("{at}: expected a whole number from 0 to 4294967295"))
    }

    /// An optional whole number from 0 to 4294967295.
    fn maybe_u32(&mut self, key: &'static str) -> Result<Option<u32>, String> {
        let at = self.here(key);
        self.maybe(key)
            .map(|v| {
                v.as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| format!("{at}: expected a whole number from 0 to 4294967295"))
            })
            .transpose()
    }

    fn f64(&mut self, key: &'static str) -> Result<f64, String> {
        let at = self.here(key);
        self.get(key)?
            .as_f64()
            .filter(|x| x.is_finite())
            .ok_or_else(|| format!("{at}: expected a finite number"))
    }

    fn array(&mut self, key: &'static str) -> Result<&'a Vec<Value>, String> {
        let at = self.here(key);
        self.get(key)?
            .as_array()
            .ok_or_else(|| format!("{at}: expected an array"))
    }

    fn finish(self) -> Result<(), String> {
        let mut extra: Vec<&String> = self
            .map
            .keys()
            .filter(|k| !self.taken.contains(&k.as_str()))
            .collect();
        extra.sort();
        match extra.first() {
            None => Ok(()),
            Some(k) => Err(format!("{}: unknown key `{k}`", self.at)),
        }
    }
}

fn read_uv(v: &Value, at: &str) -> Result<(f64, f64), String> {
    let mut o = Obj::new(v, at)?;
    let u = o.f64("u")?;
    let w = o.f64("v")?;
    o.finish()?;
    Ok((u, w))
}

/// Reads the position keys of a point or sample from `o`.
fn read_placed(o: &mut Obj<'_>) -> Result<Placed, String> {
    let u = o.f64("u")?;
    let v = o.f64("v")?;
    let snapped = o.bool("snapped")?;
    let at = o.here("click");
    let (click_u, click_v) = read_uv(o.get("click")?, &at)?;
    Ok(Placed {
        u,
        v,
        click_u,
        click_v,
        snapped,
    })
}

fn read_spot(v: &Value, at: &str) -> Result<Spot, String> {
    let mut o = Obj::new(v, at)?;
    let kind = o.str("kind")?;
    let feature = match kind.as_str() {
        "crossing" => Feature::Crossing {
            a: o.str("a")?,
            b: o.str("b")?,
            which: o.maybe_u32("which")?,
        },
        "centre" => Feature::Centre {
            marking: o.str("marking")?,
        },
        other => {
            return Err(format!(
                "{at}.kind: unknown point kind `{other}` (crossing or centre)"
            ));
        }
    };
    let at_pos = read_placed(&mut o)?;
    o.finish()?;
    Ok(Spot {
        feature,
        at: at_pos,
    })
}

fn read_trace(v: &Value, at: &str) -> Result<Trace, String> {
    let mut o = Obj::new(v, at)?;
    let marking = o.str("marking")?;
    let mut samples = Vec::new();
    for (i, s) in o.array("samples")?.iter().enumerate() {
        let mut so = Obj::new(s, format!("{at}.samples[{i}]"))?;
        samples.push(read_placed(&mut so)?);
        so.finish()?;
    }
    o.finish()?;
    Ok(Trace { marking, samples })
}

fn read_occluder(v: &Value, at: &str) -> Result<OccluderMask, String> {
    let mut o = Obj::new(v, at)?;
    let label = o.str("label")?;
    let mut vertices = Vec::new();
    for (i, p) in o.array("polygon")?.iter().enumerate() {
        vertices.push(read_uv(p, &format!("{at}.polygon[{i}]"))?);
    }
    o.finish()?;
    Ok(OccluderMask { label, vertices })
}

fn read_frame(v: &Value, at: &str, version: u64) -> Result<(u32, FrameAnn), String> {
    let mut o = Obj::new(v, at)?;
    let n = o.u32("frame")?;
    let mut f = FrameAnn::default();
    for (i, s) in o.array("points")?.iter().enumerate() {
        f.spots.push(read_spot(s, &format!("{at}.points[{i}]"))?);
    }
    for (i, t) in o.array("lines")?.iter().enumerate() {
        f.traces.push(read_trace(t, &format!("{at}.lines[{i}]"))?);
    }
    for (i, p) in o.array("occluders")?.iter().enumerate() {
        f.occluders
            .push(read_occluder(p, &format!("{at}.occluders[{i}]"))?);
    }
    if version >= 2 {
        for (i, p) in o.array("reflections")?.iter().enumerate() {
            f.reflections
                .push(read_occluder(p, &format!("{at}.reflections[{i}]"))?);
        }
        if let Some(curves) = o.maybe("curves") {
            let list = curves
                .as_array()
                .ok_or_else(|| format!("{at}.curves: expected an array"))?;
            for (i, c) in list.iter().enumerate() {
                let cat = format!("{at}.curves[{i}]");
                let mut co = Obj::new(c, cat.clone())?;
                let label = co.str("label")?;
                let mut samples = Vec::new();
                for (k, s) in co.array("samples")?.iter().enumerate() {
                    let mut so = Obj::new(s, format!("{cat}.samples[{k}]"))?;
                    samples.push(read_placed(&mut so)?);
                    so.finish()?;
                }
                co.finish()?;
                f.curves.push(Curve { label, samples });
            }
        }
        if let Some(s) = o.maybe_str("shot")? {
            f.shot = Some(
                Shot::parse(&s)
                    .ok_or_else(|| format!("{at}.shot: `{s}` is not locked or moving"))?,
            );
        }
    }
    f.note = o.str("note")?;
    o.finish()?;
    Ok((n, f))
}

/// Parses annotations from a JSON value (structure only; see
/// [`super::check::validate`] for the checks against the clip and sport).
pub fn from_json(v: &Value) -> Result<Annotations, String> {
    let mut o = Obj::new(v, "annotations")?;
    let format = o.str("format")?;
    if format != FORMAT {
        return Err(format!("annotations.format: `{format}` is not `{FORMAT}`"));
    }
    let version = o
        .get("schema_version")?
        .as_u64()
        .ok_or("annotations.schema_version: expected a whole number")?;
    if !READ_VERSIONS.contains(&version) {
        return Err(format!(
            "unsupported schema_version {version} (this build reads {READ_VERSIONS:?}, writes {SCHEMA_VERSION})"
        ));
    }
    o.str("about")?;
    let mut c = Obj::new(o.get("clip")?, "annotations.clip")?;
    let path = c.str("path")?;
    let frames = c.u32("frames")?;
    let width = c.u32("width")?;
    let height = c.u32("height")?;
    let mut r = Obj::new(c.get("frame_rate")?, "annotations.clip.frame_rate")?;
    let rate_num = r.u32("num")?;
    let rate_den = r.u32("den")?;
    r.finish()?;
    let sha256 = if version >= 2 {
        let d = c.str("sha256")?;
        check_hex_digest(&d, "annotations.clip.sha256")?;
        d
    } else {
        String::new()
    };
    c.finish()?;
    let mut s = Obj::new(o.get("sport")?, "annotations.sport")?;
    let id = s.str("id")?;
    let preset = s.str("preset")?;
    let (params, field_digest) = if version >= 2 {
        let mut params = BTreeMap::new();
        let pv = s.get("params")?;
        let pm = pv
            .as_object()
            .ok_or("annotations.sport.params: expected an object")?;
        for (k, v) in pm {
            let x = v
                .as_f64()
                .filter(|x| x.is_finite())
                .ok_or_else(|| format!("annotations.sport.params.{k}: expected a finite number"))?;
            params.insert(k.clone(), x);
        }
        let d = s.str("field_digest")?;
        check_hex_digest(&d, "annotations.sport.field_digest")?;
        (params, d)
    } else {
        (BTreeMap::new(), String::new())
    };
    s.finish()?;
    let split = if version >= 2 {
        match o.maybe_str("split")? {
            Some(x) => Some(
                Split::parse(&x)
                    .ok_or_else(|| format!("annotations.split: `{x}` is not tuning or held-out"))?,
            ),
            None => None,
        }
    } else {
        None
    };
    let mut out = BTreeMap::new();
    for (i, f) in o.array("frames")?.iter().enumerate() {
        let (n, fa) = read_frame(f, &format!("annotations.frames[{i}]"), version)?;
        if out.insert(n, fa).is_some() {
            return Err(format!(
                "annotations.frames[{i}]: frame {n} appears more than once"
            ));
        }
    }
    o.finish()?;
    Ok(Annotations {
        schema_version: version,
        clip: ClipRef {
            path,
            frames,
            width,
            height,
            rate_num,
            rate_den,
            sha256,
        },
        sport: SportRef {
            id,
            preset,
            params,
            field_digest,
        },
        split,
        frames: out,
    })
}

/// A lowercase hex SHA-256: 64 hex digits.
fn check_hex_digest(d: &str, at: &str) -> Result<(), String> {
    if d.len() == 64
        && d.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        Ok(())
    } else {
        Err(format!(
            "{at}: expected 64 lowercase hex digits (a SHA-256)"
        ))
    }
}

/// Parses an annotation file's text.
pub fn from_text(text: &str) -> Result<Annotations, String> {
    let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
    from_json(&v)
}

/// Reads an annotation file.
pub fn read(path: &std::path::Path) -> Result<Annotations, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    from_text(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Writes an annotation file atomically (a temporary file in the same
/// directory, then a rename), creating the directory if needed.
pub fn write(path: &std::path::Path, a: &Annotations) -> Result<(), String> {
    if let Some(dir) = path.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, to_text(a)).map_err(|e| format!("{}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{}: {e}", path.display()))
}
