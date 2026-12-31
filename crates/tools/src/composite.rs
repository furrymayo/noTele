//! `notele-tools composite`: the offline, file-to-file compositor (card
//! M2-05; docs/SPEC.md §11.2, §11.3; docs/ACCEPTANCE.md T-PASS).
//!
//! For every frame of a synthetic clip: the truth camera, the GPU keyer's
//! matte, the graphics drawn and the 96 x 72 tile layer built on the GPU
//! (`notele-render::compositor`), then the layer mixed into the frame in
//! **both** memory layouts, `Planar16` and `V210`. The layout named by
//! `--layout` goes to the output `.mov` (v210 in QuickTime, written
//! natively like the generator's clips); the other is mixed too and must
//! give the same samples (the T-PASS V210 tile-edge case).
//!
//! Checks, every frame: T-PASS on both layouts against the layer that was
//! mixed (nothing changed under zero alpha or outside the stored tiles,
//! every output code legal), the two layouts' samples equal, the v210
//! padding bits untouched, the decoded frame's hash against `truth.jsonl`.
//! Every `--reference-every` frames (and on the first): the layer built
//! again on the CPU (`build_reference`) from the same drawn layer, matte and
//! frame; the GPU layer must store the same tiles, agree on alpha within
//! 1/65535 and on every mixed sample within 1 code.
//!
//! The graphics: a line across the field through the picture centre (a
//! first-down-line stand-in: `--colour`, `--width-m`, `--opacity`,
//! `--texture-through`), under the foreground, and with `--markings` the
//! clip's own stripe markings re-drawn in white at 60 %. Real court footage
//! comes with M2-07/M2-15; this tool proves the arithmetic on SYN-P1.

use crate::matte::clip::SynthClip;
use crate::matte::footprint;
use crate::matte::sheet::{self, Tile};
use crate::matte::{GpuKeyer, default_preset_path, load_preset};
use crate::report::context::{Context, ProcessEnv};
use crate::report::{Dataset, EvidenceClass, Metric, Op};
use crate::synth::colour::Planar;
use crate::synth::hash;
use crate::synth::mov::MovWriter;
use notele_core::gate::GateThresholds;
use notele_core::geometry::SurfacePoint;
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};
use notele_core::time::FrameId;
use notele_core::venue::DEFAULT_VERIFY_CONTRAST_CODES;
use notele_matte::frame::{FrameView, PlanarFrame, V210Frame, pack_v210};
use notele_render::GpuContext;
use notele_render::compositor::{
    LayerBuilder, LayerInputs, TileLayer, build_reference, mix_planar16, mix_reference, mix_v210,
    pass_check,
};
use notele_render::draw::{DrawItem, FieldGraphicsRenderer};
use notele_render::gate::{FixedGraphicGate, GateFrame, item_gain};
use notele_render::keyer::Frame;
use notele_render::stillness::{MatteView, StillnessCheck, choose_patches};
use notele_render::verifier::{calibration_verifiable, sample_groups};
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::PathBuf;

pub const TEST_ID: &str = "T-PASS";
/// Rows of the contact sheet.
pub const SHEET_FRAMES: usize = 6;
/// Anti-aliased edge width of the drawn graphics, px.
pub const EDGE_PX: f32 = 1.5;

pub const USAGE: &str = "\
composite <synth clip dir> --out <file.mov> [--layout v210|planar16] [--frames <n>]
          [--preset <keyer preset>] [--no-matte] [--gain <0..1>] [--fixed-gate <e95 in>]
          [--colour <r,g,b>] [--opacity <0..1>] [--texture-through <0..1>] [--width-m <m>]
          [--markings] [--reference-every <n>] [--contact-sheet <file.ppm>] [--threads <n>]";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Layout {
    Planar16,
    V210,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Args {
    pub clip: PathBuf,
    pub out: PathBuf,
    pub layout: Layout,
    pub frames: Option<u32>,
    pub preset: Option<PathBuf>,
    pub matte: bool,
    pub gain: f32,
    /// `--fixed-gate <e95 in>`: draw with frame 0's camera as a fixed pose and
    /// take the layer gain from the fixed-pose gate (SPEC §7.6, §8.4; M3-07)
    /// with this graphic e95, inches.
    pub fixed_gate_e95_in: Option<f64>,
    pub colour: Rgb709,
    pub opacity: f32,
    pub texture_through: f32,
    pub width_m: f64,
    pub markings: bool,
    pub reference_every: u32,
    pub contact_sheet: Option<PathBuf>,
    pub threads: usize,
}

fn unit(name: &str, v: &str) -> Result<f32, String> {
    v.parse::<f32>()
        .ok()
        .filter(|x| (0.0..=1.0).contains(x))
        .ok_or_else(|| format!("composite: {name}: '{v}' must be a number in 0..=1"))
}

