use super::*;
use toml::de::{DeTable, DeValue};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlateHeaderInfo {
    pub data_name: String,
    pub data_sha256: String,
}

fn hash(s: &str, key: &str) -> Result<(), PlateError> {
    if s.len() != 64
        || !s
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(error(key, "expected 64 lowercase hexadecimal digits"));
    }
    Ok(())
}
fn data_name(s: &str) -> Result<(), PlateError> {
    if s.is_empty()
        || s == "."
        || s == ".."
        || s.contains(['/', '\\', ':'])
        || s.chars().any(char::is_control)
    {
        return Err(error("data", "expected file name only"));
    }
    Ok(())
}
impl Plate {
    pub(super) fn check(&self) -> Result<(), PlateError> {
        if self.revision == 0 {
            return Err(error("revision", "must be >= 1"));
        }
        let (w, h) = self.region.dimensions()?;
        if self.width != w {
            return Err(error("width", "does not match region texel grid"));
        }
        if self.height != h {
            return Err(error("height", "does not match region texel grid"));
        }
        let n = w as usize * h as usize;
        for (key, plane) in [("y", &self.y), ("cb", &self.cb), ("cr", &self.cr)] {
            if plane.len() != n {
                return Err(error(key, "plane length differs from texel grid"));
            }
            if plane.iter().any(|v| !v.is_finite()) {
                return Err(error(key, "non-finite sample"));
            }
        }
        if self.valid.len() != n || self.valid.iter().any(|v| *v > 1) {
            return Err(error("valid", "expected one byte 0 or 1 per texel"));
        }
        hash(&self.source.clip_sha256, "source.clip_sha256")?;
        if self.source.frames.is_empty() {
            return Err(error("source.frames", "must not be empty"));
        }
        if self.source.view.is_empty() {
            return Err(error("source.view", "must not be empty"));
        }
        if self.source.captured_by.is_empty() {
            return Err(error("source.captured_by", "must not be empty"));
        }
        if self.patches.len() > MAX_PATCHES {
            return Err(error("patch", "too many patches"));
        }
        for p in &self.patches {
            if !p.centre.iter().all(|v| v.is_finite()) {
                return Err(error("patch.centre", "must be finite"));
            }
            if !p.size_m.is_finite() || p.size_m != PATCH_M {
                return Err(error("patch.size_m", "must equal PATCH_M in schema 1"));
            }
            if !inside(self.region.region, p.centre) {
                return Err(error("patch.centre", "outside region"));
            }
        }
        Ok(())
    }
    pub fn data_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.valid.len() * 13);
        for p in [&self.y, &self.cb, &self.cr] {
            for v in p {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        out.extend_from_slice(&self.valid);
        out
    }
    /// Caller computes/checks SHA-256 over the exact binary bytes (D-047 c).
    pub fn header_toml(&self, name: &str, sha256: &str) -> Result<String, PlateError> {
        self.check()?;
        data_name(name)?;
        hash(sha256, "data_sha256")?;
        let q = crate::preset::toml_string;
        let mut out = format!(
            "format = \"notele-plate\"\nschema_version = 1\nrevision = {}\ngraphic_id = {}\ngraphic = {:?}\nregion = {:?}\ntexel_m = {:?}\nwidth = {}\nheight = {}\ndata = {}\ndata_sha256 = {}\n",
            self.revision,
            self.region.graphic_id,
            self.region.graphic,
            self.region.region,
            TEXEL_M,
            self.width,
            self.height,
            q(name),
            q(sha256)
        );
        if self.patches.is_empty() {
            out.push_str("patch = []\n");
        }
        out.push_str(&format!(
            "\n[source]\nclip_sha256 = {}\nframes = {:?}\nview = {}\ncaptured_by = {}\n",
            q(&self.source.clip_sha256),
            self.source.frames,
            q(&self.source.view),
            q(&self.source.captured_by)
        ));
        for p in &self.patches {
            out.push_str(&format!(
                "\n[[patch]]\ncentre = {:?}\nsize_m = {:?}\n",
                p.centre, p.size_m
            ));
        }
        Ok(out)
    }
    pub fn parse(header: &str, data: &[u8]) -> Result<(Self, PlateHeaderInfo), PlateError> {
        if header.len() > crate::preset::MAX_FILE_BYTES {
            return Err(error("header", "file exceeds size limit"));
        }
        let root = DeTable::parse(header).map_err(|e| error("toml", &e.to_string()))?;
        let mut r = Reader::new(root.get_ref(), "");
        if r.text("format")? != "notele-plate" {
            return Err(error("format", "expected notele-plate"));
        }
        if r.uint("schema_version")? != 1 {
            return Err(error("schema_version", "expected 1"));
        }
        let revision = r.uint("revision")?;
        let graphic_id = r.u32("graphic_id")?;
        let graphic = r.numbers("graphic")?;
        let region = PlateRegion::around(graphic_id, graphic)?;
        if r.numbers::<4>("region")? != region.region {
            return Err(error("region", "must be graphic grown by MARGIN_M"));
        }
        if r.number("texel_m")? != TEXEL_M {
            return Err(error("texel_m", "must equal TEXEL_M in schema 1"));
        }
        let width = r.u32("width")?;
        let height = r.u32("height")?;
        let (w, h) = region.dimensions()?;
        if width != w {
            return Err(error("width", "does not match region texel grid"));
        }
        if height != h {
            return Err(error("height", "does not match region texel grid"));
        }
        let n = w as usize * h as usize;
        if data.len() != n * 13 {
            return Err(error("data", "wrong data length for texel grid"));
        }
        let name = r.text("data")?;
        data_name(&name)?;
        let sha256 = r.text("data_sha256")?;
        hash(&sha256, "data_sha256")?;
        let mut s = r.table("source")?;
        let clip_sha256 = s.text("clip_sha256")?;
        let frames = s
            .array("frames")?
            .iter()
            .enumerate()
            .map(|(i, v)| {
                unsigned(v.get_ref(), &format!("source.frames[{i}]")).and_then(|n| {
                    u32::try_from(n).map_err(|_| error("source.frames", "integer exceeds u32"))
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        let source = PlateSource {
            clip_sha256,
            frames,
            view: s.text("view")?,
            captured_by: s.text("captured_by")?,
        };
        s.finish()?;
        let mut patches = Vec::new();
        for (i, v) in r.array("patch")?.iter().enumerate() {
            let path = format!("patch[{i}]");
            let DeValue::Table(t) = v.get_ref() else {
                return Err(error(&path, "expected table"));
            };
            let mut p = Reader::new(t, &path);
            patches.push(SensorPatch {
                centre: p.numbers("centre")?,
                size_m: p.number("size_m")?,
            });
            p.finish()?;
        }
        r.finish()?;
        let planes: Vec<Vec<f32>> = data[..n * 12]
            .chunks_exact(n * 4)
            .map(|plane| {
                plane
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|b| f32::from_le_bytes(*b))
                    .collect()
            })
            .collect();
        let mut planes = planes.into_iter();
        let mut plate = Self {
            revision,
            region,
            width,
            height,
            y: planes.next().unwrap_or_default(),
            cb: planes.next().unwrap_or_default(),
            cr: planes.next().unwrap_or_default(),
            valid: data[n * 12..].to_vec(),
            patches,
            source,
            support: None,
        };
        plate.check()?;
        // D-060 (e): the sensor-patch choice is re-derived from the hashed
        // texels; a plate stored under another rule must be re-captured.
        if choose_patches(&plate) != plate.patches {
            return Err(error(
                "patch",
                "stale selection: differs from the D-060 choice recomputed from the texels (re-capture the plate)",
            ));
        }
        // Derived from the hashed texels just read, never stored separately.
        plate.support = PlateSupport::of_plate(&plate).map(Arc::new);
        Ok((
            plate,
            PlateHeaderInfo {
                data_name: name,
                data_sha256: sha256,
            },
        ))
    }
}

struct Reader<'a, 't> {
    table: &'a DeTable<'t>,
    path: String,
    read: Vec<String>,
}
impl<'a, 't> Reader<'a, 't> {
    fn new(table: &'a DeTable<'t>, path: &str) -> Self {
        Self {
            table,
            path: path.into(),
            read: Vec::new(),
        }
    }
    fn key(&self, key: &str) -> String {
        if self.path.is_empty() {
            key.into()
        } else {
            format!("{}.{key}", self.path)
        }
    }
    fn value(&mut self, key: &str) -> Result<&'a DeValue<'t>, PlateError> {
        self.read.push(key.into());
        self.table
            .iter()
            .find(|(k, _)| k.get_ref() == key)
            .map(|(_, v)| v.get_ref())
            .ok_or_else(|| error(&self.key(key), "missing required key"))
    }
    fn text(&mut self, key: &str) -> Result<String, PlateError> {
        let path = self.key(key);
        match self.value(key)? {
            DeValue::String(s) => Ok(s.to_string()),
            _ => Err(error(&path, "expected string")),
        }
    }
    fn uint(&mut self, key: &str) -> Result<u64, PlateError> {
        let path = self.key(key);
        unsigned(self.value(key)?, &path)
    }
    fn u32(&mut self, key: &str) -> Result<u32, PlateError> {
        u32::try_from(self.uint(key)?).map_err(|_| error(&self.key(key), "integer exceeds u32"))
    }
    fn number(&mut self, key: &str) -> Result<f64, PlateError> {
        let path = self.key(key);
        number(self.value(key)?, &path)
    }
    fn array(&mut self, key: &str) -> Result<&'a toml::de::DeArray<'t>, PlateError> {
        let path = self.key(key);
        match self.value(key)? {
            DeValue::Array(a) => Ok(a),
            _ => Err(error(&path, "expected array")),
        }
    }
    fn numbers<const N: usize>(&mut self, key: &str) -> Result<[f64; N], PlateError> {
        let path = self.key(key);
        let a = self.array(key)?;
        let v = a
            .iter()
            .enumerate()
            .map(|(i, v)| number(v.get_ref(), &format!("{path}[{i}]")))
            .collect::<Result<Vec<_>, _>>()?;
        v.try_into().map_err(|_| error(&path, "wrong array length"))
    }
    fn table(&mut self, key: &str) -> Result<Reader<'a, 't>, PlateError> {
        let path = self.key(key);
        match self.value(key)? {
            DeValue::Table(t) => Ok(Reader::new(t, &path)),
            _ => Err(error(&path, "expected table")),
        }
    }
    fn finish(self) -> Result<(), PlateError> {
        for (k, _) in self.table.iter() {
            if !self.read.iter().any(|v| v == k.get_ref()) {
                return Err(error(&self.key(k.get_ref()), "unknown key"));
            }
        }
        Ok(())
    }
}
fn unsigned(v: &DeValue<'_>, key: &str) -> Result<u64, PlateError> {
    match v {
        DeValue::Integer(i) => u64::from_str_radix(i.as_str().trim_start_matches('+'), i.radix())
            .map_err(|_| error(key, "expected unsigned integer")),
        _ => Err(error(key, "expected unsigned integer")),
    }
}
fn number(v: &DeValue<'_>, key: &str) -> Result<f64, PlateError> {
    let x = match v {
        DeValue::Float(f) => f
            .as_str()
            .parse::<f64>()
            .map_err(|_| error(key, "expected finite number"))?,
        _ => {
            return Err(error(
                key,
                "expected float (decimal point or exponent required)",
            ));
        }
    };
    if !x.is_finite() {
        return Err(error(key, "expected finite number"));
    }
    Ok(x)
}
