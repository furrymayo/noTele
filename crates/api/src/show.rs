//! Show files (`format = "notele-show"`, schema 1; card M5-10, D-040): what
//! the control process loads for a show: the sport file and its preset, and
//! the graphics files whose images come with it (SPEC §9.5). Unknown keys
//! are errors; every problem is reported with `file:line:col`, and a show
//! with any problem is refused whole (nothing fails open).
//!
//! ```toml
//! format = "notele-show"
//! schema_version = 1
//! name = "Court test"                   # optional; default: the file stem
//! sport = "../sports/basketball.toml"   # path relative to this file
//! preset = "ncaa"                       # optional
//! graphics = ["../graphics/bb-test.toml"]  # one or more, relative to this file
//! images = "images"                     # optional: where every graphics
//!                                       # file's images are; default beside
//!                                       # each graphics file
//! ```
//!
//! The venue file is not part of schema 1: its format is M2-03's (D-031,
//! "not decided here"), and the render owns the fixed pose that uses it.
//! Real shows live outside git; the repository holds only test material.

use std::fmt;
use std::path::{Path, PathBuf};

use notele_core::gate::GateThresholds;
use notele_core::hash;
use notele_core::scene::{
    Graphic, ImageId, MAX_IMAGE_SIDE, MAX_IMAGES_PER_CHANNEL, SceneImage, Shape,
};
use notele_core::sport::graphics::GraphicsFile;
use notele_core::sport::{LoadOptions, SportDefinition};
use toml::Spanned;
use toml::de::{DeTable, DeValue};

/// `format` value of a show file.
pub const FORMAT: &str = "notele-show";
pub const SCHEMA_VERSION: i64 = 1;
/// Largest show file accepted, bytes.
pub const MAX_FILE_BYTES: usize = 64 * 1024;
/// Largest image file read, bytes (a 4096 x 4096 RGBA PNG is well under).
pub const MAX_IMAGE_FILE_BYTES: u64 = 128 << 20;

/// One problem with a show, located when it has a place.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowProblem {
    /// `file:line:col` when known.
    pub location: Option<String>,
    pub message: String,
}

impl fmt::Display for ShowProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.location {
            Some(l) => write!(f, "{l}: {}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

/// Every problem found; never a partial show.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowErrors {
    pub problems: Vec<ShowProblem>,
}

impl fmt::Display for ShowErrors {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, p) in self.problems.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{p}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ShowErrors {}

impl ShowErrors {
    fn one(location: Option<String>, message: impl Into<String>) -> ShowErrors {
        ShowErrors {
            problems: vec![ShowProblem {
                location,
                message: message.into(),
            }],
        }
    }
}

/// The parsed (not yet loaded) show file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowFile {
    pub name: String,
    pub sport: PathBuf,
    pub preset: Option<String>,
    pub graphics: Vec<PathBuf>,
    pub images: Option<PathBuf>,
}

/// One graphic of a loaded show with where it came from.
#[derive(Clone, Debug, PartialEq)]
pub struct ShowGraphic {
    pub graphic: Graphic,
    /// The graphics file's `name` for the graphic.
    pub name: String,
    /// Which graphics file (as written in the show file).
    pub source: PathBuf,
}

/// A show whose every file and image was read and checked.
#[derive(Clone, Debug)]
pub struct LoadedShow {
    pub name: String,
    pub path: PathBuf,
    pub sport: SportDefinition,
    pub preset: Option<String>,
    pub graphics: Vec<ShowGraphic>,
    pub images: Vec<SceneImage>,
    pub thresholds: GateThresholds,
    /// SHA-256 over everything the show was loaded from: the show file's,
    /// the sport file's and each graphics file's text, in order, and each
    /// image's SHA-256 ([`ShowDigest`]). Control's live state is restored
    /// only onto a show with the same digest (D-068 i).
    pub digest: [u8; 32],
}

/// Builds [`LoadedShow::digest`]: each piece is fed with a label and its
/// length, so moving bytes between pieces changes the digest.
#[derive(Clone, Debug)]
pub struct ShowDigest(hash::Sha256);

impl Default for ShowDigest {
    fn default() -> Self {
        ShowDigest::new()
    }
}