pub fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        clip: PathBuf::new(),
        out: PathBuf::new(),
        layout: Layout::V210,
        frames: None,
        preset: None,
        matte: true,
        gain: 1.0,
        fixed_gate_e95_in: None,
        colour: Rgb709 {
            r: 1.0,
            g: 0.85,
            b: 0.0,
        },
        opacity: 1.0,
        texture_through: 0.5,
        width_m: 0.3,
        markings: false,
        reference_every: 15,
        contact_sheet: None,
        threads: 0,
    };
    let mut clip = None;
    let mut out = None;
    let mut it = args.iter();
    while let Some(s) = it.next() {
        let mut value = || {
            it.next()
                .ok_or_else(|| format!("composite: {s} needs a value\n{USAGE}"))
        };
        match s.as_str() {
            "--out" => out = Some(PathBuf::from(value()?)),
            "--layout" => {
                a.layout = match value()?.as_str() {
                    "v210" => Layout::V210,
                    "planar16" => Layout::Planar16,
                    other => {
                        return Err(format!(
                            "composite: --layout: '{other}' is not v210 or planar16"
                        ));
                    }
                }
            }
            "--frames" => {
                let v = value()?;
                a.frames = Some(
                    v.parse::<u32>()
                        .ok()
                        .filter(|n| *n > 0)
                        .ok_or_else(|| format!("composite: --frames: '{v}' must be >= 1"))?,
                );
            }
            "--preset" => a.preset = Some(PathBuf::from(value()?)),
            "--no-matte" => a.matte = false,
            "--gain" => a.gain = unit("--gain", value()?)?,
            "--fixed-gate" => {
                let v = value()?;
                a.fixed_gate_e95_in = Some(
                    v.parse::<f64>()
                        .ok()
                        .filter(|x| x.is_finite() && *x >= 0.0)
                        .ok_or_else(|| {
                            format!("composite: --fixed-gate: '{v}' must be an e95 in inches")
                        })?,
                );
            }
            "--opacity" => a.opacity = unit("--opacity", value()?)?,
            "--texture-through" => a.texture_through = unit("--texture-through", value()?)?,
            "--colour" => {
                let v = value()?;
                let parts: Vec<f32> = v
                    .split(',')
                    .map(|p| unit("--colour", p.trim()))
                    .collect::<Result<_, _>>()?;
                let [r, g, b] = parts[..] else {
                    return Err(format!("composite: --colour: '{v}' must be r,g,b in 0..=1"));
                };
                a.colour = Rgb709 { r, g, b };
            }
            "--width-m" => {
                let v = value()?;
                a.width_m = v
                    .parse::<f64>()
                    .ok()
                    .filter(|w| *w > 0.0 && w.is_finite())
                    .ok_or_else(|| format!("composite: --width-m: '{v}' must be > 0"))?;
            }
            "--markings" => a.markings = true,
            "--reference-every" => {
                let v = value()?;
                a.reference_every =
                    v.parse::<u32>().ok().filter(|n| *n > 0).ok_or_else(|| {
                        format!("composite: --reference-every: '{v}' must be >= 1")
                    })?;
            }
            "--contact-sheet" => a.contact_sheet = Some(PathBuf::from(value()?)),
            "--threads" => {
                let v = value()?;
                a.threads = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(|| format!("composite: --threads: '{v}' must be >= 1"))?;
            }
            p if !p.starts_with("--") && clip.is_none() => clip = Some(PathBuf::from(p)),
            other => return Err(format!("composite: unexpected argument '{other}'\n{USAGE}")),
        }
    }
    a.clip = clip.ok_or_else(|| format!("composite: name the clip\n{USAGE}"))?;
    a.out = out.ok_or_else(|| format!("composite: --out is required\n{USAGE}"))?;
    Ok(a)
}

/// The clip's stripe markings as white graphics under the foreground.
pub fn marking_graphics(clip: &Value, first_id: u32) -> Vec<Graphic> {
    let Some(ms) = clip["field"]["markings"].as_array() else {
        return Vec::new();
    };
    let pt = |v: &Value| Some(SurfacePoint::new(v["x_m"].as_f64()?, v["y_m"].as_f64()?));
    ms.iter()
        .filter_map(|m| {
            let g = &m["geometry"];
            if g["shape"] != "stripe" {
                return None;
            }
            Some((pt(&g["a"])?, pt(&g["b"])?, g["width_m"].as_f64()?))
        })
        .enumerate()
        .map(|(k, (a, b, width_m))| Graphic {
            wrong_limit_m: None,
            id: GraphicId(first_id + k as u32),
            anchor: Anchor::Field {
                surface: notele_core::field::SurfaceRef::Ground,
                origin: SurfacePoint::new(0.0, 0.0),
                heading_rad: 0.0,
            },
            plane: Plane::UnderForeground,
            shape: Shape::Stripe { a, b, width_m },
            style: Style {
                colour: Rgb709 {
                    r: 1.0,
                    g: 1.0,
                    b: 1.0,
                },
                opacity: 0.6,
                texture_through: 0.0,
                edge_px: EDGE_PX,
            },
            taken: true,
            take_fade_frames: 0,
        })
        .collect()
}

