//! `notele-tools testimage` and `notele-tools eval logo` (card M2-12,
//! docs/ACCEPTANCE.md T-LOGO, docs/SPEC.md §6.2, §9.5, §11.2).
//!
//! `testimage` writes a licence-clean fiducial test image from a seed
//! (`notele_render::testimage`), as a 16-bit sRGB-tagged PNG, and prints
//! its size and SHA-256 for a graphics file's `[[image]]` row.
//!
//! `eval logo` loads a sport file with a preset, loads a graphics file
//! against it, loads and converts every image the file names (refusing
//! what SPEC §6.2 refuses, reporting a missing, oversized or hash-mismatched
//! image as a refusal that leaves its graphic undrawn), then on seeded
//! court poses draws every image-filled graphic and measures T-LOGO (a):
//! the texel coordinate the GPU sampled at every pixel inside the area
//! against the `f64` reference, converted back to image pixels. Flat
//! surface (a court). Writes the T-LOGO report and, on request, a contact
//! sheet of the graphics over the court's markings.

use crate::report::context::{Context, ProcessEnv};
use crate::report::{EvidenceClass, Metric, Op};
use notele_core::CameraId;
use notele_core::camera::{
    CameraModel, CameraMount, CameraPose, MountAttitude, Projection, Ptz, RadialDistortion,
};
use notele_core::conformance::SplitMix64;
use notele_core::field::{FieldModel, Marking, MarkingGeometry, Surface, SurfaceModel};
use notele_core::geometry::{FieldPoint, ImagePoint, ImageSize, SurfacePoint};
use notele_core::hash;
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};
use notele_core::sport::graphics::GraphicsFile;
use notele_core::sport::{LoadOptions, SportDefinition};
use notele_render::image::{ImageError, ImageStore, ImageTexels, decode_png, local_to_field};
use notele_render::testimage::TestImage;
use notele_render::{DrawItem, FieldGraphicsRenderer, GpuContext, Layer};
use std::path::{Path, PathBuf};

/// T-LOGO (a): texel placement against the `f64` reference, px.
pub const TEXEL_LIMIT_PX: f64 = 0.05;
const DEFAULT_POSES: usize = 12;
const DEFAULT_SIZE: u32 = 256;

pub const TESTIMAGE_USAGE: &str =
    "usage: notele-tools testimage --seed <n> --out <file.png> [--size <w>x<h>]";
pub const EVAL_USAGE: &str = "usage: notele-tools eval logo --sport <file> --preset <name> [--param <name>=<value>]... \
--graphics <file> [--images <dir>] [--poses <n>] [--seed <n>] [--contact-sheet <file.ppm>]
       notele-tools eval logo --suite <MANIFEST.json|dir> [--graphics <file>] [--contact-sheet <file.ppm>]
  --suite: the court clips of a synth suite manifest (SYN-BB, card M2-14) are the poses
           (frame 0 of each clip, the clip's preset and --param overrides); the images are
           the generated test images the clips carry, checked against the graphics file
           (default data/graphics/bb-test.toml).";

// ---------------------------------------------------------------------------
// testimage

struct TestImageArgs {
    seed: u64,
    out: PathBuf,
    size: (u32, u32),
}

fn parse_testimage(args: &[String]) -> Result<TestImageArgs, String> {
    let (mut seed, mut out, mut size) = (None, None, (DEFAULT_SIZE, DEFAULT_SIZE));
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("{a} needs a value\n{TESTIMAGE_USAGE}"))
        };
        match a.as_str() {
            "--seed" => {
                seed = Some(
                    value()?
                        .parse::<u64>()
                        .map_err(|e| format!("--seed: {e}"))?,
                )
            }
            "--out" => out = Some(PathBuf::from(value()?)),
            "--size" => {
                let v = value()?;
                let (w, h) = v
                    .split_once('x')
                    .ok_or_else(|| format!("--size: '{v}' is not <w>x<h>"))?;
                size = (
                    w.parse().map_err(|e| format!("--size: {e}"))?,
                    h.parse().map_err(|e| format!("--size: {e}"))?,
                );
            }
            other => {
                return Err(format!(
                    "testimage: unknown argument '{other}'\n{TESTIMAGE_USAGE}"
                ));
            }
        }
    }
    Ok(TestImageArgs {
        seed: seed.ok_or_else(|| format!("testimage: --seed is required\n{TESTIMAGE_USAGE}"))?,
        out: out.ok_or_else(|| format!("testimage: --out is required\n{TESTIMAGE_USAGE}"))?,
        size,
    })
}

pub fn testimage_main(args: &[String]) -> Result<bool, String> {
    let a = parse_testimage(args)?;
    let img = TestImage::generate(a.seed, a.size.0, a.size.1);
    let png = img.png();
    if let Some(dir) = a.out.parent()
        && !dir.as_os_str().is_empty()
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    std::fs::write(&a.out, &png).map_err(|e| format!("{}: {e}", a.out.display()))?;
    println!(
        "testimage: seed {} -> {} ({} x {}, 16-bit RGBA, sRGB; {} fiducials, {} patches)\nsha256 = \"{}\"",
        a.seed,
        a.out.display(),
        img.width,
        img.height,
        img.fiducials.len(),
        img.patches.len(),
        hash::hex(&hash::sha256(&png))
    );
    Ok(true)
}

// ---------------------------------------------------------------------------
// eval logo

struct EvalArgs {
    sport: PathBuf,
    preset: Option<String>,
    params: Vec<(String, String)>,
    graphics: PathBuf,
    images: Option<PathBuf>,
    poses: usize,
    seed: u64,
    contact_sheet: Option<PathBuf>,
    /// A synth suite manifest whose court clips are the poses (M2-14).
    suite: Option<PathBuf>,
}

/// The graphics file `--suite` checks the clips' image logos against when
/// `--graphics` is not given.
const SUITE_GRAPHICS: &str = "data/graphics/bb-test.toml";

