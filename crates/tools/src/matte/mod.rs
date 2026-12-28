//! `notele-tools matte ...`, `eval matte` and `contact-sheet matte`: the
//! colour keyer's tools (docs/SPEC.md §10.2, docs/ACCEPTANCE.md T-MATTE,
//! docs/DECISIONS.md D-027; card M2-04).
//!
//! - `matte sample`: sample a rectangle of a clip frame into a preset's
//!   include or exclude list (SPEC §10.2 "sample this rectangle").
//! - `matte preset show|blend|save|list`: read a preset file, declare a
//!   blend between two groups, save it into a
//!   per-venue store as the next revision, list a store.
//! - `eval matte` ([`eval`]): T-MATTE on synthetic clips with exact mattes.
//! - `contact-sheet matte` ([`contact`]): picture, matte and test stripe on
//!   real or synthetic clips.
//!
//! Frames come from [`clip::ClipSource`]: synthetic clips natively with the
//! truth hash check, anything else through the FFmpeg CLI.

pub mod clip;
pub mod contact;
pub mod eval;
pub mod footprint;
pub mod regions;
pub mod sheet;

use crate::synth::colour::Planar;
use notele_core::geometry::ImageSize;
use notele_matte::frame::{FrameView, PlanarFrame};
use notele_matte::preset;
use notele_matte::reference::Counts;
use notele_matte::sampler::{DEFAULT_MARGIN, Rect, sample_rect};
use notele_matte::store::PresetStore;
use notele_matte::{KeyerPreset, MatteContext, MatteStage, MatteStats};
use notele_render::GpuContext;
use notele_render::keyer::{ColourKeyer, Frame, Matte};
use std::path::{Path, PathBuf};

/// The committed synthetic preset, relative to the workspace root.
pub const DEFAULT_PRESET: &str = "data/keyer/syn-p1.toml";

pub const USAGE: &str = "\
matte sample --clip <clip-dir-or-file> --frame <n> --rect <x,y,w,h> --into include|exclude
             --preset <file> [--label <text>] [--group <slug>] [--margin <codes>]
             [--name <s> --camera <slug> --lighting <slug>]
matte preset show <file>
matte preset blend --preset <file> <group> <group>
matte preset save --store <dir> --from <file>
matte preset list --store <dir>";

/// The default preset's path from the workspace root.
pub fn default_preset_path() -> Result<PathBuf, String> {
    Ok(crate::workspace::root()?.join(DEFAULT_PRESET))
}

/// Loads and validates a preset file, every problem on its own line.
pub fn load_preset(path: &Path) -> Result<KeyerPreset, String> {
    let p = preset::load_file(path).map_err(|e| format!("invalid preset:\n{e}"))?;
    p.check()
        .map_err(|e| format!("{}: invalid preset: {e}", path.display()))?;
    Ok(p)
}

/// One keyed frame.
pub struct Keyed {
    /// Raw spatial key, retained for quality and GPU recount diagnostics.
    pub matte: Vec<u16>,
    pub lighting_confidence: f32,
    pub stats: MatteStats,
    pub counts: Counts,
    /// Wall time of the keyer submission, ms (rough cost).
    pub gpu_ms: f64,
}

impl Keyed {
    /// Key used by actual compositing, distinct from raw-key diagnostics.
    pub fn output_matte(&self) -> std::borrow::Cow<'_, [u16]> {
        if self.lighting_confidence == 1.0 {
            std::borrow::Cow::Borrowed(&self.matte)
        } else {
            std::borrow::Cow::Owned(vec![0; self.matte.len()])
        }
    }
}

/// The GPU keyer with one preset, re-created when the raster changes.
pub struct GpuKeyer {
    pub gpu: GpuContext,
    pub preset: KeyerPreset,
    keyer: Option<ColourKeyer>,
}

impl GpuKeyer {
    pub fn new(gpu: GpuContext, preset: KeyerPreset) -> GpuKeyer {
        GpuKeyer {
            gpu,
            preset,
            keyer: None,
        }
    }

    pub fn set_preset(&mut self, preset: KeyerPreset) -> Result<(), String> {
        preset.check().map_err(|e| e.to_string())?;
        if self.preset != preset {
            self.preset = preset;
            self.keyer = None;
        }
        Ok(())
    }

