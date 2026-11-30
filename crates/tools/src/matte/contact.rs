//! `notele-tools contact-sheet matte --clips DIR [--preset FILE] --out F.ppm
//! [--frames K]` (D-027 item 10): picture | keyer matte | magenta test stripe
//! under the matte, `K` frames per clip (default 3, evenly spaced), one row
//! per frame, for every clip under `DIR`: synthetic clip directories (read
//! natively, with the truth camera's field stripe) or `.mov`, `.mxf` and
//! `.mp4` files (decoded by the FFmpeg CLI; without a camera the test
//! stripe is a horizontal image band). `--preset` is required for
//! non-synthetic clips; synthetic clips default to the committed preset.
//!
//! With no clips under `DIR` (or no such directory) it prints
//! `no clips under <DIR> (real footage arrives with card M2-01)` and exits
//! 2. Nothing is fabricated.

use super::GpuKeyer;
use super::clip::{self, ClipSource};
use super::footprint;
use super::sheet::{self, Tile};
use notele_render::GpuContext;
use std::path::{Path, PathBuf};

pub const USAGE: &str = "\
contact-sheet matte --clips <dir> [--preset <file>] --out <file.ppm> [--frames <k>]";

/// Default frames per clip.
pub const DEFAULT_FRAMES: u32 = 3;
/// Deepest directory level walked below `--clips`.
const MAX_DEPTH: usize = 4;

struct Args {
    clips: PathBuf,
    preset: Option<PathBuf>,
    out: PathBuf,
    frames: u32,
}

fn parse(args: &[String]) -> Result<Args, String> {
    let (mut clips, mut preset, mut out, mut frames) = (None, None, None, DEFAULT_FRAMES);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| -> Result<&String, String> {
            it.next()
                .ok_or_else(|| format!("contact-sheet matte: {flag} needs a value\n{USAGE}"))
        };
        match a.as_str() {
            "--clips" => clips = Some(PathBuf::from(value("--clips")?)),
            "--preset" => preset = Some(PathBuf::from(value("--preset")?)),
            "--out" => out = Some(PathBuf::from(value("--out")?)),
            "--frames" => {
                let v = value("--frames")?;
                frames =
                    v.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
                        format!("contact-sheet matte: --frames: '{v}' must be >= 1")
                    })?;
            }
            other => {
                return Err(format!(
                    "contact-sheet matte: unexpected argument '{other}'\n{USAGE}"
                ));
            }
        }
    }
    Ok(Args {
        clips: clips.ok_or_else(|| format!("contact-sheet matte: --clips is required\n{USAGE}"))?,
        preset,
        out: out.ok_or_else(|| format!("contact-sheet matte: --out is required\n{USAGE}"))?,
        frames,
    })
}

/// Clips under `dir`: synthetic clip directories and video files, sorted.
pub fn find_clips(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(dir, 0, &mut out);
    out.sort();
    out
}

fn walk(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
    if clip::is_synth_clip(dir) {
        out.push(dir.to_path_buf());
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            if depth < MAX_DEPTH {
                walk(&p, depth + 1, out);
            }
        } else if p
            .extension()
            .and_then(|x| x.to_str())
            .is_some_and(|x| matches!(x.to_ascii_lowercase().as_str(), "mov" | "mxf" | "mp4"))
        {
            out.push(p);
        }
    }
}

