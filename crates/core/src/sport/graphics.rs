//! Graphics files (docs/SPEC.md §9.5, D-031 c; card M2-12): show graphics
//! that are not rule graphics (the floor logo first) in a TOML file with
//! `format = "notele-graphics"`, loaded against a sport definition and
//! preset so positions may use the sport's units, constants and parameters
//! (never state). The file lists its images (`[[image]]`: id, path relative
//! to the file, SHA-256) and its graphics (`[[graphic]]` with the keys of a
//! sport graphic, §9.3.1, except that `visible` is a literal and an `area`
//! may carry `image = { id, x_min, x_max, y_min, y_max }`).
//!
//! Problems are reported as in §9.3.5, every independent one, and a file
//! with errors is never partially accepted. Nothing here names a sport.

use std::path::{Path, PathBuf};

use super::error::{LoadErrors, Sink};
use super::expr::eval::Env;
use super::load::{GraphicsFileContext, GraphicsMode, Loader, MAX_FILE_BYTES};
use super::reader::{self, TableReader, as_array, as_str};
use super::tree::{self, Node as TNode};
use super::{SCHEMA_VERSION, SportDefinition};
use crate::scene::{Graphic, ImageId, MAX_IMAGES_PER_CHANNEL};

/// `format` value of a graphics file.
pub const FORMAT: &str = "notele-graphics";

/// One `[[image]]` row: the id as written (`[a-z0-9-]+`), the `ImageId` the
/// loader gave it (file order, from 1), the path as written (relative to
/// the graphics file) and the SHA-256 the file must have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphicsImage {
    pub id: ImageId,
    pub name: String,
    pub path: PathBuf,
    pub sha256: [u8; 32],
}

impl GraphicsImage {
    /// The image's path resolved against the directory of the graphics file.
    pub fn resolve(&self, graphics_dir: &Path) -> PathBuf {
        graphics_dir.join(&self.path)
    }
}

/// A loaded, validated graphics file.
#[derive(Clone, Debug, PartialEq)]
pub struct GraphicsFile {
    sport_id: String,
    images: Vec<GraphicsImage>,
    graphics: Vec<Graphic>,
    /// The `name` of each entry of `graphics`, same order (card M5-10: the
    /// control API shows operators names, not ids).
    names: Vec<String>,
}

impl GraphicsFile {
    /// Parses and validates a graphics file against `sport` (loaded with the
    /// preset the file is used with). `origin` (normally the file path) is
    /// used only in error messages.
    pub fn from_toml_str(
        origin: &str,
        text: &str,
        sport: &SportDefinition,
    ) -> Result<GraphicsFile, LoadErrors> {
        let mut sink = Sink::new(origin, text);
        let file = load(&mut sink, sport);
        if file.is_none() && sink.is_clean() {
            sink.at(0, "file", "the file could not be loaded");
        }
        match sink.finish(file) {
            Ok(Some(f)) => Ok(f),
            Ok(None) => Err(LoadErrors { errors: Vec::new() }),
            Err(e) => Err(e),
        }
    }

    /// The sport file `id` the file was written for.
    pub fn sport_id(&self) -> &str {
        &self.sport_id
    }

    /// The `[[image]]` rows in file order.
    pub fn images(&self) -> &[GraphicsImage] {
        &self.images
    }

    /// The visible graphics, evaluated against the sport's constants, in
    /// file order, with `taken = false`.
    pub fn graphics(&self) -> &[Graphic] {
        &self.graphics
    }

    /// The `name` of each graphic in [`GraphicsFile::graphics`], same order.
    pub fn graphic_names(&self) -> &[String] {
        &self.names
    }
}