    /// Keys `planar` with the optional footprint mask (one byte per pixel).
    pub fn key(
        &mut self,
        planar: &Planar,
        footprint: Option<&[u8]>,
        frame: u64,
    ) -> Result<Keyed, String> {
        let view = FrameView::Planar16(PlanarFrame {
            width: planar.width,
            height: planar.height,
            y: &planar.y,
            cb: &planar.cb,
            cr: &planar.cr,
        });
        let f = Frame::upload(&self.gpu, &view, footprint).map_err(|e| e.to_string())?;
        let (m, stats, counts, gpu_ms) = self.key_frame(&f, frame)?;
        let matte = m.read_back(&self.gpu).map_err(|e| e.to_string())?;
        Ok(Keyed {
            matte,
            lighting_confidence: 1.0,
            stats,
            counts,
            gpu_ms,
        })
    }

    pub fn key_with_plate(
        &mut self,
        planar: &Planar,
        footprint: Option<&[u8]>,
        frame: u64,
        plate: &notele_matte::plate::PlateView,
        params: &notele_matte::plate::DifferenceParams,
    ) -> Result<Keyed, String> {
        params.check().map_err(|e| e.to_string())?;
        let view = FrameView::Planar16(PlanarFrame {
            width: planar.width,
            height: planar.height,
            y: &planar.y,
            cb: &planar.cb,
            cr: &planar.cr,
        });
        let f = Frame::upload(&self.gpu, &view, footprint).map_err(|e| e.to_string())?;
        let (m, stats, counts, gpu_ms) = self.compute(&f, frame, Some((plate, params)))?;
        Ok(Keyed {
            matte: m.read_back(&self.gpu).map_err(|e| e.to_string())?,
            lighting_confidence: 1.0,
            stats,
            counts,
            gpu_ms,
        })
    }

    /// Keys an uploaded frame; the matte stays on the GPU (the compositor
    /// binds it). Returns the matte, the stats, the counts and the rough
    /// submission time.
    pub fn key_frame(
        &mut self,
        f: &Frame,
        frame: u64,
    ) -> Result<(Matte, MatteStats, Counts, f64), String> {
        if self.preset.difference.is_some() {
            return Err(
                "difference preset requires hash-checked plates; colour-only fallback refused"
                    .into(),
            );
        }
        self.compute(f, frame, None)
    }

    fn compute(
        &mut self,
        f: &Frame,
        frame: u64,
        plate: Option<(
            &notele_matte::plate::PlateView,
            &notele_matte::plate::DifferenceParams,
        )>,
    ) -> Result<(Matte, MatteStats, Counts, f64), String> {
        let raster = ImageSize {
            width: f.width,
            height: f.height,
        };
        if self.keyer.as_ref().is_none_or(|k| k.raster() != raster) {
            let mut k = ColourKeyer::new(&self.gpu, raster).map_err(|e| e.to_string())?;
            k.set_preset(&self.preset).map_err(|e| e.to_string())?;
            self.keyer = Some(k);
        }
        let Some(keyer) = self.keyer.as_mut() else {
            return Err("keyer unavailable".into());
        };
        match plate {
            Some((view, params)) => {
                keyer
                    .set_plate(&self.gpu, Some(view))
                    .map_err(|e| format!("plate integrity: {e}"))?;
                keyer.set_difference(Some(params), notele_matte::plate::Correction::IDENTITY);
            }
            None => {
                keyer
                    .set_plate(&self.gpu, None)
                    .map_err(|e| e.to_string())?;
                keyer.set_difference(None, notele_matte::plate::Correction::IDENTITY);
            }
        }
        let mut m = Matte::new(&self.gpu, raster).map_err(|e| e.to_string())?;
        let ctx = MatteContext {
            frame: notele_core::time::FrameId(frame),
            camera: None,
            preset_revision: self.preset.revision,
        };
        let stats = keyer.compute(f, &ctx, &mut m).map_err(|e| e.to_string())?;
        Ok((
            m,
            stats,
            keyer.last_counts(),
            keyer.last_submission_ms().unwrap_or(f64::NAN),
        ))
    }
}