fn spread(frames: u32, k: u32) -> Vec<u32> {
    (0..k)
        .map(|i| {
            (((f64::from(i) + 0.5) * f64::from(frames) / f64::from(k)).floor() as u32)
                .min(frames.saturating_sub(1))
        })
        .collect()
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let clips = if a.clips.is_dir() {
        find_clips(&a.clips)
    } else {
        Vec::new()
    };
    if clips.is_empty() {
        return Err(format!(
            "no clips under {} (real footage arrives with card M2-01)",
            a.clips.display()
        ));
    }
    let any_real = clips.iter().any(|c| !c.is_dir());
    let preset_path = match (&a.preset, any_real) {
        (Some(p), _) => p.clone(),
        (None, false) => super::default_preset_path()?,
        (None, true) => {
            return Err(format!(
                "contact-sheet matte: --preset is required for real footage ({} non-synthetic clip(s) under {})",
                clips.iter().filter(|c| !c.is_dir()).count(),
                a.clips.display()
            ));
        }
    };
    let preset = super::load_preset(&preset_path)?;
    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    println!(
        "contact-sheet matte: adapter {}; preset {} (revision {})",
        gpu.describe(),
        preset_path.display(),
        preset.revision
    );
    let mut keyer = GpuKeyer::new(gpu, preset);
    let mut rows: Vec<Vec<Tile>> = Vec::new();
    for c in &clips {
        let mut src = ClipSource::open(c)?;
        let (w, h) = src.size();
        println!(
            "contact-sheet matte: {}: {} frames {w}x{h}",
            src.describe(),
            src.frames()
        );
        for n in spread(src.frames(), a.frames) {
            let planar = src.read_frame(n)?;
            let stripe = match &src {
                ClipSource::Synth(s) => {
                    let line = s.truth(n)?;
                    match s.camera(&line) {
                        Some(cam) => {
                            let fp = footprint::footprint(&cam, &s.surface, &s.extent, 0);
                            match sheet::stripe_position(&fp) {
                                Some(x0) => {
                                    sheet::field_stripe(&fp, x0, super::eval::STRIPE_HALF_WIDTH_M)
                                }
                                None => vec![0.0; (w * h) as usize],
                            }
                        }
                        None => sheet::image_band(w as usize, h as usize),
                    }
                }
                ClipSource::Ffmpeg(_) => sheet::image_band(w as usize, h as usize),
            };
            let keyed = keyer.key(&planar, None, u64::from(n))?;
            println!(
                "contact-sheet matte: {}: frame {n}: paintable {:.3} uncertain {:.3} (whole frame), keyer {:.2} ms (rough)",
                c.display(),
                keyed.stats.paintable_in_graphics,
                keyed.stats.uncertain_in_graphics,
                keyed.gpu_ms
            );
            rows.push(vec![
                sheet::picture_tile(&planar),
                sheet::matte_tile(&keyed.matte, w as usize, h as usize),
                sheet::stripe_tile(&planar, &keyed.matte, &stripe),
            ]);
        }
    }
    sheet::write_ppm(&a.out, &rows, 3).map_err(|e| format!("{}: {e}", a.out.display()))?;
    println!(
        "contact-sheet matte: {} ({} rows: picture | keyer matte | magenta stripe under the matte; stripe = field stripe through the picture centre for synthetic clips, an image band for real footage without a camera solve)",
        a.out.display(),
        rows.len()
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_and_empty_directories() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_owned()).collect::<Vec<_>>();
        assert!(parse(&s(&["--clips", "d"])).is_err());
        assert!(parse(&s(&["--clips", "d", "--out", "o.ppm", "--frames", "0"])).is_err());
        let a = parse(&s(&["--clips", "d", "--out", "o.ppm", "--frames", "2"])).unwrap();
        assert_eq!(a.frames, 2);
        let e = main(&s(&[
            "--clips",
            "/nonexistent/notele-real",
            "--out",
            "o.ppm",
        ]))
        .unwrap_err();
        assert!(
            e.starts_with(
                "no clips under /nonexistent/notele-real (real footage arrives with card M2-01)"
            ),
            "{e}"
        );
        let dir = std::env::temp_dir().join(format!("notele-contact-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub/notes.txt"), "x").unwrap();
        let e = main(&s(&["--clips", &dir.to_string_lossy(), "--out", "o.ppm"])).unwrap_err();
        assert!(e.starts_with("no clips under"), "{e}");
        assert!(find_clips(&dir).is_empty());
        std::fs::write(dir.join("sub/a.MOV"), "x").unwrap();
        assert_eq!(find_clips(&dir), vec![dir.join("sub/a.MOV")]);
        assert_eq!(spread(90, 3), vec![15, 45, 75]);
        assert_eq!(spread(1, 3), vec![0, 0, 0]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