fn parse_eval(args: &[String]) -> Result<EvalArgs, String> {
    let mut a = EvalArgs {
        sport: PathBuf::new(),
        preset: None,
        params: Vec::new(),
        graphics: PathBuf::new(),
        images: None,
        poses: DEFAULT_POSES,
        seed: 1,
        contact_sheet: None,
        suite: None,
    };
    let (mut sport, mut graphics) = (false, false);
    let mut it = args.iter();
    while let Some(k) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("{k} needs a value\n{EVAL_USAGE}"))
        };
        match k.as_str() {
            "--sport" => {
                a.sport = PathBuf::from(value()?);
                sport = true;
            }
            "--preset" => a.preset = Some(value()?.clone()),
            "--param" => {
                let v = value()?;
                let (name, val) = v
                    .split_once('=')
                    .ok_or_else(|| format!("--param: '{v}' is not <name>=<value>"))?;
                let (name, val) = (name.trim(), val.trim());
                if name.is_empty() || val.is_empty() {
                    return Err(format!("--param: '{v}' is not <name>=<value>"));
                }
                a.params.push((name.to_owned(), val.to_owned()));
            }
            "--graphics" => {
                a.graphics = PathBuf::from(value()?);
                graphics = true;
            }
            "--images" => a.images = Some(PathBuf::from(value()?)),
            "--poses" => {
                a.poses = value()?.parse().map_err(|e| format!("--poses: {e}"))?;
                if a.poses == 0 {
                    return Err("--poses must be at least 1".into());
                }
            }
            "--seed" => a.seed = value()?.parse().map_err(|e| format!("--seed: {e}"))?,
            "--contact-sheet" => a.contact_sheet = Some(PathBuf::from(value()?)),
            "--suite" => a.suite = Some(PathBuf::from(value()?)),
            other => {
                return Err(format!(
                    "eval logo: unknown argument '{other}'\n{EVAL_USAGE}"
                ));
            }
        }
    }
    if a.suite.is_some() {
        if sport || a.preset.is_some() || !a.params.is_empty() || a.images.is_some() {
            return Err(format!(
                "eval logo: --suite takes its sport, presets, params and images from the manifest's clips\n{EVAL_USAGE}"
            ));
        }
        if !graphics {
            a.graphics = PathBuf::from(SUITE_GRAPHICS);
        }
        return Ok(a);
    }
    if !sport || !graphics {
        return Err(format!(
            "eval logo: --sport and --graphics are required\n{EVAL_USAGE}"
        ));
    }
    Ok(a)
}

/// The sport, the graphics file and its images, loaded; refusals listed.
pub struct LoadedLogo {
    pub sport: SportDefinition,
    pub file: GraphicsFile,
    /// Converted images by `ImageId`, ready to upload.
    pub images: Vec<(notele_core::scene::ImageId, ImageTexels)>,
    /// Images the file names that could not be used (SPEC §6.2, §9.4).
    pub refusals: Vec<String>,
}

/// Loads everything `eval logo` needs without a GPU (shared with tests).
/// Image paths resolve against `image_dir` when given, else against the
/// graphics file's directory (SPEC §9.5), else under `$NOTELE_DATA/images`.
/// Test images are never committed (`testimage` regenerates them from the
/// seed the graphics file names), so `eval logo --images <dir>` points at
/// where they were written.
pub fn load(
    sport_path: &Path,
    options: &LoadOptions,
    graphics_path: &Path,
    image_dir: Option<&Path>,
) -> Result<LoadedLogo, String> {
    let sport_text = std::fs::read_to_string(sport_path)
        .map_err(|e| format!("{}: {e}", sport_path.display()))?;
    let sport = SportDefinition::from_toml_str_with(
        &sport_path.display().to_string(),
        &sport_text,
        options,
    )
    .map_err(|e| {
        let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
        format!("sport file did not load:\n{}", lines.join("\n"))
    })?;
    let gtext = std::fs::read_to_string(graphics_path)
        .map_err(|e| format!("{}: {e}", graphics_path.display()))?;
    let file = GraphicsFile::from_toml_str(&graphics_path.display().to_string(), &gtext, &sport)
        .map_err(|e| {
            let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
            format!("graphics file did not load:\n{}", lines.join("\n"))
        })?;
    ground_graphics_only(&file, graphics_path, "eval logo (T-LOGO)")?;
    let beside = graphics_path.parent().unwrap_or(Path::new("."));
    let mut images = Vec::new();
    let mut refusals = Vec::new();
    for im in file.images() {
        // --images wins; else beside the graphics file; else, for the PLAN's
        // Prove line (`testimage --out "$NOTELE_DATA/images/..."`), under
        // $NOTELE_DATA/images. The report names the path it used.
        let path = match image_dir {
            Some(d) => im.resolve(d),
            None => {
                let p = im.resolve(beside);
                match std::env::var_os("NOTELE_DATA") {
                    Some(nd) if !p.is_file() => {
                        let alt = im.resolve(&PathBuf::from(nd).join("images"));
                        if alt.is_file() { alt } else { p }
                    }
                    _ => p,
                }
            }
        };
        match decode_png(&path) {
            Ok(d) if d.sha256 != im.sha256 => refusals.push(
                ImageError::Hash {
                    path,
                    expected: hash::hex(&im.sha256),
                    actual: hash::hex(&d.sha256),
                }
                .to_string(),
            ),
            Ok(d) => images.push((im.id, ImageTexels::from_decoded(&d))),
            Err(e) => refusals.push(e.to_string()),
        }
    }
    Ok(LoadedLogo {
        sport,
        file,
        images,
        refusals,
    })
}

/// Card MB-01: T-LOGO and T-CONFCAL measure graphics on the ground (the
/// floor e95 map, the surface quadric). A graphics file with a graphic on
/// a surface plane is refused, naming the graphic and its plane (`eval
/// plane` measures plane graphics, ACCEPTANCE T-PLANE); it is never
/// measured as if it lay on the ground.
pub(crate) fn ground_graphics_only(
    file: &GraphicsFile,
    path: &Path,
    tool: &str,
) -> Result<(), String> {
    let on_planes: Vec<String> = file
        .graphics()
        .iter()
        .zip(file.graphic_names())
        .filter_map(|(g, name)| match g.surface() {
            Some(notele_core::field::SurfaceRef::Plane(id)) => {
                Some(format!("graphic {} '{name}' is on plane '{id}'", g.id.0))
            }
            _ => None,
        })
        .collect();
    if on_planes.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "{}: {tool} measures ground graphics only; {} (use eval plane)",
            path.display(),
            on_planes.join("; ")
        ))
    }
}

/// Loads a sport and a graphics file as [`load`] does, but the images are
/// the generated test images `(seed, width, height)` instead of files: an
/// `[[image]]` row is satisfied by the generated image whose PNG hash it
/// names, and refused when none matches (card M2-14: the suite's clips
/// carry their image logos as recipes, never as files).
pub fn load_generated(
    sport_path: &Path,
    options: &LoadOptions,
    graphics_path: &Path,
    generated: &[(u64, u32, u32)],
) -> Result<LoadedLogo, String> {
    let sport_text = std::fs::read_to_string(sport_path)
        .map_err(|e| format!("{}: {e}", sport_path.display()))?;
    let sport = SportDefinition::from_toml_str_with(
        &sport_path.display().to_string(),
        &sport_text,
        options,
    )
    .map_err(|e| {
        let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
        format!("sport file did not load:\n{}", lines.join("\n"))
    })?;
    let gtext = std::fs::read_to_string(graphics_path)
        .map_err(|e| format!("{}: {e}", graphics_path.display()))?;
    let file = GraphicsFile::from_toml_str(&graphics_path.display().to_string(), &gtext, &sport)
        .map_err(|e| {
            let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
            format!("graphics file did not load:\n{}", lines.join("\n"))
        })?;
    ground_graphics_only(&file, graphics_path, "eval logo (T-LOGO)")?;
    let decoded: Vec<_> = generated
        .iter()
        .map(|&(seed, w, h)| (seed, TestImage::generate(seed, w, h).decoded()))
        .collect();
    let mut images = Vec::new();
    let mut refusals = Vec::new();
    for im in file.images() {
        match decoded.iter().find(|(_, d)| d.sha256 == im.sha256) {
            Some((_, d)) => images.push((im.id, ImageTexels::from_decoded(d))),
            None => refusals.push(format!(
                "{}: no generated test image has sha256 {} (the clips carry seeds {:?})",
                im.path.display(),
                hash::hex(&im.sha256),
                generated.iter().map(|g| g.0).collect::<Vec<_>>()
            )),
        }
    }
    Ok(LoadedLogo {
        sport,
        file,
        images,
        refusals,
    })
}