/// The `matte` command.
pub fn main(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("sample") => sample(&args[1..]),
        Some("preset") => preset_cmd(&args[1..]),
        Some(other) => Err(format!("matte: unknown subcommand '{other}'\n{USAGE}")),
        None => Err(format!("matte: name a subcommand\n{USAGE}")),
    }
}

#[derive(Clone, Debug, PartialEq)]
struct SampleArgs {
    clip: PathBuf,
    frame: u32,
    rect: [u32; 4],
    into_exclude: bool,
    preset: PathBuf,
    label: Option<String>,
    group: String,
    margin: f32,
    name: Option<String>,
    camera: Option<String>,
    lighting: Option<String>,
}

fn parse_sample(args: &[String]) -> Result<SampleArgs, String> {
    let mut clip = None;
    let mut frame = None;
    let mut rect = None;
    let mut into = None;
    let mut preset = None;
    let mut label = None;
    let mut group = String::new();
    let mut margin = DEFAULT_MARGIN;
    let mut name = None;
    let mut camera = None;
    let mut lighting = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| -> Result<&String, String> {
            it.next()
                .ok_or_else(|| format!("matte sample: {flag} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--clip" => clip = Some(PathBuf::from(value("--clip")?)),
            "--frame" => {
                let v = value("--frame")?;
                frame =
                    Some(v.parse::<u32>().map_err(|_| {
                        format!("matte sample: --frame: '{v}' is not a frame index")
                    })?);
            }
            "--rect" => {
                let v = value("--rect")?;
                let parts: Vec<u32> = v
                    .split(',')
                    .map(|s| s.trim().parse::<u32>())
                    .collect::<Result<_, _>>()
                    .map_err(|_| format!("matte sample: --rect: '{v}' is not x,y,w,h"))?;
                if parts.len() != 4 {
                    return Err(format!("matte sample: --rect: '{v}' is not x,y,w,h"));
                }
                rect = Some([parts[0], parts[1], parts[2], parts[3]]);
            }
            "--into" => {
                let v = value("--into")?;
                into = Some(match v.as_str() {
                    "include" => false,
                    "exclude" => true,
                    _ => {
                        return Err(format!(
                            "matte sample: --into: '{v}' is not include|exclude"
                        ));
                    }
                });
            }
            "--preset" => preset = Some(PathBuf::from(value("--preset")?)),
            "--label" => label = Some(value("--label")?.clone()),
            "--group" => {
                let v = value("--group")?;
                if !notele_matte::palette::is_slug(v) {
                    return Err(format!("matte sample: --group: '{v}' is not [a-z0-9-]+"));
                }
                group = v.clone();
            }
            "--margin" => {
                let v = value("--margin")?;
                margin = v
                    .parse::<f32>()
                    .ok()
                    .filter(|m| m.is_finite() && *m >= 0.0)
                    .ok_or_else(|| {
                        format!("matte sample: --margin: '{v}' must be a number >= 0")
                    })?;
            }
            "--name" => name = Some(value("--name")?.clone()),
            "--camera" => camera = Some(value("--camera")?.clone()),
            "--lighting" => lighting = Some(value("--lighting")?.clone()),
            other => {
                return Err(format!(
                    "matte sample: unexpected argument '{other}'\n{USAGE}"
                ));
            }
        }
    }
    Ok(SampleArgs {
        clip: clip.ok_or_else(|| format!("matte sample: --clip is required\n{USAGE}"))?,
        frame: frame.ok_or_else(|| format!("matte sample: --frame is required\n{USAGE}"))?,
        rect: rect.ok_or_else(|| format!("matte sample: --rect is required\n{USAGE}"))?,
        into_exclude: into.ok_or_else(|| format!("matte sample: --into is required\n{USAGE}"))?,
        preset: preset.ok_or_else(|| format!("matte sample: --preset is required\n{USAGE}"))?,
        label,
        group,
        margin,
        name,
        camera,
        lighting,
    })
}

/// `matte sample`: creates the preset file if missing, appends the entry,
/// bumps `revision`, writes atomically, prints the entry.
fn sample(args: &[String]) -> Result<bool, String> {
    let a = parse_sample(args)?;
    let mut src = clip::ClipSource::open(&a.clip)?;
    if a.frame >= src.frames() {
        return Err(format!(
            "matte sample: frame {} is beyond the clip's {} frames",
            a.frame,
            src.frames()
        ));
    }
    let planar = src.read_frame(a.frame)?;
    let view = FrameView::Planar16(PlanarFrame {
        width: planar.width,
        height: planar.height,
        y: &planar.y,
        cb: &planar.cb,
        cr: &planar.cr,
    });
    let list = if a.into_exclude { "exclude" } else { "include" };
    let label = a.label.clone().unwrap_or_else(|| {
        format!(
            "{list} {},{},{},{} f{}",
            a.rect[0], a.rect[1], a.rect[2], a.rect[3], a.frame
        )
    });
    let [x, y, w, h] = a.rect;
    let entry = sample_rect(&view, Rect { x, y, w, h }, a.margin, &label, &a.group)
        .map_err(|e| format!("matte sample: {e}"))?;
    let mut p = if a.preset.is_file() {
        let p = preset::load_file(&a.preset)
            .map_err(|e| format!("matte sample: invalid preset:\n{e}"))?;
        for (flag, given) in [
            ("--name", &a.name),
            ("--camera", &a.camera),
            ("--lighting", &a.lighting),
        ] {
            if given.is_some() {
                eprintln!(
                    "matte sample: {flag} ignored: {} exists",
                    a.preset.display()
                );
            }
        }
        p
    } else {
        let stem = a
            .preset
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "preset".into());
        KeyerPreset {
            name: a.name.clone().unwrap_or(stem),
            revision: 0,
            camera: a.camera.clone().unwrap_or_else(|| "main".into()),
            lighting: a.lighting.clone().unwrap_or_else(|| "day".into()),
            include: Vec::new(),
            exclude: Vec::new(),
            blend: Vec::new(),
            difference: None,
        }
    };
    if a.into_exclude {
        p.exclude.push(entry.clone());
    } else {
        p.include.push(entry.clone());
    }
    p.revision += 1;
    if p.include.is_empty() {
        // A file may start with an exclude; keep it loadable by refusing
        // only what the loader refuses (no include at all).
        return Err(
            "matte sample: the preset would have no include entry; sample an include first".into(),
        );
    }
    preset::write_atomic(&a.preset, &p)
        .map_err(|e| format!("matte sample: {}: {e}", a.preset.display()))?;
    println!(
        "matte sample: {} frame {} rect {},{},{},{} -> {list} entry {} of {} (revision {})",
        src.describe(),
        a.frame,
        x,
        y,
        w,
        h,
        if a.into_exclude {
            p.exclude.len()
        } else {
            p.include.len()
        },
        a.preset.display(),
        p.revision
    );
    println!(
        "[[{list}]]\nlabel = \"{}\"{}\ncentre = [{}, {}, {}]\ninner = [{}, {}, {}]\nouter = [{}, {}, {}]",
        entry.label,
        if entry.group.is_empty() {
            String::new()
        } else {
            format!("\ngroup = \"{}\"", entry.group)
        },
        entry.centre.y,
        entry.centre.cb,
        entry.centre.cr,
        preset::float_text(entry.inner[0]),
        preset::float_text(entry.inner[1]),
        preset::float_text(entry.inner[2]),
        preset::float_text(entry.outer[0]),
        preset::float_text(entry.outer[1]),
        preset::float_text(entry.outer[2]),
    );
    Ok(true)
}