impl ShowDigest {
    pub fn new() -> ShowDigest {
        let mut h = hash::Sha256::new();
        h.update(b"notele-show-digest/1");
        ShowDigest(h)
    }

    pub fn piece(&mut self, label: &str, bytes: &[u8]) {
        self.0.update(&(label.len() as u64).to_le_bytes());
        self.0.update(label.as_bytes());
        self.0.update(&(bytes.len() as u64).to_le_bytes());
        self.0.update(bytes);
    }

    pub fn finish(self) -> [u8; 32] {
        self.0.finish()
    }
}

/// Lower-case hex of a digest.
pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn line_col(text: &str, offset: usize) -> (u32, u32) {
    let upto = &text[..offset.min(text.len())];
    let line = upto.matches('\n').count() as u32 + 1;
    let col = upto.rsplit('\n').next().map_or(0, |s| s.chars().count()) as u32 + 1;
    (line, col)
}

fn loc(origin: &str, text: &str, span: std::ops::Range<usize>) -> Option<String> {
    let (l, c) = line_col(text, span.start);
    Some(format!("{origin}:{l}:{c}"))
}

impl ShowFile {
    /// Parses a show file's text. `origin` (the path) is used in messages
    /// and as the default name's source.
    pub fn from_toml_str(origin: &str, text: &str) -> Result<ShowFile, ShowErrors> {
        if text.len() > MAX_FILE_BYTES {
            return Err(ShowErrors::one(
                Some(format!("{origin}:1:1")),
                format!(
                    "file is {} bytes; the limit is {MAX_FILE_BYTES}",
                    text.len()
                ),
            ));
        }
        let table = DeTable::parse(text).map_err(|e| {
            let off = e.span().map_or(0, |s| s.start);
            ShowErrors::one(
                loc(origin, text, off..off),
                format!("TOML syntax: {}", e.message()),
            )
        })?;
        let mut problems = Vec::new();
        let mut name = None;
        let mut sport = None;
        let mut preset = None;
        let mut graphics = None;
        let mut images = None;
        let mut format_ok = false;
        let mut schema_ok = false;
        for (k, v) in table.get_ref().iter() {
            let at = |p: &mut Vec<ShowProblem>, s: &Spanned<DeValue<'_>>, m: String| {
                p.push(ShowProblem {
                    location: loc(origin, text, s.span()),
                    message: m,
                })
            };
            match k.get_ref().as_ref() {
                "format" => match v.get_ref() {
                    DeValue::String(s) if s.as_ref() == FORMAT => format_ok = true,
                    _ => at(
                        &mut problems,
                        v,
                        format!("format: expected the string \"{FORMAT}\""),
                    ),
                },
                "schema_version" => match v.get_ref() {
                    DeValue::Integer(i)
                        if i64::from_str_radix(i.as_str(), i.radix()) == Ok(SCHEMA_VERSION) =>
                    {
                        schema_ok = true
                    }
                    _ => at(
                        &mut problems,
                        v,
                        format!("schema_version: expected the integer {SCHEMA_VERSION}"),
                    ),
                },
                "name" => match v.get_ref() {
                    DeValue::String(s) if !s.trim().is_empty() && s.chars().count() <= 80 => {
                        name = Some(s.to_string())
                    }
                    _ => at(
                        &mut problems,
                        v,
                        "name: expected a non-empty string of at most 80 characters".to_owned(),
                    ),
                },
                "sport" => match v.get_ref() {
                    DeValue::String(s) if !s.is_empty() => sport = Some(PathBuf::from(s.as_ref())),
                    _ => at(&mut problems, v, "sport: expected a path string".to_owned()),
                },
                "preset" => match v.get_ref() {
                    DeValue::String(s) if !s.is_empty() => preset = Some(s.to_string()),
                    _ => at(
                        &mut problems,
                        v,
                        "preset: expected a name string".to_owned(),
                    ),
                },
                "images" => match v.get_ref() {
                    DeValue::String(s) if !s.is_empty() => images = Some(PathBuf::from(s.as_ref())),
                    _ => at(
                        &mut problems,
                        v,
                        "images: expected a directory path string".to_owned(),
                    ),
                },
                "graphics" => match v.get_ref() {
                    DeValue::Array(a) if !a.is_empty() => {
                        let mut paths = Vec::new();
                        for item in a {
                            match item.get_ref() {
                                DeValue::String(s) if !s.is_empty() => {
                                    paths.push(PathBuf::from(s.as_ref()))
                                }
                                _ => at(
                                    &mut problems,
                                    item,
                                    "graphics: each entry is a path string".to_owned(),
                                ),
                            }
                        }
                        graphics = Some(paths);
                    }
                    _ => at(
                        &mut problems,
                        v,
                        "graphics: expected a non-empty array of path strings".to_owned(),
                    ),
                },
                other => problems.push(ShowProblem {
                    location: loc(origin, text, k.span()),
                    message: format!("unknown key `{other}`"),
                }),
            }
        }
        let top = loc(origin, text, 0..0);
        if !format_ok {
            problems.push(ShowProblem {
                location: top.clone(),
                message: format!("format = \"{FORMAT}\" is required"),
            });
        }
        if !schema_ok {
            problems.push(ShowProblem {
                location: top.clone(),
                message: format!("schema_version = {SCHEMA_VERSION} is required"),
            });
        }
        if sport.is_none() {
            problems.push(ShowProblem {
                location: top.clone(),
                message: "sport is required".to_owned(),
            });
        }
        if graphics.is_none() {
            problems.push(ShowProblem {
                location: top.clone(),
                message: "graphics is required".to_owned(),
            });
        }
        if !problems.is_empty() {
            return Err(ShowErrors { problems });
        }
        let stem = Path::new(origin)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| origin.to_owned());
        Ok(ShowFile {
            name: name.unwrap_or(stem),
            // Checked above: both are Some when problems is empty.
            sport: sport.unwrap_or_default(),
            preset,
            graphics: graphics.unwrap_or_default(),
            images,
        })
    }
}