/// A broadcast-style court camera: on the -y side, 6 to 12 m up, 15 to 30 m
/// out, looking at a point near the graphic, focal 2 000 to 9 000 px, a
/// little barrel.
fn court_camera(rng: &mut SplitMix64, look_at: SurfacePoint) -> CameraModel {
    let centre = FieldPoint::new(
        look_at.x + rng.range(-10.0, 10.0),
        rng.range(-30.0, -15.0),
        rng.range(6.0, 12.0),
    );
    let target = FieldPoint::new(
        look_at.x + rng.range(-1.0, 1.0),
        look_at.y + rng.range(-1.0, 1.0),
        0.0,
    );
    let focal_px = rng.log_range(2000.0, 9000.0);
    let distortion = RadialDistortion {
        k1: rng.range(-0.15, 0.0),
        k2: 0.0,
    };
    let v = target.minus(centre).to_array();
    let len = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    CameraModel {
        mount: CameraMount {
            camera: CameraId("eval-logo".into()),
            rotation_centre: centre,
            attitude: MountAttitude::default(),
            nodal_offset_m: 0.0,
        },
        raster: ImageSize::HD_1080,
        principal_point: ImagePoint::new(960.0, 540.0),
        max_valid_radius: distortion.conditioned_radius().min(3.0),
        pose: CameraPose {
            ptz: Ptz {
                pan_rad: v[0].atan2(v[1]),
                tilt_rad: (-v[2] / len).asin(),
                focal_px,
            },
            distortion,
        },
    }
}

/// Centre of an area graphic's image rectangle in the field frame.
fn fill_centre(g: &Graphic) -> Option<SurfacePoint> {
    let ai = g.shape.image()?;
    let local = SurfacePoint::new(
        (ai.x_min_m + ai.x_max_m) / 2.0,
        (ai.y_min_m + ai.y_max_m) / 2.0,
    );
    local_to_field(&g.anchor, local)
}

struct ViewMeasure {
    pixels: usize,
    max_px: f64,
    misses: usize,
    drawn: usize,
    skipped: usize,
}

/// T-LOGO (a) on one pose: every image graphic's texel map against the
/// `f64` reference through the camera.
fn measure_pose(
    gpu: &GpuContext,
    r: &FieldGraphicsRenderer,
    cam: &CameraModel,
    surface: &dyn Surface,
    graphics: &[Graphic],
    store: &ImageStore,
) -> Result<ViewMeasure, String> {
    let mut out = ViewMeasure {
        pixels: 0,
        max_px: 0.0,
        misses: 0,
        drawn: 0,
        skipped: 0,
    };
    for g in graphics {
        let Some(fill) = g.shape.image() else {
            continue;
        };
        let Some(tex) = store.get(fill.image) else {
            out.skipped += 1;
            continue;
        };
        let (iw, ih) = (f64::from(tex.width), f64::from(tex.height));
        let item = DrawItem {
            graphic: g,
            gain: 1.0,
        };
        let (map, st) = r
            .draw_texel_map(gpu, cam, surface, &item, store)
            .map_err(|e| e.to_string())?;
        if !st.drawn {
            out.skipped += usize::from(st.image_skip.is_some());
            continue;
        }
        out.drawn += 1;
        for j in 0..map.raster.height {
            for i in 0..map.raster.width {
                let Some(t) = map.at(i, j) else {
                    continue;
                };
                if t[3] <= 0.0 {
                    continue;
                }
                if t[2] < 0.5 {
                    out.misses += usize::from(t[3] >= 1.0);
                    continue;
                }
                let px = ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5);
                let s = f64::from(t[0]) / iw;
                let v = f64::from(t[1]) / ih;
                let local = SurfacePoint::new(
                    fill.x_min_m + s * (fill.x_max_m - fill.x_min_m),
                    fill.y_max_m - v * (fill.y_max_m - fill.y_min_m),
                );
                let Some(field) = local_to_field(&g.anchor, local) else {
                    continue;
                };
                let Some(p) = cam.project(surface.point(field)) else {
                    out.misses += 1;
                    continue;
                };
                let d = ((p.u - px.u).powi(2) + (p.v - px.v).powi(2)).sqrt();
                if d.is_finite() {
                    out.max_px = out.max_px.max(d);
                    out.pixels += 1;
                } else {
                    out.misses += 1;
                }
            }
        }
    }
    Ok(out)
}