/// The line across the field at `x_m`, from one side of the extent to the
/// other.
pub fn line_graphic(a: &Args, x_m: f64, y_min_m: f64, y_max_m: f64) -> Graphic {
    Graphic {
        wrong_limit_m: None,
        id: GraphicId(1),
        anchor: Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(0.0, 0.0),
            heading_rad: 0.0,
        },
        plane: Plane::UnderForeground,
        shape: Shape::Stripe {
            a: SurfacePoint::new(x_m, y_min_m),
            b: SurfacePoint::new(x_m, y_max_m),
            width_m: a.width_m,
        },
        style: Style {
            colour: a.colour,
            opacity: a.opacity,
            texture_through: a.texture_through,
            edge_px: EDGE_PX,
        },
        taken: true,
        take_fade_frames: 0,
    }
}

fn planar_view(p: &Planar) -> FrameView<'_> {
    FrameView::Planar16(PlanarFrame {
        width: p.width,
        height: p.height,
        y: &p.y,
        cb: &p.cb,
        cr: &p.cr,
    })
}

fn v210_view(bytes: &[u8], w: u32, h: u32) -> FrameView<'_> {
    FrameView::V210(V210Frame {
        width: w,
        height: h,
        bytes,
    })
}

/// Planes decoded from a v210 buffer through the frame view.
fn planes_of_v210(bytes: &[u8], w: u32, h: u32) -> Planar {
    let v = v210_view(bytes, w, h);
    let (wu, hu) = (w as usize, h as usize);
    let mut p = Planar {
        width: w,
        height: h,
        y: vec![0; wu * hu],
        cb: vec![0; wu / 2 * hu],
        cr: vec![0; wu / 2 * hu],
    };
    for y in 0..hu {
        for x in 0..wu {
            p.y[y * wu + x] = v.luma(x, y);
        }
        for k in 0..wu / 2 {
            let (cb, cr) = v.chroma(k, y);
            p.cb[y * (wu / 2) + k] = cb;
            p.cr[y * (wu / 2) + k] = cr;
        }
    }
    p
}

/// The per-frame tallies the report is made of.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tally {
    pub frames: u64,
    pub samples: u64,
    pub changed: u64,
    /// T-PASS violations, both layouts.
    pub changed_under_zero: u64,
    pub changed_outside_tiles: u64,
    pub illegal: u64,
    /// Samples where the V210 mix differs from the Planar16 mix.
    pub layout_mismatches: u64,
    /// v210 words whose padding bits changed.
    pub padding_changed: u64,
    pub hash_mismatches: u64,
    pub truth_problems: u64,
    /// Frames on which the line was not drawn (out of view).
    pub items_not_drawn: u64,
    /// Marking graphics out of view, summed over frames (information).
    pub markings_out_of_view: u64,
    /// Reference frames and their worst disagreements.
    pub reference_frames: u64,
    pub reference_tile_mismatches: u64,
    pub reference_alpha_max_diff: u64,
    pub reference_mix_max_diff: u64,
    pub reference_mix_samples_off: u64,
    pub tiles: Vec<usize>,
    pub layer_bytes: Vec<usize>,
    pub gpu_ms: Vec<f64>,
    pub readback_ms: Vec<f64>,
    pub tiles_ms: Vec<f64>,
    pub keyer_ms: Vec<f64>,
    pub mix_ms: Vec<f64>,
}

fn mean_max(v: &[f64]) -> (f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0);
    }
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    (mean, v.iter().copied().fold(0.0, f64::max))
}

fn mean_max_usize(v: &[usize]) -> (f64, f64) {
    let f: Vec<f64> = v.iter().map(|x| *x as f64).collect();
    mean_max(&f)
}

