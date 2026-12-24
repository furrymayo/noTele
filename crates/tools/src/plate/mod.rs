//! Explicit operator plate capture and hash-checked immutable plate files.
use crate::calibrate::evidence::EvidenceSet;
use crate::matte::clip::{ClipSource, SynthClip};
use crate::matte::regions::{self, RegionRect};
use notele_core::camera::CameraModel;
use notele_core::field::SurfaceModel;
use notele_core::venue::file::PlateReference;
use notele_matte::frame::{FrameView, PlanarFrame};
use notele_matte::plate::{Plate, PlateCapture, PlateRegion, PlateSource};
use std::ops::Range;
use std::path::{Path, PathBuf};

mod cli;
mod files;
pub mod live;
pub use files::{load, next_revision, save};
#[cfg(test)]
mod tests;

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = cli::parse(args)?;
    if a.batch {
        let clips = crate::matte::contact::find_clips(&a.clip);
        if clips.is_empty() {
            return Err(format!("{}: no clips", a.clip.display()));
        }
        for clip in clips {
            let dest = a.out.join(mirrored_path(&a.clip, &clip)?);
            capture_truth(&clip, &a.graphics, &dest, a.frames.clone(), a.revision)?;
        }
    } else if a.truth {
        capture_truth(&a.clip, &a.graphics, &a.out, a.frames, a.revision)?;
    } else {
        let venue_path = a.venue.as_deref().ok_or("plate capture: missing venue")?;
        let shot = a.shot.as_deref().ok_or("plate capture: missing shot")?;
        let mut evidence = EvidenceSet::open(venue_path, Path::new("."))?;
        let fixed = evidence.fixed_camera_for_shot(shot)?;
        let rs = regions::plate_regions(&a.graphics, &evidence.sport)?;
        let mut source = open_source(&a.clip)?;
        let opts = CaptureOptions {
            out: &a.out,
            frames: a.frames,
            revision: a.revision,
            view: shot,
        };
        let paths = capture(
            &mut source,
            &rs,
            &evidence.venue.surface,
            Some(&fixed),
            opts,
        )?;
        if a.write_venue {
            let base = files::parent_dir(venue_path);
            let base =
                std::fs::canonicalize(base).map_err(|e| format!("{}: {e}", base.display()))?;
            let mut refs = Vec::new();
            for header in paths {
                let plate = load(&header)?;
                let absolute = std::fs::canonicalize(&header).map_err(|e| e.to_string())?;
                let relative = relative_path(&base, &absolute)?;
                refs.push(PlateReference {
                    graphic_id: plate.region().graphic_id,
                    shot: shot.into(),
                    file: relative,
                    sha256: crate::fileio::sha256(&header)?,
                    revision: plate.revision(),
                });
            }
            bind_written(&mut evidence.venue.plates, refs);
            evidence.venue.revision = evidence
                .venue
                .revision
                .checked_add(1)
                .ok_or("venue revision overflow")?;
            let text = evidence.venue.to_toml().map_err(|e| e.to_string())?;
            files::atomic(venue_path, text.as_bytes())?;
        }
    }
    Ok(true)
}

fn bind_written(bound: &mut Vec<PlateReference>, written: Vec<PlateReference>) {
    for entry in written {
        bound.retain(|p| p.graphic_id != entry.graphic_id || p.shot != entry.shot);
        bound.push(entry);
    }
    bound.sort_by(|a, b| (&a.shot, a.graphic_id).cmp(&(&b.shot, b.graphic_id)));
}

pub fn open_source(path: &Path) -> Result<ClipSource, String> {
    if path.is_dir() && !crate::matte::clip::is_synth_clip(path) {
        if path.join("clip.json").exists() {
            return Err(format!("{}: invalid synthetic clip.json", path.display()));
        }
        let clips = crate::matte::contact::find_clips(path);
        if clips.len() != 1 {
            return Err(format!(
                "{}: expected exactly one clip, found {}",
                path.display(),
                clips.len()
            ));
        }
        return ClipSource::open(&clips[0]);
    }
    ClipSource::open(path)
}