pub fn eval_main(args: &[String]) -> Result<bool, String> {
    let a = parse_eval(args)?;
    if a.suite.is_some() {
        return eval_suite(&a);
    }
    let options = LoadOptions {
        preset: a.preset.clone(),
        overrides: a.params.clone(),
    };
    let loaded = load(&a.sport, &options, &a.graphics, a.images.as_deref())?;
    let sport_what = match &a.preset {
        Some(p) => format!("{} --preset {p}", a.sport.display()),
        None => a.sport.display().to_string(),
    };
    println!(
        "eval logo: sport {sport_what} ({}); graphics {}: {} images, {} graphics, {} image-filled",
        loaded.sport.id(),
        a.graphics.display(),
        loaded.file.images().len(),
        loaded.file.graphics().len(),
        loaded
            .file
            .graphics()
            .iter()
            .filter(|g| g.shape.image().is_some())
            .count()
    );
    for r in &loaded.refusals {
        println!("eval logo: ALARM image refused, its graphics stay undrawn: {r}");
    }

    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let adapter = gpu.describe();
    println!("eval logo: adapter {adapter}");
    let ctx = Context::from_env(&ProcessEnv)?;
    let mut violations = Vec::new();
    if ctx.class == EvidenceClass::Ci && !gpu.is_software() {
        violations.push(format!(
            "CI evidence needs the software rasterizer, got {adapter}"
        ));
    }
    let mut store = ImageStore::new();
    let mut budget_refusals = 0usize;
    for (id, texels) in &loaded.images {
        if let Err(e) = store.insert(&gpu, *id, texels) {
            println!("eval logo: ALARM {e}");
            budget_refusals += 1;
        }
    }
    let surface = SurfaceModel::Flat;
    let graphics = loaded.file.graphics();
    let targets: Vec<SurfacePoint> = graphics.iter().filter_map(fill_centre).collect();
    if targets.is_empty() {
        return Err("eval logo: the graphics file has no image-filled area".into());
    }
    let mut rng = SplitMix64::new(a.seed ^ 0x6c6f_676f);
    let mut renderer: Option<FieldGraphicsRenderer> = None;
    let (mut pixels, mut max_px, mut misses, mut drawn, mut skipped, mut poses) =
        (0usize, 0.0f64, 0usize, 0usize, 0usize, 0usize);
    let mut sheet_frames: Vec<(CameraModel, Layer)> = Vec::new();
    let field = loaded.sport.field_model(SurfaceModel::Flat, 0);
    let markings = marking_graphics(&field, 10_000);
    let mut tries = 0;
    while poses < a.poses && tries < a.poses * 20 {
        tries += 1;
        let look_at = targets[tries % targets.len()];
        let cam = court_camera(&mut rng, look_at);
        let r = match &renderer {
            Some(r) if r.raster() == cam.raster => r,
            _ => {
                renderer =
                    Some(FieldGraphicsRenderer::new(&gpu, cam.raster).map_err(|e| e.to_string())?);
                renderer.as_ref().ok_or("renderer")?
            }
        };
        let m = measure_pose(&gpu, r, &cam, &surface, graphics, &store)?;
        skipped = skipped.max(m.skipped);
        if m.drawn == 0 || m.pixels < MIN_POSE_PIXELS {
            continue;
        }
        poses += 1;
        pixels += m.pixels;
        max_px = max_px.max(m.max_px);
        misses += m.misses;
        drawn += m.drawn;
        println!(
            "eval logo: pose {poses}: focal {:.0} px, {} pixels, texel placement max {:.4} px, {} misses",
            cam.pose.ptz.focal_px, m.pixels, m.max_px, m.misses
        );
        if a.contact_sheet.is_some() && sheet_frames.len() < (COLUMNS * ROWS) as usize {
            let items: Vec<DrawItem<'_>> = markings
                .iter()
                .chain(graphics.iter())
                .map(|g| DrawItem {
                    graphic: g,
                    gain: 1.0,
                })
                .collect();
            let (layer, _) = r
                .draw_with(&gpu, &cam, &surface, &items, &store)
                .map_err(|e| e.to_string())?;
            sheet_frames.push((cam.clone(), layer));
        }
    }
    let counts = RunCounts {
        max_px,
        misses,
        poses,
        poses_wanted: a.poses,
        expected_out_of_view: None,
        pixels,
        drawn,
        skipped,
        images_named: loaded.file.images().len(),
        images_loaded: loaded.images.len(),
        images_refused: loaded.refusals.len() + budget_refusals,
        wrong_limit_m: loaded.sport.wrong_limit_m(),
    };
    let metrics = counts.judge(&mut violations);
    let mut notes = vec![
        format!("adapter: {adapter}"),
        format!("sport: {sport_what}"),
        format!("graphics: {}", a.graphics.display()),
        format!("seed: {}", a.seed),
    ];
    notes.extend(loaded.refusals.iter().map(|r| format!("refused: {r}")));
    notes.extend(violations.iter().map(|v| format!("violation: {v}")));
    let report = ctx.report("T-LOGO", None, metrics, notes)?;
    let ok = ctx.finish(&report)?;
    if let Some(path) = &a.contact_sheet {
        write_contact_sheet(&sheet_frames, &field, path)?;
        println!("eval logo: contact sheet written to {}", path.display());
    }
    Ok(ok && violations.is_empty())
}