fn load(sink: &mut Sink<'_>, sport: &SportDefinition) -> Option<GraphicsFile> {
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
    let sport_id = top
        .require("sport", sink)
        .and_then(|v| as_str(v, "sport", sink).map(|s| (v, s)))
        .and_then(|(v, s)| {
            if s == sport.id() {
                Some(s.to_owned())
            } else {
                sink.span(
                    v.span,
                    "sport",
                    format!(
                        "written for sport '{s}', loaded against '{}' (preset {})",
                        sport.id(),
                        sport.preset().unwrap_or("none")
                    ),
                );
                None
            }
        });

    // ----- [[image]] -------------------------------------------------------
    let mut images: Vec<GraphicsImage> = Vec::new();
    if let Some(item) = top.get("image")
        && let Some(arr) = as_array(item, "image", sink)
    {
        if arr.len() > MAX_IMAGES_PER_CHANNEL {
            sink.span(
                item.span,
                "image",
                format!(
                    "{} images; a channel's scene may name at most {MAX_IMAGES_PER_CHANNEL}",
                    arr.len()
                ),
            );
        }
        for (i, it) in arr.iter().enumerate() {
            let path = reader::indexed("image", i);
            let Some(mut t) = TableReader::new(it, &path, sink) else {
                continue;
            };
            let name_item = t.require("id", sink);
            let name = name_item
                .and_then(|v| as_str(v, &t.key_path("id"), sink).map(|s| (v, s)))
                .and_then(|(v, s)| {
                    if reader::is_slug(s) {
                        Some(s.to_owned())
                    } else {
                        sink.span(
                            v.span,
                            &t.key_path("id"),
                            format!("'{s}' is not an image id ([a-z0-9-]+)"),
                        );
                        None
                    }
                });
            let file = t
                .require("path", sink)
                .and_then(|v| as_str(v, &t.key_path("path"), sink).map(|s| (v, s)))
                .and_then(|(v, s)| {
                    let p = Path::new(s);
                    let bad = s.is_empty()
                        || p.is_absolute()
                        || p.components().any(|c| {
                            matches!(
                                c,
                                std::path::Component::ParentDir
                                    | std::path::Component::RootDir
                                    | std::path::Component::Prefix(_)
                            )
                        });
                    if bad {
                        sink.span(
                            v.span,
                            &t.key_path("path"),
                            "must be a relative path below the graphics file (no '..')",
                        );
                        None
                    } else {
                        Some(PathBuf::from(s))
                    }
                });
            let sha = t
                .require("sha256", sink)
                .and_then(|v| as_str(v, &t.key_path("sha256"), sink).map(|s| (v, s)))
                .and_then(|(v, s)| match crate::hash::parse_hex(s) {
                    Some(h) => Some(h),
                    None => {
                        sink.span(
                            v.span,
                            &t.key_path("sha256"),
                            "expected 64 hexadecimal characters",
                        );
                        None
                    }
                });
            t.finish(sink);
            let (Some(name), Some(file), Some(sha)) = (name, file, sha) else {
                continue;
            };
            if images.iter().any(|im| im.name == name) {
                let span = name_item.map_or(it.span, |v| v.span);
                sink.span(
                    span,
                    &reader::join(&path, "id"),
                    format!("image id '{name}' is already used"),
                );
                continue;
            }
            images.push(GraphicsImage {
                id: ImageId(images.len() as u32 + 1),
                name,
                path: file,
                sha256: sha,
            });
        }
    }

    // ----- [[graphic]] -----------------------------------------------------
    let ctx = GraphicsFileContext {
        images: images.iter().map(|im| (im.name.clone(), im.id)).collect(),
        sport_graphics: sport
            .graphic_templates()
            .map(|(id, name)| (id, name.to_owned()))
            .collect(),
    };
    let graphic_item = top.get("graphic");
    top.finish(sink);
    let mut ld = Loader::for_sport(sink, sport);
    let templates = ld.graphics(graphic_item, &GraphicsMode::File(&ctx));
    let consts = ld.consts().to_vec();
    let env = Env {
        consts: &consts,
        ..Env::EMPTY
    };
    let mut graphics = Vec::with_capacity(templates.len());
    let mut names = Vec::with_capacity(templates.len());
    for (i, t) in templates.iter().enumerate() {
        match super::rules::evaluate_template(t, &env) {
            Ok(Some(g)) => {
                graphics.push(g);
                names.push(t.name.clone());
            }
            Ok(None) => {}
            Err(message) => {
                sink.span(t.visible.span, &reader::indexed("graphic", i), message);
            }
        }
    }
    Some(GraphicsFile {
        sport_id: sport_id?,
        images,
        graphics,
        names,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{Anchor, Plane, Shape};
    use crate::sport::LoadOptions;

    const SPORT: &str = r#"
format = "notele-sport"
schema_version = 1
id = "toyish"
name = "Toyish"

[[source]]
id = "book"
edition = "2026"

[units]
ft = 0.3048

[constants]
box_x_min = { value = "10 ft", basis = "choice", note = "test" }
box_x_max = { value = "20 ft", basis = "choice", note = "test" }
box_y_min = { value = "-5 ft", basis = "choice", note = "test" }
box_y_max = { value = "5 ft", basis = "choice", note = "test" }

[frame]
extent = { x_min = "-50 ft", x_max = "50 ft", y_min = "-25 ft", y_max = "25 ft" }

[[graphic]]
id = 1
name = "rule_line"
plane = "under_foreground"
visible = true
take_fade_frames = 10
shape = "stripe"
a = { x = "0 ft", y = "-25 ft" }
b = { x = "0 ft", y = "25 ft" }
width = "1 ft"
colour = [1, 1, 0]
opacity = 1
texture_through = 0
edge_px = 1.5
"#;

    fn sport() -> SportDefinition {
        SportDefinition::from_toml_str_with("sport.toml", SPORT, &LoadOptions::default()).unwrap()
    }

    const SHA: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

    fn good() -> String {
        format!(
            r#"
format = "notele-graphics"
schema_version = 1
sport = "toyish"

[[image]]
id = "test-1"
path = "test-1.png"
sha256 = "{SHA}"

[[graphic]]
id = 100
name = "logo"
plane = "under_foreground"
visible = true
take_fade_frames = 12
shape = "area"
vertices = [
  {{ x = "box_x_min", y = "box_y_min" }},
  {{ x = "box_x_max", y = "box_y_min" }},
  {{ x = "box_x_max", y = "box_y_max" }},
  {{ x = "box_x_min", y = "box_y_max" }},
]
image = {{ id = "test-1", x_min = "box_x_min", x_max = "box_x_max", y_min = "box_y_min", y_max = "box_y_max" }}
colour = [0, 0, 0]
opacity = 1
texture_through = 0.2
edge_px = 1.5
"#
        )
    }

    fn errors(text: &str) -> Vec<String> {
        match GraphicsFile::from_toml_str("g.toml", text, &sport()) {
            Ok(_) => Vec::new(),
            Err(e) => e.errors.iter().map(|x| x.to_string()).collect(),
        }
    }

    #[test]
    fn loads_images_and_an_image_area_in_sport_units() {
        let f = GraphicsFile::from_toml_str("g.toml", &good(), &sport()).unwrap();
        assert_eq!(f.sport_id(), "toyish");
        assert_eq!(f.images().len(), 1);
        let im = &f.images()[0];
        assert_eq!(im.id, ImageId(1));
        assert_eq!(im.name, "test-1");
        assert_eq!(
            im.resolve(Path::new("data/graphics")),
            PathBuf::from("data/graphics/test-1.png")
        );
        assert_eq!(crate::hash::hex(&im.sha256), SHA);
        assert_eq!(f.graphics().len(), 1);
        let g = &f.graphics()[0];
        assert_eq!(g.id.0, 100);
        assert_eq!(g.plane, Plane::UnderForeground);
        assert!(!g.taken);
        assert_eq!(g.take_fade_frames, 12);
        assert!(matches!(g.anchor, Anchor::Field { .. }));
        let Shape::Area { vertices, image } = &g.shape else {
            panic!("not an area");
        };
        assert_eq!(vertices.len(), 4);
        let im = image.unwrap();
        assert_eq!(im.image, ImageId(1));
        assert!((im.x_min_m - 3.048).abs() < 1e-12);
        assert!((im.x_max_m - 6.096).abs() < 1e-12);
        assert!((im.y_min_m + 1.524).abs() < 1e-12);
        assert!((im.y_max_m - 1.524).abs() < 1e-12);
        assert!((g.style.texture_through - 0.2).abs() < 1e-6);
    }

    #[test]
    fn invisible_graphics_are_omitted() {
        let t = good().replace("visible = true", "visible = false");
        let f = GraphicsFile::from_toml_str("g.toml", &t, &sport()).unwrap();
        assert!(f.graphics().is_empty());
    }

    #[test]
    fn visible_must_be_a_literal() {
        let t = good().replace("visible = true", "visible = \"box_x_min > 0 ft\"");
        let e = errors(&t);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].contains("graphic[0].visible"), "{e:?}");
    }

    #[test]
    fn sport_mismatch_unknown_image_and_bad_rectangle_are_located() {
        let t = good()
            .replace("sport = \"toyish\"", "sport = \"other\"")
            .replace("id = \"test-1\", x_min", "id = \"nope\", x_min");
        let e = errors(&t);
        assert_eq!(e.len(), 2, "{e:?}");
        assert!(
            e.iter()
                .any(|m| m.contains("sport: written for sport 'other'")),
            "{e:?}"
        );
        assert!(
            e.iter()
                .any(|m| m.contains("graphic[0].image.id: no [[image]] has id 'nope'")),
            "{e:?}"
        );

        let t = good().replace(
            "x_max = \"box_x_max\", y_min",
            "x_max = \"box_x_min\", y_min",
        );
        let e = errors(&t);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(
            e[0].contains("graphic[0]: image rectangle is empty"),
            "{e:?}"
        );
    }

    #[test]
    fn collisions_with_the_sport_and_bad_rows_are_errors() {
        let t = good().replace("id = 100", "id = 1");
        let e = errors(&t);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(
            e[0].contains("graphic[0].id: graphic id 1 is the sport's rule graphic 'rule_line'"),
            "{e:?}"
        );

        let t = good().replace("name = \"logo\"", "name = \"rule_line\"");
        let e = errors(&t);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].contains("one of the sport's rule graphics"), "{e:?}");

        let t = good()
            .replace("id = \"test-1\"\npath", "id = \"Test_1\"\npath")
            .replace("path = \"test-1.png\"", "path = \"../test-1.png\"")
            .replace(SHA, "abc");
        let e = errors(&t);
        assert_eq!(e.len(), 4, "{e:?}");
        assert!(
            e.iter()
                .any(|m| m.contains("image[0].id: 'Test_1' is not an image id")),
            "{e:?}"
        );
        assert!(
            e.iter()
                .any(|m| m.contains("image[0].path: must be a relative path")),
            "{e:?}"
        );
        assert!(
            e.iter()
                .any(|m| m.contains("image[0].sha256: expected 64 hex")),
            "{e:?}"
        );
        assert!(
            e.iter().any(|m| m.contains("no [[image]] has id 'test-1'")),
            "{e:?}"
        );
    }

    #[test]
    fn unknown_keys_and_state_are_refused() {
        let t = good().replace("edge_px = 1.5", "edge_px = 1.5\nglow = 2");
        let e = errors(&t);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].contains("graphic[0].glow"), "{e:?}");

        let t = good().replace("format = \"notele-graphics\"", "format = \"notele-sport\"");
        let e = errors(&t);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(
            e[0].contains("format: expected \"notele-graphics\""),
            "{e:?}"
        );

        let t = format!("{}\nextra = 1\n", good());
        let e = errors(&t);
        assert!(e.iter().any(|m| m.contains("extra")), "{e:?}");
    }

    #[test]
    fn a_sport_file_rejects_the_image_key() {
        let t = SPORT.replace(
            "width = \"1 ft\"",
            "width = \"1 ft\"\nimage = { id = \"x\", x_min = \"0 ft\", x_max = \"1 ft\", y_min = \"0 ft\", y_max = \"1 ft\" }",
        );
        let e = SportDefinition::from_toml_str_with("s.toml", &t, &LoadOptions::default())
            .err()
            .map(|e| e.errors.iter().map(|x| x.to_string()).collect::<Vec<_>>())
            .unwrap_or_default();
        assert!(e.iter().any(|m| m.contains("graphic[0].image")), "{e:?}");
    }
}