pub fn mirrored_path(root: &Path, clip: &Path) -> Result<PathBuf, String> {
    if root == clip {
        return clip
            .file_name()
            .map(PathBuf::from)
            .ok_or("clip has no name".into());
    }
    let relative = clip
        .strip_prefix(root)
        .map_err(|_| "clip is outside batch root")?;
    let sub_suite = root.file_name().filter(|s| {
        s.to_str().is_some_and(|s| s.starts_with("SYN-"))
            && !relative
                .components()
                .next()
                .is_some_and(|c| c.as_os_str().to_string_lossy().starts_with("SYN-"))
    });
    Ok(sub_suite.map_or_else(
        || relative.to_path_buf(),
        |sub| Path::new(sub).join(relative),
    ))
}

/// Make a portable slash-separated path relative to the venue, allowing a
/// shared data sibling just as lens references do (D-047 c).
fn relative_path(base: &Path, target: &Path) -> Result<String, String> {
    let a: Vec<_> = base.components().collect();
    let b: Vec<_> = target.components().collect();
    let same = a.iter().zip(&b).take_while(|(x, y)| x == y).count();
    if same == 0 {
        return Err("plate and venue have no common filesystem root".into());
    }
    let mut parts = vec!["..".to_owned(); a.len() - same];
    for c in &b[same..] {
        parts.push(
            c.as_os_str()
                .to_str()
                .ok_or("plate path is not UTF-8")?
                .to_owned(),
        );
    }
    Ok(parts.join("/"))
}

pub fn capture_truth(
    clip: &Path,
    graphics: &Path,
    out: &Path,
    frames: Option<Range<u32>>,
    revision: Option<u64>,
) -> Result<Vec<PathBuf>, String> {
    let synth = SynthClip::open(clip)
        .map_err(|e| format!("--truth requires valid synthetic truth: {e}"))?;
    let rs = crate::matte::eval::clip_regions(&synth.clip, graphics)?
        .ok_or("plate capture requires area graphics on a court")?;
    let surface = synth.surface.clone();
    let mut source = ClipSource::Synth(Box::new(synth));
    capture(
        &mut source,
        &rs,
        &surface,
        None,
        CaptureOptions {
            out,
            frames,
            revision,
            view: "truth",
        },
    )
}

struct CaptureOptions<'a> {
    out: &'a Path,
    frames: Option<Range<u32>>,
    revision: Option<u64>,
    view: &'a str,
}

fn capture(
    source: &mut ClipSource,
    rs: &[RegionRect],
    surface: &SurfaceModel,
    fixed: Option<&CameraModel>,
    opts: CaptureOptions<'_>,
) -> Result<Vec<PathBuf>, String> {
    let range = opts.frames.unwrap_or(0..source.frames());
    if range.is_empty() || range.end > source.frames() {
        return Err("plate capture: --frames outside clip or empty clip".into());
    }
    let path = match source {
        ClipSource::Synth(s) => s.dir.join("clip.mov"),
        ClipSource::Ffmpeg(f) => f.path.clone(),
    };
    files::protect_source(&path, opts.out)?;
    let clip_sha256 = crate::fileio::sha256(&path)?;
    let mut captures = Vec::new();
    for r in rs {
        let header = opts.out.join(format!("plate-{}.toml", r.graphic_id));
        let revision = next_revision(&header, opts.revision)?;
        let region = PlateRegion::around(r.graphic_id, r.graphic).map_err(|e| e.to_string())?;
        let accumulator = PlateCapture::new(region, surface).map_err(|e| e.to_string())?;
        captures.push((accumulator, revision));
    }
    for n in range.clone() {
        let cam = match fixed {
            Some(c) => c.clone(),
            None => match source {
                ClipSource::Synth(s) => s
                    .camera(&s.truth(n)?)
                    .ok_or_else(|| format!("truth frame {n}: invalid camera"))?,
                ClipSource::Ffmpeg(_) => return Err("--truth refuses non-synthetic clips".into()),
            },
        };
        let picture = source.read_frame(n)?;
        let frame = FrameView::Planar16(PlanarFrame {
            width: picture.width,
            height: picture.height,
            y: &picture.y,
            cb: &picture.cb,
            cr: &picture.cr,
        });
        for (accumulator, _) in &mut captures {
            accumulator
                .add_frame(&frame, &cam)
                .map_err(|e| format!("plate capture frame {n}: {e}"))?;
        }
    }
    // Finish every plate before publishing any, including unseen graphics:
    // provenance/integrity errors must not be hidden by a not-in-shot skip.
    let plates = captures
        .into_iter()
        .map(|(a, revision)| {
            a.finish(
                revision,
                PlateSource {
                    clip_sha256: clip_sha256.clone(),
                    frames: range.clone().collect(),
                    view: opts.view.into(),
                    captured_by: "notele-tools plate capture".into(),
                },
            )
            .map_err(|e| e.to_string())
        })
        .collect::<Result<Vec<_>, _>>()?;
    publish(opts.out, plates)
}