/// `eval logo --suite`: T-LOGO (a) on the court clips of a synth suite
/// (card M2-14). Each court clip's frame-0 camera is one pose; its preset
/// and `--param` overrides load the sport the graphics file is read
/// against (the logo regions move with the court length); its image logos
/// (seed, size) are the images, which must hash to what the graphics file
/// names. Clips whose logo regions are out of view count as skipped poses,
/// reported; the poses wanted are the clips that show one.
fn eval_suite(a: &EvalArgs) -> Result<bool, String> {
    let manifest = a.suite.as_deref().ok_or("eval logo: --suite")?;
    let m = crate::synth::suite::load_manifest(manifest)?;
    let court: Vec<&serde_json::Value> = m
        .clips()
        .iter()
        .filter(|c| {
            c["recipe"]["image_logos"]
                .as_array()
                .is_some_and(|l| !l.is_empty())
        })
        .collect();
    if court.is_empty() {
        return Err(format!(
            "eval logo: {} has no clips with image logos",
            m.path.display()
        ));
    }
    println!(
        "eval logo: suite {} set {} ({}): {} clips with image logos; graphics {}",
        m.suite.as_str(),
        m.set.as_str(),
        m.path.display(),
        court.len(),
        a.graphics.display()
    );

    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let adapter = gpu.describe();
    println!("eval logo: adapter {adapter}");
    let ctx = Context::from_env(&ProcessEnv)?;
    let mut violations = Vec::new();
    if ctx.class == EvidenceClass::Ci && !gpu.is_software() {
        violations.push(format!(
            "CI evidence needs the software rasterizer, got {adapter}"
        ));
    }
    let surface = SurfaceModel::Flat;
    // One loaded sport + graphics file per (preset, params); one image
    // store (the image ids are the file's, the texels the same images).
    let mut loaded: std::collections::BTreeMap<String, LoadedLogo> = Default::default();
    let mut store = ImageStore::new();
    let mut stored: std::collections::BTreeSet<notele_core::scene::ImageId> = Default::default();
    let (mut images_named, mut images_loaded, mut images_refused) = (0usize, 0usize, 0usize);
    let mut refusal_notes = Vec::new();
    let mut renderer: Option<FieldGraphicsRenderer> = None;
    let (mut pixels, mut max_px, mut misses, mut drawn, mut skipped, mut poses) =
        (0usize, 0.0f64, 0usize, 0usize, 0usize, 0usize);
    let mut tally = LogoViewTally::default();
    // The poses wanted come from the recipes (review round 1, F2): one per
    // clip not built as a tight shot, whatever the rendered clips show.
    for clip in m.clips() {
        if m.def_of(clip)?.logo_in_view_expected() {
            tally.wanted += 1;
        }
    }
    let mut sheet_frames: Vec<(CameraModel, Layer)> = Vec::new();
    let mut sheet_field: Option<FieldModel> = None;
    for clip in &court {
        let id = clip["id"].as_str().unwrap_or_default();
        let d = m.def_of(clip)?;
        let key = d.sport_key();
        if !loaded.contains_key(&key) {
            let (_, sport) = crate::synth::resolve_preset_with(d.preset, &d.params_owned())?;
            let generated: Vec<(u64, u32, u32)> = clip["recipe"]["image_logos"]
                .as_array()
                .map(|l| {
                    l.iter()
                        .filter_map(|g| {
                            Some((
                                g["seed"].as_u64()?,
                                u32::try_from(g["width"].as_u64()?).ok()?,
                                u32::try_from(g["height"].as_u64()?).ok()?,
                            ))
                        })
                        .collect()
                })
                .unwrap_or_default();
            let l = load_generated(&sport.path, &sport.options, &a.graphics, &generated)?;
            images_named += l.file.images().len();
            images_loaded += l.images.len();
            images_refused += l.refusals.len();
            for r in &l.refusals {
                println!("eval logo: ALARM image refused, its graphics stay undrawn: {r}");
                refusal_notes.push(format!("refused: {r}"));
            }
            for (iid, texels) in &l.images {
                if stored.insert(*iid)
                    && let Err(e) = store.insert(&gpu, *iid, texels)
                {
                    println!("eval logo: ALARM {e}");
                    images_refused += 1;
                }
            }
            loaded.insert(key.clone(), l);
        }
        let l = &loaded[&key];
        let dir = m.root.join(clip["dir"].as_str().unwrap_or_default());
        let sc = crate::matte::clip::SynthClip::open(&dir)?;
        let line = sc.truth(0)?;
        let cam = sc
            .camera(&line)
            .ok_or_else(|| format!("{id}: frame 0 has no camera in truth.jsonl"))?;
        let r = match &renderer {
            Some(r) if r.raster() == cam.raster => r,
            _ => {
                renderer =
                    Some(FieldGraphicsRenderer::new(&gpu, cam.raster).map_err(|e| e.to_string())?);
                renderer.as_ref().ok_or("renderer")?
            }
        };
        let graphics = l.file.graphics();
        let mm = measure_pose(&gpu, r, &cam, &surface, graphics, &store)?;
        skipped = skipped.max(mm.skipped);
        let expected = d.logo_in_view_expected();
        let in_view = mm.drawn > 0 && mm.pixels >= MIN_POSE_PIXELS;
        tally.add(expected, in_view);
        if !in_view {
            if expected {
                println!(
                    "eval logo: ALARM {id}: built to show the logo regions, but they are out of view ({} pixels)",
                    mm.pixels
                );
            } else {
                println!(
                    "eval logo: {id}: logo regions out of view ({} pixels), a tight shot by design, not a pose",
                    mm.pixels
                );
            }
            continue;
        }
        poses += 1;
        pixels += mm.pixels;
        max_px = max_px.max(mm.max_px);
        misses += mm.misses;
        drawn += mm.drawn;
        println!(
            "eval logo: {id}: focal {:.0} px, {} pixels, texel placement max {:.4} px, {} misses",
            cam.pose.ptz.focal_px, mm.pixels, mm.max_px, mm.misses
        );
        if a.contact_sheet.is_some() && sheet_frames.len() < (COLUMNS * ROWS) as usize {
            let field = l.sport.field_model(SurfaceModel::Flat, 0);
            let markings = marking_graphics(&field, 10_000);
            let items: Vec<DrawItem<'_>> = markings
                .iter()
                .chain(graphics.iter())
                .map(|g| DrawItem {
                    graphic: g,
                    gain: 1.0,
                })
                .collect();
            let (layer, _) = r
                .draw_with(&gpu, &cam, &surface, &items, &store)
                .map_err(|e| e.to_string())?;
            sheet_frames.push((cam.clone(), layer));
            sheet_field.get_or_insert(field);
        }
    }
    let counts = RunCounts {
        max_px,
        misses,
        poses,
        poses_wanted: tally.wanted,
        expected_out_of_view: Some(tally.expected_out_of_view),
        pixels,
        drawn,
        skipped,
        images_named,
        images_loaded,
        images_refused,
        wrong_limit_m: loaded
            .values()
            .next()
            .map_or(0.0, |l| l.sport.wrong_limit_m()),
    };
    let mut metrics = counts.judge(&mut violations);
    metrics.push(Metric::info(
        "clips_with_logos",
        court.len() as f64,
        "count",
    ));
    metrics.push(Metric::info(
        "clips_logo_out_of_view",
        tally.out_of_view as f64,
        "count",
    ));
    let mut notes = vec![
        format!("adapter: {adapter}"),
        format!(
            "suite: {} set {} ({})",
            m.suite.as_str(),
            m.set.as_str(),
            m.path.display()
        ),
        format!("graphics: {}", a.graphics.display()),
        format!(
            "sports: {}",
            loaded.keys().cloned().collect::<Vec<_>>().join("; ")
        ),
    ];
    notes.extend(refusal_notes);
    notes.extend(violations.iter().map(|v| format!("violation: {v}")));
    let dataset = crate::report::Dataset {
        id: format!("{}-{}", m.suite.as_str(), m.set.as_str()),
        checksum: format!(
            "fnv1a64:{:016x}",
            crate::synth::suite::file_checksum(&m.path)?.0
        ),
    };
    let report = ctx.report("T-LOGO", Some(dataset), metrics, notes)?;
    let ok = ctx.finish(&report)?;
    if let (Some(path), Some(field)) = (&a.contact_sheet, &sheet_field) {
        write_contact_sheet(&sheet_frames, field, path)?;
        println!("eval logo: contact sheet written to {}", path.display());
    }
    Ok(ok && violations.is_empty())
}

/// The per-clip pose accounting of `eval logo --suite` (review round 1,
/// F2): `wanted` is set from the recipes before the clips are measured;
/// each measured clip then adds whether it was expected to show the logo
/// regions and whether it did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LogoViewTally {
    wanted: usize,
    out_of_view: usize,
    /// Clips built to show the logo regions that did not: each one fails
    /// the run.
    expected_out_of_view: usize,
}

impl LogoViewTally {
    fn add(&mut self, expected: bool, in_view: bool) {
        if !in_view {
            self.out_of_view += 1;
            if expected {
                self.expected_out_of_view += 1;
            }
        }
    }
}

/// A view in which the graphics cover fewer pixels than this is not a pose.
const MIN_POSE_PIXELS: usize = 500;