fn preset_cmd(args: &[String]) -> Result<bool, String> {
    match args.first().map(String::as_str) {
        Some("show") => {
            let Some(file) = args.get(1) else {
                return Err(format!("matte preset show: name the file\n{USAGE}"));
            };
            if args.len() > 2 {
                return Err(format!(
                    "matte preset show: unexpected argument '{}'",
                    args[2]
                ));
            }
            let p = load_preset(Path::new(file))?;
            let blends: Vec<String> = p.blend.iter().map(|(a, b)| format!("{a}-{b}")).collect();
            println!(
                "{}: name {} revision {} camera {} lighting {}: {} include, {} exclude; blends: {} ({} entry pairs)",
                file,
                p.name,
                p.revision,
                p.camera,
                p.lighting,
                p.include.len(),
                p.exclude.len(),
                if blends.is_empty() {
                    "none".to_owned()
                } else {
                    blends.join(", ")
                },
                notele_matte::palette::blend_pairs(&p).len()
            );
            for (list, entries) in [("include", &p.include), ("exclude", &p.exclude)] {
                for (i, e) in entries.iter().enumerate() {
                    println!(
                        "  {list}[{i}] {:?} group {:?}: centre ({}, {}, {}) inner ({}, {}, {}) outer ({}, {}, {})",
                        e.label,
                        e.group,
                        e.centre.y,
                        e.centre.cb,
                        e.centre.cr,
                        e.inner[0],
                        e.inner[1],
                        e.inner[2],
                        e.outer[0],
                        e.outer[1],
                        e.outer[2]
                    );
                }
            }
            Ok(true)
        }
        Some("blend") => {
            let mut file = None;
            let mut groups = Vec::new();
            let mut it = args[1..].iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--preset" => file = it.next().cloned(),
                    g if !g.starts_with("--") => groups.push(g.to_owned()),
                    other => {
                        return Err(format!(
                            "matte preset blend: unexpected argument '{other}'\n{USAGE}"
                        ));
                    }
                }
            }
            let file =
                file.ok_or_else(|| format!("matte preset blend: --preset is required\n{USAGE}"))?;
            if groups.len() != 2 {
                return Err(format!(
                    "matte preset blend: name exactly two groups\n{USAGE}"
                ));
            }
            let path = Path::new(&file);
            let mut p = preset::load_file(path)
                .map_err(|e| format!("matte preset blend: invalid preset:\n{e}"))?;
            p.blend.push((groups[0].clone(), groups[1].clone()));
            p.revision += 1;
            p.check()
                .map_err(|e| format!("matte preset blend: {file}: {e}"))?;
            preset::write_atomic(path, &p)
                .map_err(|e| format!("matte preset blend: {file}: {e}"))?;
            println!(
                "matte preset blend: {file}: {}-{} added ({} blends, {} entry pairs, revision {})",
                groups[0],
                groups[1],
                p.blend.len(),
                notele_matte::palette::blend_pairs(&p).len(),
                p.revision
            );
            Ok(true)
        }
        Some("save") => {
            let (mut store, mut from) = (None, None);
            let mut it = args[1..].iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--store" => store = it.next().cloned(),
                    "--from" => from = it.next().cloned(),
                    other => {
                        return Err(format!(
                            "matte preset save: unexpected argument '{other}'\n{USAGE}"
                        ));
                    }
                }
            }
            let store =
                store.ok_or_else(|| format!("matte preset save: --store is required\n{USAGE}"))?;
            let from =
                from.ok_or_else(|| format!("matte preset save: --from is required\n{USAGE}"))?;
            let p = load_preset(Path::new(&from))?;
            let s = PresetStore::new(&store);
            let (rev, path) = s.save(&p).map_err(|e| format!("matte preset save: {e}"))?;
            println!(
                "matte preset save: {from} -> {} ({}/{} revision {rev})",
                path.display(),
                p.camera,
                p.lighting
            );
            Ok(true)
        }
        Some("list") => {
            let mut store = None;
            let mut it = args[1..].iter();
            while let Some(a) = it.next() {
                match a.as_str() {
                    "--store" => store = it.next().cloned(),
                    other => {
                        return Err(format!(
                            "matte preset list: unexpected argument '{other}'\n{USAGE}"
                        ));
                    }
                }
            }
            let store =
                store.ok_or_else(|| format!("matte preset list: --store is required\n{USAGE}"))?;
            let s = PresetStore::new(&store);
            let list = s.list().map_err(|e| format!("matte preset list: {e}"))?;
            if list.is_empty() {
                println!("matte preset list: {store}: no presets");
            }
            for e in &list {
                let revs: Vec<String> = e.revisions.iter().map(ToString::to_string).collect();
                println!(
                    "{store}: {}/{}: revisions {} (latest {})",
                    e.camera,
                    e.lighting,
                    revs.join(", "),
                    e.revisions.last().copied().unwrap_or(0)
                );
            }
            Ok(true)
        }
        Some(other) => Err(format!(
            "matte preset: unknown subcommand '{other}'\n{USAGE}"
        )),
        None => Err(format!("matte preset: show|blend|save|list\n{USAGE}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn sample_arguments() {
        let a = parse_sample(&s(&[
            "--clip",
            "c",
            "--frame",
            "3",
            "--rect",
            "10,20,30,40",
            "--into",
            "exclude",
            "--preset",
            "p.toml",
            "--label",
            "x",
            "--margin",
            "12",
            "--name",
            "n",
            "--camera",
            "cam",
            "--lighting",
            "night",
        ]))
        .unwrap();
        assert_eq!(a.rect, [10, 20, 30, 40]);
        assert!(a.into_exclude);
        assert_eq!(a.group, "");
        let base = [
            "--clip", "c", "--frame", "0", "--rect", "1,2,3,4", "--into", "include", "--preset",
            "p", "--group",
        ];
        let mut ok = base.to_vec();
        ok.push("turf");
        assert_eq!(parse_sample(&s(&ok)).unwrap().group, "turf");
        let mut bad = base.to_vec();
        bad.push("Turf");
        assert!(parse_sample(&s(&bad)).is_err());
        assert_eq!(a.margin, 12.0);
        assert_eq!(a.lighting.as_deref(), Some("night"));
        assert!(parse_sample(&s(&["--clip", "c"])).is_err());
        assert!(
            parse_sample(&s(&[
                "--clip", "c", "--frame", "0", "--rect", "1,2,3", "--into", "include", "--preset",
                "p"
            ]))
            .is_err()
        );
        assert!(
            parse_sample(&s(&[
                "--clip", "c", "--frame", "0", "--rect", "1,2,3,4", "--into", "both", "--preset",
                "p"
            ]))
            .is_err()
        );
        assert!(
            parse_sample(&s(&[
                "--clip", "c", "--frame", "0", "--rect", "1,2,3,4", "--into", "include",
                "--preset", "p", "--margin", "-1"
            ]))
            .is_err()
        );
        assert!(main(&[]).is_err());
        assert!(main(&s(&["nope"])).is_err());
        assert!(main(&s(&["preset"])).is_err());
        assert!(main(&s(&["preset", "list"])).is_err());
    }

    #[test]
    fn preset_show_save_list_round_trip() {
        let dir = std::env::temp_dir().join(format!("notele-tools-matte-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("p.toml");
        let p = KeyerPreset {
            name: "t".into(),
            revision: 2,
            camera: "synth".into(),
            lighting: "day".into(),
            include: vec![notele_matte::PaletteEntry {
                label: "a".into(),
                group: "turf".into(),
                centre: notele_matte::YCbCr10 {
                    y: 400,
                    cb: 480,
                    cr: 496,
                },
                inner: [10.0; 3],
                outer: [34.0; 3],
            }],
            exclude: vec![],
            blend: Vec::new(),
            difference: None,
        };
        preset::write_atomic(&file, &p).unwrap();
        let f = file.to_string_lossy().into_owned();
        let store = dir.join("store").to_string_lossy().into_owned();
        assert_eq!(main(&s(&["preset", "show", &f])), Ok(true));
        // A blend between the entry's group and itself; an unknown group fails
        // and leaves the file unchanged.
        assert!(main(&s(&["preset", "blend", "--preset", &f, "turf", "paint"])).is_err());
        assert_eq!(preset::load_file(&file).unwrap(), p);
        assert_eq!(
            main(&s(&["preset", "blend", "--preset", &f, "turf", "turf"])),
            Ok(true)
        );
        let q = preset::load_file(&file).unwrap();
        assert_eq!(q.blend, vec![("turf".to_owned(), "turf".to_owned())]);
        assert_eq!(q.revision, p.revision + 1);
        assert!(main(&s(&["preset", "blend", "--preset", &f, "turf"])).is_err());
        assert_eq!(main(&s(&["preset", "show", &f])), Ok(true));
        assert_eq!(
            main(&s(&["preset", "save", "--store", &store, "--from", &f])),
            Ok(true)
        );
        assert_eq!(
            main(&s(&["preset", "save", "--store", &store, "--from", &f])),
            Ok(true)
        );
        assert_eq!(main(&s(&["preset", "list", "--store", &store])), Ok(true));
        let st = PresetStore::new(&store);
        assert_eq!(st.revisions("synth", "day").unwrap(), vec![1, 2]);
        assert!(
            main(&s(&[
                "preset",
                "show",
                &dir.join("missing.toml").to_string_lossy()
            ]))
            .is_err()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