/// PNG header facts (signature, IHDR) read without decoding the picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PngHeader {
    pub width: u32,
    pub height: u32,
}

/// Reads the PNG signature and IHDR (PNG spec §5.2, §11.2.1): 8 signature
/// bytes, then a 13-byte IHDR chunk whose first 8 data bytes are width and
/// height, big-endian. Anything else is "not a PNG".
pub fn png_header(bytes: &[u8]) -> Result<PngHeader, &'static str> {
    const SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    if bytes.len() < 33 || bytes[..8] != SIG {
        return Err("not a PNG file (bad signature)");
    }
    if bytes[8..12] != [0, 0, 0, 13] || &bytes[12..16] != b"IHDR" {
        return Err("not a PNG file (first chunk is not IHDR)");
    }
    let width = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let height = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if width == 0 || height == 0 {
        return Err("PNG has a zero dimension");
    }
    Ok(PngHeader { width, height })
}

fn read_text(path: &Path, what: &str) -> Result<String, ShowErrors> {
    std::fs::read_to_string(path).map_err(|e| {
        ShowErrors::one(
            Some(format!("{}:1:1", path.display())),
            format!("{what} could not be read: {e}"),
        )
    })
}

/// Loads a show file and everything it names. Paths in the file resolve
/// against the show file's directory.
pub fn load_show(show_path: &Path) -> Result<LoadedShow, ShowErrors> {
    let origin = show_path.display().to_string();
    let text = read_text(show_path, "show file")?;
    let file = ShowFile::from_toml_str(&origin, &text)?;
    let dir = show_path.parent().unwrap_or(Path::new("."));
    load_show_from(show_path, dir, &file, &text)
}