/// What one `eval logo` run counted, judged against T-LOGO's pass lines.
///
/// Every image the graphics file names must load and every image-filled
/// graphic must draw: a refused image (missing, corrupt, wrong hash, colour
/// metadata, over the §9.4 budget) is a failed run, not a reported number,
/// so a fixture that half-breaks (one hash drifting after a `testimage`
/// change) cannot pass CI on the graphics that still draw.
#[derive(Clone, Copy)]
struct RunCounts {
    max_px: f64,
    misses: usize,
    poses: usize,
    poses_wanted: usize,
    /// Suite clips built to show the logo regions that showed none
    /// (`--suite` only; judged there).
    expected_out_of_view: Option<usize>,
    pixels: usize,
    drawn: usize,
    skipped: usize,
    /// `[[image]]` rows in the graphics file.
    images_named: usize,
    images_loaded: usize,
    images_refused: usize,
    wrong_limit_m: f64,
}

impl RunCounts {
    /// The report's metrics; a failed pass line is appended to `violations`.
    fn judge(&self, violations: &mut Vec<String>) -> Vec<Metric> {
        let mut judged = vec![
            (
                "texel_placement_max",
                self.max_px,
                "px",
                Op::Le,
                TEXEL_LIMIT_PX,
            ),
            ("texel_misses", self.misses as f64, "count", Op::Eq, 0.0),
            (
                "poses",
                self.poses as f64,
                "count",
                Op::Ge,
                self.poses_wanted as f64,
            ),
        ];
        if let Some(n) = self.expected_out_of_view {
            judged.push(("poses_expected_out_of_view", n as f64, "count", Op::Eq, 0.0));
        }
        judged.extend([
            ("pixels", self.pixels as f64, "count", Op::Ge, 10_000.0),
            ("graphics_drawn", self.drawn as f64, "count", Op::Ge, 1.0),
            (
                "graphics_skipped",
                self.skipped as f64,
                "count",
                Op::Eq,
                0.0,
            ),
            (
                "images_loaded",
                self.images_loaded as f64,
                "count",
                Op::Eq,
                self.images_named as f64,
            ),
            (
                "images_refused",
                self.images_refused as f64,
                "count",
                Op::Eq,
                0.0,
            ),
        ]);
        let mut metrics = Vec::new();
        for (name, value, unit, op, limit) in judged {
            if !op.holds(value, limit) {
                violations.push(format!(
                    "{name} = {value:e} {unit} fails {} {limit:e}",
                    op.as_str()
                ));
            }
            metrics.push(Metric::judged(name, value, unit, op, limit));
        }
        metrics.push(Metric::info("wrong_limit", self.wrong_limit_m, "m"));
        metrics
    }
}

/// The court's stripe and arc markings as white graphics (for the sheet).
fn marking_graphics(field: &FieldModel, first_id: u32) -> Vec<Graphic> {
    let white = Style {
        colour: Rgb709 {
            r: 0.95,
            g: 0.95,
            b: 0.95,
        },
        opacity: 1.0,
        texture_through: 0.0,
        edge_px: 1.5,
    };
    field
        .markings
        .iter()
        .enumerate()
        .filter_map(|(k, m): (usize, &Marking)| {
            let shape = match &m.geometry {
                MarkingGeometry::Stripe { a, b, width_m } => Shape::Stripe {
                    a: *a,
                    b: *b,
                    width_m: *width_m,
                },
                MarkingGeometry::Arc {
                    centre,
                    radius_m,
                    start_rad,
                    sweep_rad,
                    width_m,
                } => Shape::Arc {
                    centre: *centre,
                    radius_m: *radius_m,
                    start_rad: *start_rad,
                    sweep_rad: *sweep_rad,
                    width_m: *width_m,
                },
                MarkingGeometry::Polygon { .. } => return None,
            };
            Some(Graphic {
                wrong_limit_m: None,
                id: GraphicId(first_id + k as u32),
                anchor: Anchor::Field {
                    surface: notele_core::field::SurfaceRef::Ground,
                    origin: SurfacePoint::new(0.0, 0.0),
                    heading_rad: 0.0,
                },
                plane: Plane::UnderForeground,
                shape,
                style: white,
                taken: true,
                take_fade_frames: 0,
            })
        })
        .collect()
}

const COLUMNS: u32 = 3;
const ROWS: u32 = 2;
const THUMB_SCALE: u32 = 3;

/// A wood-coloured court inside the extent, grey apron outside, dark sky.
fn background(cam: &CameraModel, field: &FieldModel, p: ImagePoint) -> [f32; 3] {
    let Some(f) = cam.pixel_ray(p).and_then(|r| field.intersect(&r)) else {
        return [0.12, 0.12, 0.14];
    };
    let e = field.extent;
    if f.x < e.x_min_m || f.x > e.x_max_m || f.y < e.y_min_m || f.y > e.y_max_m {
        return [0.35, 0.35, 0.38];
    }
    // Plank stripes along x.
    if (f.y / 0.3).floor().rem_euclid(2.0) == 0.0 {
        [0.72, 0.56, 0.36]
    } else {
        [0.68, 0.52, 0.33]
    }
}

