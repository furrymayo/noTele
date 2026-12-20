//! A scene snapshot from a graphics file (SPEC §9.5), for running the
//! render without control (the binary's `--graphics`, tests, the T-LAYER
//! bench). In production control builds the snapshot (`notele-api` show
//! files) and sends it over the link.

use std::path::Path;

use notele_core::scene::{SceneImage, SceneSnapshot};
use notele_core::sport::SportDefinition;
use notele_core::sport::graphics::GraphicsFile;

/// The `(width, height)` a PNG's header declares (the full decode, hash
/// and size check happen in the loader).
pub fn png_size(path: &Path) -> Result<(u32, u32), String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let reader = png::Decoder::new(std::io::BufReader::new(f))
        .read_info()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let info = reader.info();
    Ok((info.width, info.height))
}

/// Every graphic of the graphics file at `path` (validated against
/// `sport`), with `taken` as given, and its images (paths resolved against
/// the file's directory, sizes from their headers; a missing image is an
/// error here, a wrong hash is the loader's refusal).
pub fn scene_from_graphics(
    path: &Path,
    sport: &SportDefinition,
    revision: u64,
    taken: bool,
) -> Result<SceneSnapshot, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let file = GraphicsFile::from_toml_str(&path.to_string_lossy(), &text, sport).map_err(|e| {
        let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
        format!(
            "{}: invalid graphics file:\n{}",
            path.display(),
            lines.join("\n")
        )
    })?;
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut images = Vec::with_capacity(file.images().len());
    for im in file.images() {
        let p = im.resolve(dir);
        let (width, height) = png_size(&p)?;
        images.push(SceneImage {
            id: im.id,
            path: p,
            sha256: im.sha256,
            width,
            height,
        });
    }
    let graphics = file
        .graphics()
        .iter()
        .cloned()
        .map(|mut g| {
            g.taken = taken;
            g
        })
        .collect();
    Ok(SceneSnapshot {
        revision,
        graphics,
        images,
    })
}