fn publish(out: &Path, plates: Vec<Plate>) -> Result<Vec<PathBuf>, String> {
    let mut seen = Vec::new();
    for plate in plates {
        if plate.valid().contains(&1) {
            seen.push(plate);
        } else {
            println!(
                "plate capture: graphic {} not in shot",
                plate.region().graphic_id
            );
        }
    }
    if seen.is_empty() {
        return Err("plate capture: no graphic in shot".into());
    }
    let mut paths = Vec::new();
    for plate in seen {
        let (graphic, region) = valid_fractions(&plate);
        let path = save(out, &plate)?;
        let rings = plate.station_report();
        let per_ring = |r: u8| plate.patches().iter().filter(|p| p.ring == r).count();
        println!(
            "plate capture: {} revision {}: graphic_valid={graphic:.6} region_valid={region:.6} patches={} (ring1 {} ring2 {}) (D-060/D-063, tau {})",
            path.display(),
            plate.revision(),
            plate.patches().len(),
            per_ring(1),
            per_ring(2),
            notele_matte::plate::PATCH_TEXTURE_MAD_CODES
        );
        for s in rings {
            println!(
                "plate capture: {}: ring {} at {:.2} m: stations={} admitted={} textured={} invalid={} max_textured_mad={:.2}",
                path.display(),
                s.ring,
                s.offset_m,
                s.stations,
                s.admitted,
                s.textured,
                s.invalid,
                s.max_textured_mad
            );
        }
        if plate.patches().len() < notele_matte::plate::MIN_PATCHES {
            println!(
                "plate capture: {}: fewer than {} flat sensor patches; every frame will refuse fewer_than_four_usable_patches",
                path.display(),
                notele_matte::plate::MIN_PATCHES
            );
        }
        paths.push(path);
    }
    Ok(paths)
}

fn valid_fractions(plate: &Plate) -> (f64, f64) {
    let mut graphic = (0usize, 0usize);
    let bounds = plate.region();
    for (i, valid) in plate.valid().iter().enumerate() {
        let x = bounds.region[0]
            + (i % plate.width() as usize) as f64 * notele_matte::plate::TEXEL_M
            + notele_matte::plate::TEXEL_M / 2.0;
        let y = bounds.region[2]
            + (i / plate.width() as usize) as f64 * notele_matte::plate::TEXEL_M
            + notele_matte::plate::TEXEL_M / 2.0;
        if (bounds.graphic[0]..=bounds.graphic[1]).contains(&x)
            && (bounds.graphic[2]..=bounds.graphic[3]).contains(&y)
        {
            graphic.0 += usize::from(*valid != 0);
            graphic.1 += 1;
        }
    }
    (
        graphic.0 as f64 / graphic.1.max(1) as f64,
        plate.valid().iter().filter(|v| **v != 0).count() as f64
            / plate.valid().len().max(1) as f64,
    )
}