fn load_show_from(
    show_path: &Path,
    dir: &Path,
    file: &ShowFile,
    show_text: &str,
) -> Result<LoadedShow, ShowErrors> {
    let mut digest = ShowDigest::new();
    digest.piece("show", show_text.as_bytes());
    let sport_path = dir.join(&file.sport);
    let sport_text = read_text(&sport_path, "sport file")?;
    digest.piece("sport", sport_text.as_bytes());
    let options = LoadOptions {
        preset: file.preset.clone(),
        overrides: Vec::new(),
    };
    let sport = SportDefinition::from_toml_str_with(
        &sport_path.display().to_string(),
        &sport_text,
        &options,
    )
    .map_err(|e| ShowErrors {
        problems: e
            .errors
            .iter()
            .map(|x| ShowProblem {
                location: Some(format!("{}:{}:{}", x.origin, x.line, x.col)),
                message: format!("{}: {}", x.key, x.message),
            })
            .collect(),
    })?;
    let mut problems = Vec::new();
    let mut graphics: Vec<ShowGraphic> = Vec::new();
    let mut images: Vec<SceneImage> = Vec::new();
    let mut next_image = 1u32;
    for gpath in &file.graphics {
        let full = dir.join(gpath);
        let gtext = match read_text(&full, "graphics file") {
            Ok(t) => t,
            Err(e) => {
                problems.extend(e.problems);
                continue;
            }
        };
        digest.piece("graphics", gtext.as_bytes());
        let gfile = match GraphicsFile::from_toml_str(&full.display().to_string(), &gtext, &sport) {
            Ok(g) => g,
            Err(e) => {
                problems.extend(e.errors.iter().map(|x| ShowProblem {
                    location: Some(format!("{}:{}:{}", x.origin, x.line, x.col)),
                    message: format!("{}: {}", x.key, x.message),
                }));
                continue;
            }
        };
        // Each graphics file numbers its images from 1; the show renumbers
        // them so ids stay unique across files, and rewrites the fills.
        let base = next_image - 1;
        let image_dir = match &file.images {
            Some(d) => dir.join(d),
            None => full.parent().unwrap_or(Path::new(".")).to_path_buf(),
        };
        for im in gfile.images() {
            let path = im.resolve(&image_dir);
            let here = Some(format!("{}:1:1", full.display()));
            if path.to_str().is_none() {
                problems.push(ShowProblem {
                    location: here.clone(),
                    message: format!(
                        "image `{}`: path is not UTF-8 and cannot be sent to the render",
                        im.name
                    ),
                });
                continue;
            }
            match check_image(&path, &im.sha256) {
                Ok(h) => {
                    images.push(SceneImage {
                        id: ImageId(base + im.id.0),
                        path: path.clone(),
                        sha256: im.sha256,
                        width: h.width,
                        height: h.height,
                    });
                    next_image = next_image.max(base + im.id.0 + 1);
                }
                Err(m) => problems.push(ShowProblem {
                    location: here,
                    message: format!("image `{}` ({}): {m}", im.name, path.display()),
                }),
            }
        }
        for (i, g) in gfile.graphics().iter().enumerate() {
            let mut g = g.clone();
            if let Shape::Area {
                image: Some(fill), ..
            } = &mut g.shape
            {
                fill.image = ImageId(base + fill.image.0);
            }
            if let Some(dup) = graphics.iter().find(|x| x.graphic.id == g.id) {
                problems.push(ShowProblem {
                    location: Some(format!("{}:1:1", full.display())),
                    message: format!(
                        "graphic id {} is also defined in {}",
                        g.id.0,
                        dup.source.display()
                    ),
                });
                continue;
            }
            let name = gfile
                .graphic_names()
                .get(i)
                .cloned()
                .unwrap_or_else(|| format!("graphic-{}", g.id.0));
            graphics.push(ShowGraphic {
                graphic: g,
                name,
                source: gpath.clone(),
            });
        }
    }
    if images.len() > MAX_IMAGES_PER_CHANNEL {
        problems.push(ShowProblem {
            location: Some(format!("{}:1:1", show_path.display())),
            message: format!(
                "{} images; a channel's scene may name at most {MAX_IMAGES_PER_CHANNEL} (SPEC §9.4)",
                images.len()
            ),
        });
    }
    if !problems.is_empty() {
        return Err(ShowErrors { problems });
    }
    for im in &images {
        digest.piece("image", &im.sha256);
    }
    let thresholds = sport.gate_thresholds();
    Ok(LoadedShow {
        name: file.name.clone(),
        path: show_path.to_path_buf(),
        sport,
        preset: file.preset.clone(),
        graphics,
        images,
        thresholds,
        digest: digest.finish(),
    })
}