fn write_contact_sheet(
    frames: &[(CameraModel, Layer)],
    field: &FieldModel,
    path: &Path,
) -> Result<(), String> {
    if frames.is_empty() {
        return Err("contact sheet: no usable frame".into());
    }
    let (fw, fh) = (frames[0].0.raster.width, frames[0].0.raster.height);
    let (tw, th) = (fw / THUMB_SCALE, fh / THUMB_SCALE);
    let (sw, sh) = (tw * COLUMNS, th * ROWS);
    let mut sheet = vec![0u8; (sw * sh * 3) as usize];
    for (k, (cam, layer)) in frames.iter().enumerate().take((COLUMNS * ROWS) as usize) {
        let (ox, oy) = ((k as u32 % COLUMNS) * tw, (k as u32 / COLUMNS) * th);
        for ty in 0..th {
            for tx in 0..tw {
                let mut acc = [0.0f32; 3];
                for sy in 0..THUMB_SCALE {
                    for sx in 0..THUMB_SCALE {
                        let (i, j) = (tx * THUMB_SCALE + sx, ty * THUMB_SCALE + sy);
                        let bg = background(
                            cam,
                            field,
                            ImagePoint::new(f64::from(i) + 0.5, f64::from(j) + 0.5),
                        );
                        let l = layer.rgba[(j * fw + i) as usize];
                        for c in 0..3 {
                            acc[c] += l[c] + (1.0 - l[3]) * bg[c];
                        }
                    }
                }
                let n = (THUMB_SCALE * THUMB_SCALE) as f32;
                let o = (((oy + ty) * sw + ox + tx) * 3) as usize;
                for c in 0..3 {
                    sheet[o + c] = ((acc[c] / n).clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
        }
    }
    let mut out = format!("P6\n{sw} {sh}\n255\n").into_bytes();
    out.extend_from_slice(&sheet);
    std::fs::write(path, out).map_err(|e| format!("contact sheet: {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn parses_testimage_arguments() {
        let a = parse_testimage(&s(&["--seed", "3", "--out", "x.png", "--size", "64x32"])).unwrap();
        assert_eq!((a.seed, a.size), (3, (64, 32)));
        assert_eq!(a.out, PathBuf::from("x.png"));
        assert!(parse_testimage(&s(&["--out", "x.png"])).is_err());
        assert!(parse_testimage(&s(&["--seed", "1"])).is_err());
        assert!(parse_testimage(&s(&["--seed", "1", "--out", "x", "--size", "64"])).is_err());
    }

    #[test]
    fn parses_eval_arguments() {
        let a = parse_eval(&s(&[
            "--sport",
            "s.toml",
            "--preset",
            "ncaa",
            "--param",
            "court_length=74ft",
            "--graphics",
            "g.toml",
            "--poses",
            "3",
            "--contact-sheet",
            "c.ppm",
        ]))
        .unwrap();
        assert_eq!(a.preset.as_deref(), Some("ncaa"));
        assert_eq!(a.params.len(), 1);
        assert_eq!(a.poses, 3);
        assert_eq!(a.contact_sheet, Some(PathBuf::from("c.ppm")));
        assert!(parse_eval(&s(&["--sport", "s.toml"])).is_err());
        assert!(parse_eval(&s(&["--sport", "s", "--graphics", "g", "--poses", "0"])).is_err());
    }

    /// Writes the test images the committed graphics files name, from their
    /// seeds, into a fresh directory (images are never committed, SPEC §9.5).
    fn image_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("notele-logo-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("test-1.png"),
            TestImage::generate(1, 256, 256).png(),
        )
        .unwrap();
        std::fs::write(
            dir.join("test-2.png"),
            TestImage::generate(2, 192, 192).png(),
        )
        .unwrap();
        dir
    }

    /// The committed graphics files load against the court file on each
    /// preset they name, and their images (regenerated from the seeds the
    /// files name) decode with the committed hashes.
    #[test]
    fn committed_graphics_files_load_with_their_images() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sport = root.join("data/sports/basketball.toml");
        let dir = image_dir("load");
        for (file, preset) in [
            ("bb-test.toml", "ncaa"),
            ("bb-test.toml", "nfhs"),
            ("bb-test.toml", "nba"),
            ("bb-ad-test.toml", "ncaa"),
            ("bb-ad-test.toml", "nfhs"),
            ("bb-ad-test.toml", "nba"),
            ("bb-first-use.toml", "ncaa"),
            ("bb-first-use.toml", "nfhs"),
            ("bb-first-use.toml", "nba"),
        ] {
            let g = root.join("data/graphics").join(file);
            let options = LoadOptions {
                preset: Some(preset.to_owned()),
                overrides: Vec::new(),
            };
            let l = load(&sport, &options, &g, Some(&dir))
                .unwrap_or_else(|e| panic!("{file} {preset}: {e}"));
            assert!(l.refusals.is_empty(), "{file} {preset}: {:?}", l.refusals);
            assert_eq!(l.images.len(), l.file.images().len(), "{file}");
            assert!(
                l.file.graphics().iter().any(|g| g.shape.image().is_some()),
                "{file}: no image-filled area"
            );
            // Every fill rectangle lies inside the extent.
            let e = l.sport.extent();
            for g in l.file.graphics() {
                if let Some(ai) = g.shape.image() {
                    assert!(ai.is_valid());
                    let corners = [
                        (ai.x_min_m, ai.y_min_m),
                        (ai.x_max_m, ai.y_min_m),
                        (ai.x_max_m, ai.y_max_m),
                        (ai.x_min_m, ai.y_max_m),
                    ];
                    for (x, y) in corners {
                        let f = local_to_field(&g.anchor, SurfacePoint::new(x, y)).unwrap();
                        assert!(
                            f.x >= e.x_min_m - 1e-9
                                && f.x <= e.x_max_m + 1e-9
                                && f.y >= e.y_min_m - 1e-9
                                && f.y <= e.y_max_m + 1e-9,
                            "{file} {preset}: fill corner ({}, {}) outside the extent",
                            f.x,
                            f.y
                        );
                    }
                }
            }
        }
        // The NFHS short court: the box yields to the arc and still loads.
        let g = root.join("data/graphics/bb-test.toml");
        let short = LoadOptions {
            preset: Some("nfhs".to_owned()),
            overrides: vec![("court_length".to_owned(), "74 ft".to_owned())],
        };
        let l = load(&sport, &short, &g, Some(&dir)).unwrap();
        let ai = l.file.graphics()[0].shape.image().copied().unwrap();
        assert!(
            ai.x_max_m - ai.x_min_m < 3.0,
            "box narrowed at 74 ft: {ai:?}"
        );
        // Without a preset the court file refuses, and so does eval logo's load.
        let Err(e) = load(&sport, &LoadOptions::default(), &g, Some(&dir)) else {
            panic!("loaded without a preset");
        };
        assert!(e.contains("preset"), "{e}");
        // Without the images: every one is a refusal, the load still succeeds.
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let options = LoadOptions {
            preset: Some("ncaa".to_owned()),
            overrides: Vec::new(),
        };
        let l = load(&sport, &options, &g, Some(&empty)).unwrap();
        assert_eq!(l.images.len(), 0);
        assert_eq!(l.refusals.len(), 2, "{:?}", l.refusals);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_hash_mismatch_is_a_refusal_not_an_error() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sport = root.join("data/sports/basketball.toml");
        let dir = image_dir("hash");
        // A different seed under the committed name: wrong hash.
        std::fs::write(
            dir.join("test-1.png"),
            TestImage::generate(9, 256, 256).png(),
        )
        .unwrap();
        let options = LoadOptions {
            preset: Some("ncaa".to_owned()),
            overrides: Vec::new(),
        };
        let l = load(
            &sport,
            &options,
            &root.join("data/graphics/bb-ad-test.toml"),
            Some(&dir),
        )
        .unwrap();
        assert_eq!(l.images.len(), 0);
        assert_eq!(l.refusals.len(), 1, "{:?}", l.refusals);
        assert!(l.refusals[0].contains("SHA-256"), "{}", l.refusals[0]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// T-LOGO fails when any named image is refused, even though the
    /// graphics whose images did load were drawn within the limit (review
    /// round 1, F1): the judgement is on the real `load` result of a
    /// graphics file whose one image carries the wrong hash.
    #[test]
    fn a_refused_image_fails_the_run() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sport = root.join("data/sports/basketball.toml");
        let dir = image_dir("fail");
        std::fs::write(
            dir.join("test-1.png"),
            TestImage::generate(9, 256, 256).png(),
        )
        .unwrap();
        let options = LoadOptions {
            preset: Some("ncaa".to_owned()),
            overrides: Vec::new(),
        };
        // bb-test.toml names two images; test-2 is right, test-1 is wrong.
        let l = load(
            &sport,
            &options,
            &root.join("data/graphics/bb-test.toml"),
            Some(&dir),
        )
        .unwrap();
        assert_eq!(
            (l.images.len(), l.refusals.len()),
            (1, 1),
            "{:?}",
            l.refusals
        );
        let healthy = RunCounts {
            max_px: 0.001,
            misses: 0,
            poses: 12,
            poses_wanted: 12,
            expected_out_of_view: None,
            pixels: 1_000_000,
            drawn: 12,
            skipped: 0,
            images_named: l.file.images().len(),
            images_loaded: l.file.images().len(),
            images_refused: 0,
            wrong_limit_m: l.sport.wrong_limit_m(),
        };
        let mut v = Vec::new();
        let metrics = healthy.judge(&mut v);
        assert!(v.is_empty(), "{v:?}");
        for name in ["images_loaded", "images_refused", "graphics_skipped"] {
            let m = metrics.iter().find(|m| m.name == name).unwrap();
            assert!(m.threshold.is_some(), "{name} must be judged, not reported");
        }
        // The same good drawing numbers with the refused image: two pass
        // lines fail, so eval logo exits non-zero.
        let half = RunCounts {
            images_loaded: l.images.len(),
            images_refused: l.refusals.len(),
            ..healthy
        };
        let mut v = Vec::new();
        half.judge(&mut v);
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(
            v.iter().any(|x| x.starts_with("images_loaded = 1e0")),
            "{v:?}"
        );
        assert!(
            v.iter().any(|x| x.starts_with("images_refused = 1e0")),
            "{v:?}"
        );
        // A graphic skipped on every pose fails too.
        let mut v = Vec::new();
        RunCounts {
            skipped: 1,
            ..healthy
        }
        .judge(&mut v);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].starts_with("graphics_skipped = 1e0"), "{v:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Review round 1, F2: `--suite`'s poses wanted come from the recipes
    /// (29 full, 5 CI), not from the poses found; a clip built to show the
    /// logo regions that falls out of view fails the run even when the
    /// remaining poses would satisfy a count taken from what was found.
    #[test]
    fn suite_poses_come_from_the_recipes_and_a_lost_view_fails() {
        use crate::synth::suite::{Set, Suite, clip_defs};
        for (set, want) in [(Set::Full, 29), (Set::Ci, 5)] {
            let defs = clip_defs(Suite::Court, set);
            let mut t = LogoViewTally {
                wanted: defs.iter().filter(|d| d.logo_in_view_expected()).count(),
                ..LogoViewTally::default()
            };
            assert_eq!(t.wanted, want);
            // A regression pushes all but one expected view out of frame.
            let mut kept = false;
            let mut poses = 0;
            for d in &defs {
                let expected = d.logo_in_view_expected();
                let in_view = expected && !kept;
                kept |= in_view;
                poses += usize::from(in_view);
                t.add(expected, in_view);
            }
            assert_eq!(t.expected_out_of_view, want - 1);
            let healthy = RunCounts {
                max_px: 0.001,
                misses: 0,
                poses: want,
                poses_wanted: t.wanted,
                expected_out_of_view: Some(0),
                pixels: 1_000_000,
                drawn: want,
                skipped: 0,
                images_named: 8,
                images_loaded: 8,
                images_refused: 0,
                wrong_limit_m: 0.05,
            };
            let mut v = Vec::new();
            let metrics = healthy.judge(&mut v);
            assert!(v.is_empty(), "{v:?}");
            let m = metrics
                .iter()
                .find(|m| m.name == "poses_expected_out_of_view")
                .unwrap();
            assert!(m.threshold.is_some(), "must be judged, not reported");
            let lost = RunCounts {
                poses,
                expected_out_of_view: Some(t.expected_out_of_view),
                ..healthy
            };
            let mut v = Vec::new();
            lost.judge(&mut v);
            assert!(v.iter().any(|x| x.starts_with("poses = 1e0")), "{v:?}");
            assert!(
                v.iter()
                    .any(|x| x.starts_with("poses_expected_out_of_view")),
                "{v:?}"
            );
        }
        // Without --suite the row is not there (single-file eval unchanged).
        let single = RunCounts {
            max_px: 0.001,
            misses: 0,
            poses: 12,
            poses_wanted: 12,
            expected_out_of_view: None,
            pixels: 1_000_000,
            drawn: 12,
            skipped: 0,
            images_named: 2,
            images_loaded: 2,
            images_refused: 0,
            wrong_limit_m: 0.05,
        };
        let mut v = Vec::new();
        let metrics = single.judge(&mut v);
        assert!(v.is_empty());
        assert!(
            !metrics
                .iter()
                .any(|m| m.name == "poses_expected_out_of_view")
        );
    }

    /// Card MB-01: T-LOGO (and T-CONFCAL's floor maps) refuse a graphics
    /// file with a graphic on a surface plane, naming it; a ground file
    /// passes.
    #[test]
    fn plane_graphics_are_refused_by_the_ground_measurements() {
        let sport_text = r#"
format = "notele-sport"
schema_version = 2
id = "face-test"
name = "Face test"
[[source]]
id = "invented"
edition = "invented"
[units]
m = 1.0
[constants]
half = { value = "10 m", basis = "choice", note = "test" }
[frame]
extent = { x_min = "-half", x_max = "half", y_min = "-half", y_max = "half" }
[[plane]]
id = "face"
base_a = { x = "-8 m", y = "-3 m" }
base_b = { x = "-8 m", y = "3 m" }
base_z = "0 m"
tilt = "pi / 2"
v_min = "0 m"
v_max = "2 m"
"#;
        let sport = SportDefinition::from_toml_str("face.toml", sport_text).unwrap();
        let graphics = |surface: &str| {
            format!(
                r#"
format = "notele-graphics"
schema_version = 2
sport = "face-test"
[[graphic]]
id = 7
name = "box"
plane = "under_foreground"
visible = true
take_fade_frames = 1
{surface}
shape = "area"
vertices = [{{ x = "1 m", y = "0.5 m" }}, {{ x = "2 m", y = "0.5 m" }}, {{ x = "2 m", y = "1 m" }}]
colour = [1, 1, 1]
opacity = 1
texture_through = 0
edge_px = 1
"#
            )
        };
        let path = Path::new("g.toml");
        let on_face =
            GraphicsFile::from_toml_str("g.toml", &graphics("surface = \"face\""), &sport).unwrap();
        let e = ground_graphics_only(&on_face, path, "eval logo (T-LOGO)").unwrap_err();
        assert!(e.contains("graphic 7 'box' is on plane 'face'"), "{e}");
        let ground = GraphicsFile::from_toml_str("g.toml", &graphics(""), &sport).unwrap();
        assert!(ground_graphics_only(&ground, path, "eval logo (T-LOGO)").is_ok());
    }
}