/// The CPU reference of one frame against the GPU layer: tiles, alpha and
/// the mixed samples.
fn check_reference(
    t: &mut Tally,
    gpu_layer: &TileLayer,
    cpu_layer: &TileLayer,
    input: &Planar,
    mixed_planar: &Planar,
) {
    t.reference_frames += 1;
    let mismatched_tiles = gpu_layer
        .slots()
        .iter()
        .zip(cpu_layer.slots())
        .filter(|(g, c)| (**g == u32::MAX) != (**c == u32::MAX))
        .count() as u64;
    t.reference_tile_mismatches += mismatched_tiles;
    let grid = gpu_layer.grid();
    let mut max_alpha = 0u64;
    for row in 0..grid.rows {
        for col in 0..grid.cols {
            match (gpu_layer.tile(col, row), cpu_layer.tile(col, row)) {
                (Some(g), Some(c)) => {
                    for y in 0..notele_render::compositor::TILE_H {
                        for x in 0..notele_render::compositor::TILE_W {
                            let d = i64::from(g.alpha(x, y)) - i64::from(c.alpha(x, y));
                            max_alpha = max_alpha.max(d.unsigned_abs());
                        }
                    }
                }
                (None, None) => {}
                _ => max_alpha = max_alpha.max(65535),
            }
        }
    }
    t.reference_alpha_max_diff = t.reference_alpha_max_diff.max(max_alpha);
    let mut r = input.clone();
    if mix_reference(cpu_layer, r.width, r.height, &mut r.y, &mut r.cb, &mut r.cr).is_err() {
        t.reference_tile_mismatches += 1;
        return;
    }
    let mut max_diff = 0u64;
    let mut off = 0u64;
    for (a, b) in [
        (&r.y, &mixed_planar.y),
        (&r.cb, &mixed_planar.cb),
        (&r.cr, &mixed_planar.cr),
    ] {
        for (x, y) in a.iter().zip(b.iter()) {
            let d = (i64::from(*x) - i64::from(*y)).unsigned_abs();
            if d != 0 {
                off += 1;
            }
            max_diff = max_diff.max(d);
        }
    }
    t.reference_mix_max_diff = t.reference_mix_max_diff.max(max_diff);
    t.reference_mix_samples_off += off;
}

/// The layer's alpha as a picture for the sheet.
fn alpha_tile(layer: &TileLayer) -> Tile {
    let r = layer.raster();
    let (w, h) = (r.width as usize, r.height as usize);
    let mut a = vec![0u16; w * h];
    for y in 0..h {
        for x in 0..w {
            a[y * w + x] = layer.alpha_at(x as u32, y as u32) as u16;
        }
    }
    sheet::matte_tile(&a, w, h)
}