/// Reads an image file, checks its SHA-256 against the graphics file and its
/// PNG header against the SPEC §9.4 limits.
fn check_image(path: &Path, want: &[u8; 32]) -> Result<PngHeader, String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot be read: {e}"))?;
    if !meta.is_file() {
        return Err("is not a file".to_owned());
    }
    if meta.len() > MAX_IMAGE_FILE_BYTES {
        return Err(format!(
            "is {} bytes; the limit is {MAX_IMAGE_FILE_BYTES}",
            meta.len()
        ));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot be read: {e}"))?;
    let got = hash::sha256(&bytes);
    if got != *want {
        return Err(format!(
            "SHA-256 is {} but the graphics file says {}",
            hash::hex(&got),
            hash::hex(want)
        ));
    }
    let h = png_header(&bytes).map_err(str::to_owned)?;
    if h.width > MAX_IMAGE_SIDE || h.height > MAX_IMAGE_SIDE {
        return Err(format!(
            "is {} x {}; the limit is {MAX_IMAGE_SIDE} x {MAX_IMAGE_SIDE} (SPEC §9.4)",
            h.width, h.height
        ));
    }
    Ok(h)
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "format = \"notele-show\"\nschema_version = 1\nname = \"Test\"\nsport = \"s.toml\"\npreset = \"ncaa\"\ngraphics = [\"g.toml\"]\n";

    #[test]
    fn parses_a_show_file() {
        let f = ShowFile::from_toml_str("/x/show.toml", GOOD).unwrap();
        assert_eq!(f.name, "Test");
        assert_eq!(f.sport, PathBuf::from("s.toml"));
        assert_eq!(f.preset.as_deref(), Some("ncaa"));
        assert_eq!(f.graphics, vec![PathBuf::from("g.toml")]);
        assert_eq!(f.images, None);
        // The name defaults to the file stem.
        let f = ShowFile::from_toml_str(
            "/x/court-a.toml",
            "format = \"notele-show\"\nschema_version = 1\nsport = \"s\"\ngraphics = [\"g\"]\n",
        )
        .unwrap();
        assert_eq!(f.name, "court-a");
    }

    #[test]
    fn every_problem_is_located() {
        let e = ShowFile::from_toml_str(
            "show.toml",
            "format = \"other\"\nschema_version = 2\nbogus = 1\nsport = 3\ngraphics = []\n",
        )
        .unwrap_err();
        let lines: Vec<String> = e.problems.iter().map(|p| p.to_string()).collect();
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("show.toml:1:10: format")),
            "{lines:?}"
        );
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("show.toml:2:18: schema_version"))
        );
        assert!(
            lines
                .iter()
                .any(|l| l == "show.toml:3:1: unknown key `bogus`")
        );
        assert!(lines.iter().any(|l| l.starts_with("show.toml:4:9: sport")));
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("show.toml:5:12: graphics"))
        );
        // Missing keys are reported too.
        let e = ShowFile::from_toml_str("s.toml", "x = 1\n").unwrap_err();
        let text = e.to_string();
        assert!(text.contains("format = \"notele-show\" is required"));
        assert!(text.contains("sport is required"));
        assert!(text.contains("graphics is required"));
        // Syntax errors have a position.
        let e = ShowFile::from_toml_str("s.toml", "a = \n").unwrap_err();
        assert!(e.problems[0].message.starts_with("TOML syntax"));
        assert!(
            e.problems[0]
                .location
                .as_deref()
                .unwrap()
                .starts_with("s.toml:1:")
        );
    }

    #[test]
    fn png_header_reads_ihdr_only() {
        let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        png.extend_from_slice(b"IHDR");
        png.extend_from_slice(&256u32.to_be_bytes());
        png.extend_from_slice(&128u32.to_be_bytes());
        png.extend_from_slice(&[8, 6, 0, 0, 0]);
        png.extend_from_slice(&[0, 0, 0, 0]); // CRC (not checked here)
        assert_eq!(
            png_header(&png).unwrap(),
            PngHeader {
                width: 256,
                height: 128
            }
        );
        assert!(png_header(b"not a png at all, not a png at all....").is_err());
        assert!(png_header(&png[..20]).is_err());
        let mut zero = png.clone();
        zero[16..20].copy_from_slice(&0u32.to_be_bytes());
        assert!(png_header(&zero).is_err());
    }
}