fn sheet_frames(frames: u32, count: usize) -> Vec<u32> {
    (0..count)
        .map(|k| {
            (((k as f64 + 0.5) * f64::from(frames) / count as f64).floor() as u32)
                .min(frames.saturating_sub(1))
        })
        .collect()
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let ctx = Context::from_env(&ProcessEnv)?;
    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let adapter = gpu.describe();
    println!("composite: adapter {adapter}");
    let mut violations = Vec::new();
    if ctx.class == EvidenceClass::Ci && !gpu.is_software() {
        violations.push(format!(
            "CI evidence needs the software rasterizer, got {adapter}"
        ));
    }
    let mut clip = SynthClip::open(&a.clip)?;
    let (w, h) = (clip.width(), clip.height());
    let raster = notele_core::geometry::ImageSize {
        width: w,
        height: h,
    };
    let frames = a.frames.map_or(clip.frames, |n| n.min(clip.frames));
    let clip_id = a
        .clip
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let clip_json = std::fs::read(a.clip.join("clip.json")).map_err(|e| e.to_string())?;
    let dataset = Dataset {
        id: clip_id.clone(),
        checksum: format!("fnv1a64:{:016x}", hash::fnv1a64(&clip_json)),
    };
    let preset_path = match &a.preset {
        Some(p) => p.clone(),
        None => default_preset_path()?,
    };
    let preset = load_preset(&preset_path)?;
    println!(
        "composite: {} ({frames} of {} frames, {w}x{h}); preset {} (revision {}); layout {:?} to {}",
        clip.dir.display(),
        clip.frames,
        preset_path.display(),
        preset.revision,
        a.layout,
        a.out.display()
    );
    let renderer = FieldGraphicsRenderer::new(&gpu, raster).map_err(|e| e.to_string())?;
    let builder = LayerBuilder::new(&gpu, raster).map_err(|e| e.to_string())?;
    let mut keyer = GpuKeyer::new(gpu, preset);
    let markings = if a.markings {
        marking_graphics(&clip.clip, 2)
    } else {
        Vec::new()
    };
    let mut writer =
        MovWriter::create(&a.out, w, h).map_err(|e| format!("{}: {e}", a.out.display()))?;
    let sheet_at = if a.contact_sheet.is_some() {
        sheet_frames(frames, SHEET_FRAMES)
    } else {
        Vec::new()
    };
    let mut rows: Vec<Vec<Tile>> = Vec::new();
    let mut t = Tally::default();
    let t0 = std::time::Instant::now();
    // The fixed-pose path (M3-07): the field model for the verifier, and the
    // calibrated pose with its gate once frame 0 is keyed.
    let fixed_field = match a.fixed_gate_e95_in {
        Some(_) => {
            let job = crate::eval::clip_job(&a.clip, false)?;
            Some((job.field, job.wrong_limit_m))
        }
        None => None,
    };
    let mut fixed: Option<(notele_core::camera::CameraModel, FixedGraphicGate)> = None;
    let mut gate_gains: Vec<f32> = Vec::new();
    let mut fixed_x: Option<f64> = None;

    for n in 0..frames {
        let line = match clip.truth(n) {
            Ok(l) => l,
            Err(e) => {
                eprintln!("composite: frame {n}: {e}");
                t.truth_problems += 1;
                continue;
            }
        };
        let (input, hash_ok) = clip.read_frame(n, &line)?;
        if !hash_ok {
            eprintln!(
                "composite: frame {n}: hash mismatch (decoded frame differs from truth.jsonl)"
            );
            t.hash_mismatches += 1;
        }
        let Some(cam) = clip.camera(&line) else {
            eprintln!("composite: frame {n}: truth line has no usable camera");
            t.truth_problems += 1;
            continue;
        };
        let fp = footprint::footprint(&cam, &clip.surface, &clip.extent, a.threads);
        let x_m = sheet::stripe_position(&fp).unwrap_or(0.0);
        let x_m = if a.fixed_gate_e95_in.is_some() {
            *fixed_x.get_or_insert(x_m)
        } else {
            x_m
        };
        let line_g = line_graphic(&a, x_m, clip.extent.y_min_m, clip.extent.y_max_m);
        let items: Vec<DrawItem<'_>> = std::iter::once(&line_g)
            .chain(markings.iter())
            .map(|graphic| DrawItem { graphic, gain: 1.0 })
            .collect();

        // The frame on the GPU in the layout under test; the keyer's matte.
        let input_v210 = pack_v210(&PlanarFrame {
            width: w,
            height: h,
            y: &input.y,
            cb: &input.cb,
            cr: &input.cr,
        });
        let view = match a.layout {
            Layout::Planar16 => planar_view(&input),
            Layout::V210 => v210_view(&input_v210, w, h),
        };
        let frame = Frame::upload(&keyer.gpu, &view, Some(&fp.mask)).map_err(|e| e.to_string())?;
        let (matte, _stats, _counts, keyer_ms) = keyer.key_frame(&frame, u64::from(n))?;
        if keyer_ms.is_finite() {
            t.keyer_ms.push(keyer_ms);
        }
        let gpu = &keyer.gpu;
        // Fixed pose: frame 0 is the calibration (its camera, reference
        // crops and verifiable markings, on the keyer's matte); every frame
        // is drawn with that pose and its gain is the gate's.
        let mut gain = a.gain;
        let cam = match (&fixed_field, a.fixed_gate_e95_in) {
            (Some((field, limit_m)), Some(e95_in)) => {
                let key = matte.read_back(gpu).map_err(|e| e.to_string())?;
                let mv = MatteView {
                    data: &key,
                    width: w,
                    height: h,
                };
                if fixed.is_none() {
                    let check = StillnessCheck::new(choose_patches(
                        &input.y,
                        w,
                        h,
                        &|u, v| mv.paintable(u, v),
                        64,
                        32,
                    ));
                    let groups = calibration_verifiable(
                        sample_groups(field, &cam, &BTreeSet::new()),
                        &input.y,
                        w,
                        h,
                        &mv,
                        DEFAULT_VERIFY_CONTRAST_CODES,
                    );
                    let gate = FixedGraphicGate::new(
                        GateThresholds::for_limit(*limit_m),
                        check,
                        groups,
                        DEFAULT_VERIFY_CONTRAST_CODES,
                        e95_in * 0.0254,
                        1,
                    );
                    fixed = Some((cam.clone(), gate));
                }
                let Some((cam0, gate)) = fixed.as_mut() else {
                    return Err("fixed gate missing".into());
                };
                let step = gate.step(&GateFrame {
                    frame: FrameId(u64::from(n)),
                    luma: &input.y,
                    width: w,
                    height: h,
                    matte: mv,
                    emergency: false,
                    input_lost: false,
                });
                gain = item_gain(&step.output, f64::from(a.gain));
                gate_gains.push(gain);
                cam0.clone()
            }
            _ => cam,
        };
        let (layer, rb, item_stats) = builder
            .build(
                gpu,
                &renderer,
                &cam,
                &clip.surface,
                &items,
                &frame,
                a.matte.then_some(&matte),
                gain,
            )
            .map_err(|e| format!("frame {n}: {e}"))?;
        t.items_not_drawn += u64::from(item_stats.first().is_none_or(|s| !s.drawn));
        t.markings_out_of_view += item_stats.iter().skip(1).filter(|s| !s.drawn).count() as u64;
        t.tiles.push(layer.active_tiles());
        t.layer_bytes.push(rb.bytes);
        t.gpu_ms.push(rb.gpu_ms);
        t.readback_ms.push(rb.readback_ms());
        t.tiles_ms.push(rb.tiles_ms);

        // Both mixes.
        let tm = std::time::Instant::now();
        let mut mixed = input.clone();
        mix_planar16(&layer, w, h, &mut mixed.y, &mut mixed.cb, &mut mixed.cr)
            .map_err(|e| format!("frame {n}: {e}"))?;
        let mut mixed_v210 = input_v210.clone();
        mix_v210(&layer, w, h, &mut mixed_v210).map_err(|e| format!("frame {n}: {e}"))?;
        t.mix_ms.push(tm.elapsed().as_secs_f64() * 1e3);
        let pc_p = pass_check(&layer, &planar_view(&input), &planar_view(&mixed));
        let pc_v = pass_check(
            &layer,
            &v210_view(&input_v210, w, h),
            &v210_view(&mixed_v210, w, h),
        );
        for pc in [&pc_p, &pc_v] {
            t.changed_under_zero += pc.luma_changed_under_zero + pc.chroma_changed_under_zero;
            t.changed_outside_tiles += pc.changed_outside_tiles;
            t.illegal += pc.illegal;
        }
        t.samples += pc_p.samples;
        t.changed += pc_p.changed;
        let v_as_planes = planes_of_v210(&mixed_v210, w, h);
        let mism = [
            (&v_as_planes.y, &mixed.y),
            (&v_as_planes.cb, &mixed.cb),
            (&v_as_planes.cr, &mixed.cr),
        ]
        .iter()
        .map(|(x, y)| x.iter().zip(y.iter()).filter(|(p, q)| p != q).count() as u64)
        .sum::<u64>();
        t.layout_mismatches += mism;
        t.padding_changed += input_v210
            .as_chunks::<4>()
            .0
            .iter()
            .zip(mixed_v210.as_chunks::<4>().0)
            .filter(|(i, o)| i[3] & 0xc0 != o[3] & 0xc0)
            .count() as u64;
        t.frames += 1;

        if n == 0 || n % a.reference_every == 0 {
            let (drawn, _) = renderer
                .draw(gpu, &cam, &clip.surface, &items)
                .map_err(|e| format!("frame {n}: {e}"))?;
            let matte_cpu = if a.matte {
                Some(matte.read_back(gpu).map_err(|e| e.to_string())?)
            } else {
                None
            };
            let cpu_layer = build_reference(&LayerInputs {
                layer: &drawn,
                matte: matte_cpu.as_deref(),
                frame: &planar_view(&input),
                gain,
            })
            .map_err(|e| format!("frame {n}: {e}"))?;
            check_reference(&mut t, &layer, &cpu_layer, &input, &mixed);
        }

        let out_v210 = match a.layout {
            Layout::V210 => &mixed_v210,
            Layout::Planar16 => &pack_v210(&PlanarFrame {
                width: w,
                height: h,
                y: &mixed.y,
                cb: &mixed.cb,
                cr: &mixed.cr,
            }),
        };
        writer
            .write_frame(out_v210)
            .map_err(|e| format!("{}: frame {n}: {e}", a.out.display()))?;
        if sheet_at.contains(&n) {
            rows.push(vec![
                sheet::picture_tile(&input),
                sheet::picture_tile(&mixed),
                alpha_tile(&layer),
            ]);
        }
        if n % 30 == 0 || n + 1 == frames {
            println!(
                "composite: frame {n}: {} tiles ({} bytes), gpu {:.2} ms, readback {:.2} ms (tiles {:.2}), keyer {:.2} ms, both mixes {:.1} ms; changed {} of {}; pass {}/{}; layouts agree {}",
                layer.active_tiles(),
                rb.bytes,
                rb.gpu_ms,
                rb.readback_ms(),
                rb.tiles_ms,
                keyer_ms,
                t.mix_ms.last().copied().unwrap_or(0.0),
                pc_p.changed,
                pc_p.samples,
                pc_p.pass(),
                pc_v.pass(),
                mism == 0
            );
        }
    }
    if let Some(e95_in) = a.fixed_gate_e95_in {
        let on = gate_gains.iter().filter(|g| **g >= 1.0).count();
        let off = gate_gains.iter().filter(|g| **g <= 0.0).count();
        println!(
            "composite: fixed-pose gate (graphic e95 {e95_in} in; frame 0 is the calibration; matte: the keyer's): frames {}, gain 1 on {on}, 0 on {off}, between on {}; first frame off after on: {:?}",
            gate_gains.len(),
            gate_gains.len() - on - off,
            gate_gains
                .iter()
                .enumerate()
                .skip_while(|(_, g)| **g < 1.0)
                .find(|(_, g)| **g <= 0.0)
                .map(|(i, _)| i)
        );
    }
    let bytes = writer
        .finish()
        .map_err(|e| format!("{}: {e}", a.out.display()))?;
    let elapsed = t0.elapsed().as_secs_f64();
    if let Some(p) = &a.contact_sheet {
        sheet::write_ppm(p, &rows, 3).map_err(|e| format!("{}: {e}", p.display()))?;
        println!(
            "composite: contact sheet {} ({} rows: input | composited | layer alpha)",
            p.display(),
            rows.len()
        );
    }

    let judged = [
        ("frames", t.frames as f64, "count", Op::Ge, 1.0),
        ("changed_samples", t.changed as f64, "count", Op::Ge, 1.0),
        (
            "changed_under_zero_alpha",
            t.changed_under_zero as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "changed_outside_tiles",
            t.changed_outside_tiles as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        ("illegal_codes", t.illegal as f64, "count", Op::Eq, 0.0),
        (
            "v210_vs_planar16_mismatches",
            t.layout_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "v210_padding_changed",
            t.padding_changed as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "reference_frames",
            t.reference_frames as f64,
            "count",
            Op::Ge,
            1.0,
        ),
        (
            "reference_tile_mismatches",
            t.reference_tile_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "reference_alpha_max_diff",
            t.reference_alpha_max_diff as f64,
            "lsb",
            Op::Le,
            1.0,
        ),
        (
            "reference_mix_max_diff",
            t.reference_mix_max_diff as f64,
            "code",
            Op::Le,
            1.0,
        ),
        (
            "hash_mismatches",
            t.hash_mismatches as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "truth_problems",
            t.truth_problems as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        (
            "line_not_drawn",
            t.items_not_drawn as f64,
            "count",
            Op::Eq,
            0.0,
        ),
    ];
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
    let (tiles_mean, tiles_max) = mean_max_usize(&t.tiles);
    let (bytes_mean, bytes_max) = mean_max_usize(&t.layer_bytes);
    let (gpu_mean, gpu_max) = mean_max(&t.gpu_ms);
    let (rb_mean, rb_max) = mean_max(&t.readback_ms);
    let (tl_mean, tl_max) = mean_max(&t.tiles_ms);
    let (k_mean, k_max) = mean_max(&t.keyer_ms);
    let (mix_mean, mix_max) = mean_max(&t.mix_ms);
    let info: [(&str, f64, &str); 18] = [
        ("samples", t.samples as f64, "count"),
        (
            "markings_out_of_view",
            t.markings_out_of_view as f64,
            "count",
        ),
        (
            "reference_mix_samples_off_by_one",
            t.reference_mix_samples_off as f64,
            "count",
        ),
        ("tiles_mean", tiles_mean, "count"),
        ("tiles_max", tiles_max, "count"),
        ("layer_bytes_mean", bytes_mean, "bytes"),
        ("layer_bytes_max", bytes_max, "bytes"),
        ("gpu_ms_mean_not_a_timing_result", gpu_mean, "ms"),
        ("gpu_ms_max_not_a_timing_result", gpu_max, "ms"),
        ("layer_readback_ms_mean_not_a_timing_result", rb_mean, "ms"),
        ("layer_readback_ms_max_not_a_timing_result", rb_max, "ms"),
        (
            "layer_tiles_readback_ms_mean_not_a_timing_result",
            tl_mean,
            "ms",
        ),
        (
            "layer_tiles_readback_ms_max_not_a_timing_result",
            tl_max,
            "ms",
        ),
        ("keyer_ms_mean_not_a_timing_result", k_mean, "ms"),
        ("keyer_ms_max_not_a_timing_result", k_max, "ms"),
        (
            "cpu_mix_both_layouts_ms_mean_not_a_timing_result",
            mix_mean,
            "ms",
        ),
        (
            "cpu_mix_both_layouts_ms_max_not_a_timing_result",
            mix_max,
            "ms",
        ),
        ("output_bytes", bytes as f64, "bytes"),
    ];
    for (name, value, unit) in info {
        metrics.push(Metric::info(name, value, unit));
    }
    let mut notes = vec![
        format!("adapter: {adapter}"),
        format!(
            "layout {:?} written; both layouts mixed and compared every frame; matte {}; gain {}; line colour ({}, {}, {}) opacity {} texture-through {} width {} m; markings {}",
            a.layout,
            if a.matte { "keyer" } else { "none" },
            a.gain,
            a.colour.r,
            a.colour.g,
            a.colour.b,
            a.opacity,
            a.texture_through,
            a.width_m,
            a.markings
        ),
        format!(
            "reference every {} frames: GPU layer vs the f64 CPU build of the same drawn layer, matte and frame; tiles must match, alpha within 1/65535, mixed samples within 1 code",
            a.reference_every
        ),
        "timings are wall times of the GPU submission and the two readback steps on this host: a cost, not a timing result".into(),
    ];
    if ctx.git.dirty {
        notes.push("working tree differs from the commit".into());
    }
    for v in &violations {
        eprintln!("{TEST_ID}: {v}");
    }
    println!(
        "{TEST_ID}: {clip_id}: {} frames, {} samples, {} changed; under zero alpha {}, outside tiles {}, illegal {}, v210 vs planar16 {}, padding {}; reference on {} frames: tile mismatches {}, alpha max diff {}, mix max diff {} code ({} samples off by one); tiles {:.1} mean {} max, layer readback {:.2} ms mean {:.2} max (tiles step {:.2} / {:.2}); {elapsed:.1} s",
        t.frames,
        t.samples,
        t.changed,
        t.changed_under_zero,
        t.changed_outside_tiles,
        t.illegal,
        t.layout_mismatches,
        t.padding_changed,
        t.reference_frames,
        t.reference_tile_mismatches,
        t.reference_alpha_max_diff,
        t.reference_mix_max_diff,
        t.reference_mix_samples_off,
        tiles_mean,
        tiles_max,
        rb_mean,
        rb_max,
        tl_mean,
        tl_max
    );
    let report = ctx.report(TEST_ID, Some(dataset), metrics, notes)?;
    let ok = ctx.finish(&report)?;
    Ok(ok && violations.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| (*x).to_owned()).collect()
    }

    #[test]
    fn parses_arguments() {
        let a = parse(&s(&[
            "clip",
            "--out",
            "o.mov",
            "--layout",
            "planar16",
            "--frames",
            "3",
            "--colour",
            "0.1,0.2,0.3",
            "--texture-through",
            "0.25",
            "--markings",
            "--reference-every",
            "4",
        ]))
        .unwrap();
        assert_eq!(a.layout, Layout::Planar16);
        assert_eq!(a.frames, Some(3));
        assert_eq!(a.colour.g, 0.2);
        assert_eq!(a.texture_through, 0.25);
        assert!(a.markings);
        assert_eq!(a.reference_every, 4);
        assert!(parse(&s(&["clip"])).is_err());
        assert!(parse(&s(&["clip", "--out", "o", "--layout", "rgb"])).is_err());
        assert!(parse(&s(&["clip", "--out", "o", "--colour", "2,0,0"])).is_err());
    }

    #[test]
    fn markings_from_clip_json() {
        let v: Value = serde_json::json!({ "field": { "markings": [
            { "geometry": { "shape": "stripe", "a": { "x_m": 0.0, "y_m": -1.0 }, "b": { "x_m": 0.0, "y_m": 1.0 }, "width_m": 0.1 } },
            { "geometry": { "shape": "circle", "centre": { "x_m": 0.0, "y_m": 0.0 }, "radius_m": 1.0 } }
        ] } });
        let g = marking_graphics(&v, 7);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].id, GraphicId(7));
        assert!(matches!(g[0].shape, Shape::Stripe { width_m, .. } if width_m == 0.1));
        assert!(marking_graphics(&Value::Null, 1).is_empty());
    }

    #[test]
    fn v210_round_trip_through_planes() {
        let (w, h) = (48u32, 2u32);
        let n = (w * h) as usize;
        let p = Planar {
            width: w,
            height: h,
            y: (0..n).map(|i| 64 + (i as u16 * 7) % 876).collect(),
            cb: (0..n / 2).map(|i| 64 + (i as u16 * 11) % 896).collect(),
            cr: (0..n / 2).map(|i| 64 + (i as u16 * 13) % 896).collect(),
        };
        let v = pack_v210(&PlanarFrame {
            width: w,
            height: h,
            y: &p.y,
            cb: &p.cb,
            cr: &p.cr,
        });
        let q = planes_of_v210(&v, w, h);
        assert_eq!(p.y, q.y);
        assert_eq!(p.cb, q.cb);
        assert_eq!(p.cr, q.cr);
    }
}
