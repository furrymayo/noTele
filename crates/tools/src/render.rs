//! `notele-tools render-check`: the GPU checks of card M1-06, run on the GPU
//! `notele-render` finds (Mesa lavapipe in CI), written as two reports:
//!
//! - `T-CONV.gpu` (docs/ACCEPTANCE.md T-CONV, GPU part; docs/SPEC.md §4.8):
//!   the WGSL projection given `f32` camera-relative geometry agrees with the
//!   `f64` reference within 0.05 px, and tessellated outlines stay within
//!   0.02 px of the true draped, distorted projection;
//! - `T-SYNLINE.analytic`: GPU-drawn stripes against their analytic `f64`
//!   edges, sampled every 8 px, max 0.1 px. Supplementary to T-SYNLINE
//!   proper (`eval synline`, card M1-05), which compares against the
//!   synthetic generator's rendering on `SYN-P1` (D-024).
//!
//! Poses come from `notele_core::conformance::random_camera` (the T-CONV
//! maths generator).
//!
//! `--arcs` (card M2-08; docs/ACCEPTANCE.md §10.3 T-CONV arcs row) adds a
//! third report, `T-CONV.gpu-arcs`: on every pose a full ring and a partial
//! arc (random start and sweep sign, radius 1 to 12 m, width 0.05 to 0.6 m)
//! centred under the picture centre are tessellated; their vertices go
//! through the GPU projection and must agree with the `f64` reference
//! within 0.05 px, and the chord error against the outer edge, the inner
//! edge and the centre line (tessellated on its own; it is not a drawn
//! edge) must stay within 0.02 px, with no depth-capped pieces and no
//! unprojectable or non-finite results. The arc parameters come from their
//! own random stream, so `T-CONV.gpu` and `T-SYNLINE.analytic` are the same
//! with and without the flag.
//!
//! With CI evidence the adapter must be a CPU (software) device, so a host
//! GPU can never produce a CI pass.
//!
//! `--contact-sheet <file.ppm>` also writes a 3 x 2 contact sheet of
//! preview composites (graphics over a CPU-rendered synthetic field, RGB
//! "over"; the SPEC §11.3 Y'CbCr mix is card M2-05) as binary PPM.

use crate::report::context::{Context, ProcessEnv};
use crate::report::{EvidenceClass, Metric, Op};
use notele_core::camera::{CameraModel, Projection};
use notele_core::conformance::{SplitMix64, random_camera};
use notele_core::field::{CrownProfile, Surface, SurfaceModel};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use notele_core::scene::{Anchor, Graphic, GraphicId, Plane, Rgb709, Shape, Style};
use notele_render::agreement::{self, AgreementSettings, GPU_AGREEMENT_LIMIT_PX};
use notele_render::drape::TESSELLATION_LIMIT_PX;
use notele_render::synline::{self, SAMPLE_SPACING_PX, SYNLINE_LIMIT_PX, SynlineSettings};
use notele_render::{DrawItem, FieldGraphicsRenderer, GpuContext, Layer};
use std::path::PathBuf;

pub const DEFAULT_POSES: u32 = 2_000;
pub const DEFAULT_SYNLINE_POSES: u32 = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Args {
    seed: u64,
    poses: u32,
    synline_poses: u32,
    contact_sheet: Option<PathBuf>,
    /// Also measure arcs and write `T-CONV.gpu-arcs`.
    arcs: bool,
}

pub fn main(args: &[String]) -> Result<bool, String> {
    let a = parse(args)?;
    let gpu = GpuContext::new().map_err(|e| e.to_string())?;
    let adapter = gpu.describe();
    println!("render-check: adapter {adapter}");
    let class = Context::from_env(&ProcessEnv)?.class;
    let mut adapter_violation = Vec::new();
    if class == EvidenceClass::Ci && !gpu.is_software() {
        adapter_violation.push(format!(
            "CI evidence needs the software rasterizer, got {adapter}"
        ));
    }
    let notes = vec![format!("adapter: {adapter}")];

    let conv_ok = conv_gpu(&gpu, &a, &adapter_violation, &notes)?;
    let syn_ok = synline_analytic(&gpu, &a, &adapter_violation, &notes)?;
    if let Some(path) = &a.contact_sheet {
        contact_sheet(&gpu, a.seed, path)?;
        println!("render-check: contact sheet written to {}", path.display());
    }
    Ok(conv_ok && syn_ok)
}

/// Judges `judged` metrics (appending a violation per failed one) and
/// appends `info` metrics; returns the metrics in that order.
fn judge(
    judged: &[(&str, f64, &str, Op, f64)],
    info: &[(&str, f64, &str)],
    violations: &mut Vec<String>,
) -> Vec<Metric> {
    let mut metrics = Vec::new();
    for (name, value, unit, op, limit) in judged {
        if !op.holds(*value, *limit) {
            violations.push(format!(
                "{name} = {value:e} {unit} fails {} {limit:e}",
                op.as_str()
            ));
        }
        metrics.push(Metric::judged(name, *value, unit, *op, *limit));
    }
    for (name, value, unit) in info {
        metrics.push(Metric::info(name, *value, unit));
    }
    metrics
}

fn conv_gpu(gpu: &GpuContext, a: &Args, pre: &[String], notes: &[String]) -> Result<bool, String> {
    let s = AgreementSettings {
        poses: a.poses,
        arcs: a.arcs,
        ..AgreementSettings::quick(a.seed)
    };
    let m = agreement::measure(gpu, s).map_err(|e| e.to_string())?;
    let ok = conv_gpu_report(&m, s, pre, notes)?;
    if !a.arcs {
        return Ok(ok);
    }
    Ok(conv_gpu_arcs_report(&m.arcs, s, pre, notes)? && ok)
}

/// `T-CONV.gpu-arcs` (card M2-08): the arc part of [`agreement::measure`].
fn conv_gpu_arcs_report(
    m: &agreement::ArcAgreement,
    s: AgreementSettings,
    pre: &[String],
    notes: &[String],
) -> Result<bool, String> {
    let mut violations = pre.to_vec();
    let judged = [
        (
            "agreement_arc_max",
            m.agreement_px.max,
            "px",
            Op::Le,
            GPU_AGREEMENT_LIMIT_PX,
        ),
        (
            "chord_outer_max",
            m.chord.arc_outer.max,
            "px",
            Op::Le,
            TESSELLATION_LIMIT_PX,
        ),
        (
            "chord_inner_max",
            m.chord.arc_inner.max,
            "px",
            Op::Le,
            TESSELLATION_LIMIT_PX,
        ),
        (
            "chord_centre_max",
            m.chord_centre_px.max,
            "px",
            Op::Le,
            TESSELLATION_LIMIT_PX,
        ),
        ("arc_shortfalls", m.shortfalls as f64, "count", Op::Eq, 0.0),
        ("arc_non_finite", m.non_finite as f64, "count", Op::Eq, 0.0),
        (
            "agreement_arc_samples",
            m.agreement_px.count as f64,
            "count",
            Op::Ge,
            1000.0,
        ),
        (
            "chord_outer_samples",
            m.chord.arc_outer.count as f64,
            "count",
            Op::Ge,
            1000.0,
        ),
        (
            "chord_inner_samples",
            m.chord.arc_inner.count as f64,
            "count",
            Op::Ge,
            1000.0,
        ),
        (
            "chord_centre_samples",
            m.chord_centre_px.count as f64,
            "count",
            Op::Ge,
            1000.0,
        ),
    ];
    let info = [
        ("agreement_arc_rms", m.agreement_px.rms(), "px"),
        ("chord_outer_rms", m.chord.arc_outer.rms(), "px"),
        ("chord_inner_rms", m.chord.arc_inner.rms(), "px"),
        ("chord_centre_rms", m.chord_centre_px.rms(), "px"),
        ("chord_cap_max", m.chord.straight.max, "px"),
        ("chord_cap_rms", m.chord.straight.rms(), "px"),
        ("chord_cap_samples", m.chord.straight.count as f64, "count"),
        ("chord_frame_max", m.chord_frame_max_px, "px"),
        (
            "chord_samples_skipped",
            (m.chord.skipped + m.chord_centre_skipped) as f64,
            "count",
        ),
        ("arcs_measured", m.arcs_measured as f64, "count"),
        ("arcs_out_of_view", m.arcs_out_of_view as f64, "count"),
        ("poses", f64::from(s.poses), "count"),
        ("seed", s.seed as f64, "count"),
    ];
    let metrics = judge(&judged, &info, &mut violations);
    println!(
        "T-CONV.gpu-arcs: seed {} poses {} arcs {}: agreement max {:e} px (rms {:e}, n {}), chord max outer {:e} inner {:e} centre {:e} px (n {} {} {}), frame worst {:e} px",
        s.seed,
        s.poses,
        m.arcs_measured,
        m.agreement_px.max,
        m.agreement_px.rms(),
        m.agreement_px.count,
        m.chord.arc_outer.max,
        m.chord.arc_inner.max,
        m.chord_centre_px.max,
        m.chord.arc_outer.count,
        m.chord.arc_inner.count,
        m.chord_centre_px.count,
        m.chord_frame_max_px
    );
    let dataset = format!("synthetic-arcs-seed{}-n{}", s.seed, s.poses);
    let mut notes = notes.to_vec();
    notes.push(
        "one full ring and one partial arc per pose, centred under the picture centre; parameters from a stream seeded from the seed, separate from the pose stream; the centre line is tessellated by drape::tessellate_curve, not drawn"
            .into(),
    );
    crate::lint::finish_noted("T-CONV.gpu-arcs", &violations, metrics, &dataset, notes)
}

/// `T-CONV.gpu`: the point and stripe part of [`agreement::measure`].
fn conv_gpu_report(
    m: &agreement::AgreementMeasurement,
    s: AgreementSettings,
    pre: &[String],
    notes: &[String],
) -> Result<bool, String> {
    let mut violations = pre.to_vec();
    let judged = [
        (
            "agreement_max",
            m.agreement_px.max,
            "px",
            Op::Le,
            GPU_AGREEMENT_LIMIT_PX,
        ),
        (
            "chord_max",
            m.chord_max_px,
            "px",
            Op::Le,
            TESSELLATION_LIMIT_PX,
        ),
        (
            "tessellation_shortfalls",
            m.tessellation_shortfalls as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        ("non_finite", m.non_finite as f64, "count", Op::Eq, 0.0),
        (
            "agreement_samples",
            m.agreement_px.count as f64,
            "count",
            Op::Ge,
            1000.0,
        ),
        (
            "chord_samples",
            m.chord_samples as f64,
            "count",
            Op::Ge,
            1000.0,
        ),
    ];
    let info = [
        ("agreement_rms", m.agreement_px.rms(), "px"),
        ("agreement_max_flat", m.agreement_by_surface_px[0].max, "px"),
        (
            "agreement_max_crown",
            m.agreement_by_surface_px[1].max,
            "px",
        ),
        (
            "chord_samples_skipped",
            m.chord_samples_skipped as f64,
            "count",
        ),
        (
            "pixels_without_surface",
            m.pixels_without_surface as f64,
            "count",
        ),
        ("poses", f64::from(s.poses), "count"),
        ("seed", s.seed as f64, "count"),
    ];
    let metrics = judge(&judged, &info, &mut violations);
    println!(
        "T-CONV.gpu: seed {} poses {}: agreement max {:e} px (rms {:e}, n {}), chord max {:e} px (n {})",
        s.seed,
        s.poses,
        m.agreement_px.max,
        m.agreement_px.rms(),
        m.agreement_px.count,
        m.chord_max_px,
        m.chord_samples
    );
    let dataset = format!(
        "synthetic-poses-seed{}-n{}-px{}",
        s.seed, s.poses, s.points_per_pose
    );
    let mut notes = notes.to_vec();
    notes.push(
        "poses from conformance::random_camera; SYN-P1 poses replace them with card M1-05".into(),
    );
    crate::lint::finish_noted("T-CONV.gpu", &violations, metrics, &dataset, notes)
}

fn synline_analytic(
    gpu: &GpuContext,
    a: &Args,
    pre: &[String],
    notes: &[String],
) -> Result<bool, String> {
    let s = SynlineSettings {
        seed: a.seed,
        poses: a.synline_poses,
    };
    let m = synline::measure(gpu, s).map_err(|e| e.to_string())?;
    let mut violations = pre.to_vec();
    let judged = [
        (
            "centre_max",
            m.centre_px.max,
            "px",
            Op::Le,
            SYNLINE_LIMIT_PX,
        ),
        (
            "missing_crossings",
            m.missing_crossings as f64,
            "count",
            Op::Eq,
            0.0,
        ),
        ("samples", m.centre_px.count as f64, "count", Op::Ge, 100.0),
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
    let info = [
        ("centre_rms", m.centre_px.rms(), "px"),
        ("edge_max", m.edge_px.max, "px"),
        ("edge_rms", m.edge_px.rms(), "px"),
        ("sample_spacing", SAMPLE_SPACING_PX, "px"),
        ("poses_measured", f64::from(m.poses_measured), "count"),
        ("poses_skipped", f64::from(m.poses_skipped), "count"),
        ("thin_samples", m.thin_samples as f64, "count"),
        ("seed", s.seed as f64, "count"),
    ];
    for (name, value, unit) in info {
        metrics.push(Metric::info(name, value, unit));
    }
    println!(
        "T-SYNLINE.analytic: seed {} poses {} ({} skipped): centre max {:e} px (rms {:e}), edge max {:e} px, {} samples",
        s.seed,
        m.poses_measured,
        m.poses_skipped,
        m.centre_px.max,
        m.centre_px.rms(),
        m.edge_px.max,
        m.centre_px.count
    );
    let dataset = format!("analytic-stripes-seed{}-n{}", s.seed, s.poses);
    let mut notes = notes.to_vec();
    notes.push(
        "reference is the analytic f64 projection of the stripe edges; supplementary to T-SYNLINE proper (eval synline against the generator on SYN-P1, D-024)"
            .into(),
    );
    crate::lint::finish_noted("T-SYNLINE.analytic", &violations, metrics, &dataset, notes)
}

fn parse(args: &[String]) -> Result<Args, String> {
    let mut a = Args {
        seed: 1,
        poses: DEFAULT_POSES,
        synline_poses: DEFAULT_SYNLINE_POSES,
        contact_sheet: None,
        arcs: false,
    };
    let mut it = args.iter();
    while let Some(arg) = it.next() {
        let mut next = |flag: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("render-check: {flag} needs a value"))
        };
        let count = |flag: &str, v: String| {
            v.parse::<u32>()
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| format!("render-check: {flag} must be 1..={}", u32::MAX))
        };
        match arg.as_str() {
            "--seed" => {
                let v = next("--seed")?;
                a.seed = v
                    .parse()
                    .map_err(|_| format!("render-check: --seed: '{v}' is not a whole number"))?;
            }
            "--poses" => a.poses = count("--poses", next("--poses")?)?,
            "--synline-poses" => {
                a.synline_poses = count("--synline-poses", next("--synline-poses")?)?;
            }
            "--contact-sheet" => a.contact_sheet = Some(PathBuf::from(next("--contact-sheet")?)),
            "--arcs" => a.arcs = true,
            other => return Err(format!("render-check: unexpected argument '{other}'")),
        }
    }
    Ok(a)
}

// ---- contact sheet ---------------------------------------------------

const THUMB_SCALE: u32 = 4;
const COLUMNS: u32 = 3;
const ROWS: u32 = 2;

/// Gamma-encoded R'G'B' of the synthetic field at a pixel: mown bands
/// every 5 m along x, a lighter boundary outside the playing area, grey
/// where the ray misses the surface.
fn background(cam: &CameraModel, surface: &dyn Surface, p: ImagePoint) -> [f32; 3] {
    let Some(f) = cam.pixel_ray(p).and_then(|r| surface.intersect(&r)) else {
        return [0.55, 0.58, 0.62];
    };
    if f.x.abs() > 55.0 || f.y.abs() > 27.0 {
        return [0.30, 0.42, 0.25];
    }
    if (f.x / 5.0).floor().rem_euclid(2.0) == 0.0 {
        [0.16, 0.42, 0.14]
    } else {
        [0.20, 0.50, 0.17]
    }
}

fn graphic(id: u32, anchor: Anchor, shape: Shape, colour: Rgb709, opacity: f32) -> Graphic {
    Graphic {
        wrong_limit_m: None,
        id: GraphicId(id),
        anchor,
        plane: Plane::UnderForeground,
        shape,
        style: Style {
            colour,
            opacity,
            texture_through: 0.0,
            edge_px: 1.5,
        },
        taken: true,
        take_fade_frames: 0,
    }
}

fn contact_sheet(gpu: &GpuContext, seed: u64, path: &std::path::Path) -> Result<(), String> {
    let mut rng = SplitMix64::new(seed ^ 0x5eed_c0de);
    let mut frames: Vec<(CameraModel, SurfaceModel, Layer)> = Vec::new();
    let mut renderer: Option<FieldGraphicsRenderer> = None;
    let mut tries = 0;
    while frames.len() < (COLUMNS * ROWS) as usize && tries < 400 {
        tries += 1;
        let cam = random_camera(&mut rng);
        let surface = if frames.len().is_multiple_of(2) {
            SurfaceModel::Flat
        } else {
            SurfaceModel::Crown(CrownProfile {
                crown_height_m: 0.45,
                half_width_m: 30.0,
            })
        };
        let (w, h) = (f64::from(cam.raster.width), f64::from(cam.raster.height));
        let Some(c) = cam
            .pixel_ray(ImagePoint::new(0.5 * w, 0.55 * h))
            .and_then(|r| surface.intersect(&r))
        else {
            continue;
        };
        // Skip near-overhead or sky-heavy views: they make poor previews.
        if c.x.abs() > 50.0 || c.y.abs() > 25.0 {
            continue;
        }
        let at = |x: f64, y: f64| Anchor::Field {
            surface: notele_core::field::SurfaceRef::Ground,
            origin: SurfacePoint::new(x, y),
            heading_rad: 0.0,
        };
        let across = |x: f64| Shape::Stripe {
            a: SurfacePoint::new(x, -26.5),
            b: SurfacePoint::new(x, 26.5),
            width_m: 0.3,
        };
        let blue = Rgb709 {
            r: 0.1,
            g: 0.3,
            b: 0.95,
        };
        let yellow = Rgb709 {
            r: 1.0,
            g: 0.9,
            b: 0.0,
        };
        let white = Rgb709 {
            r: 1.0,
            g: 1.0,
            b: 1.0,
        };
        let gs = [
            graphic(1, at(c.x - 4.0, 0.0), across(0.0), blue, 1.0),
            graphic(2, at(c.x + 5.0, 0.0), across(0.0), yellow, 1.0),
            graphic(
                3,
                Anchor::Field {
                    surface: notele_core::field::SurfaceRef::Ground,
                    origin: SurfacePoint::new(c.x - 4.0, c.y),
                    heading_rad: 0.0,
                },
                Shape::Area {
                    vertices: vec![
                        SurfacePoint::new(-6.0, -3.0),
                        SurfacePoint::new(-1.0, -3.0),
                        SurfacePoint::new(-1.0, 3.0),
                        SurfacePoint::new(-3.5, 5.0),
                        SurfacePoint::new(-6.0, 3.0),
                    ],
                    image: None,
                },
                white,
                0.45,
            ),
        ];
        let items: Vec<DrawItem<'_>> = gs
            .iter()
            .map(|g| DrawItem {
                graphic: g,
                gain: 1.0,
            })
            .collect();
        let r = match &renderer {
            Some(r) if r.raster() == cam.raster => r,
            _ => {
                renderer =
                    Some(FieldGraphicsRenderer::new(gpu, cam.raster).map_err(|e| e.to_string())?);
                renderer.as_ref().ok_or("renderer")?
            }
        };
        let Ok((layer, stats)) = r.draw(gpu, &cam, &surface, &items) else {
            continue;
        };
        if stats.iter().filter(|s| s.drawn).count() < 2 {
            continue;
        }
        frames.push((cam, surface, layer));
    }
    if frames.is_empty() {
        return Err("contact sheet: no usable frame".into());
    }
    let (fw, fh) = (frames[0].0.raster.width, frames[0].0.raster.height);
    let (tw, th) = (fw / THUMB_SCALE, fh / THUMB_SCALE);
    let (sw, sh) = (tw * COLUMNS, th * ROWS);
    let mut sheet = vec![0u8; (sw * sh * 3) as usize];
    for (k, (cam, surface, layer)) in frames.iter().enumerate() {
        let (ox, oy) = ((k as u32 % COLUMNS) * tw, (k as u32 / COLUMNS) * th);
        for ty in 0..th {
            for tx in 0..tw {
                let mut acc = [0.0f32; 3];
                for sy in 0..THUMB_SCALE {
                    for sx in 0..THUMB_SCALE {
                        let (i, j) = (tx * THUMB_SCALE + sx, ty * THUMB_SCALE + sy);
                        let bg = background(
                            cam,
                            surface,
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
    fn parses_arguments() {
        let d = parse(&[]).unwrap();
        assert_eq!(
            (d.seed, d.poses, d.synline_poses, d.contact_sheet, d.arcs),
            (1, DEFAULT_POSES, DEFAULT_SYNLINE_POSES, None, false)
        );
        let p = parse(&s(&[
            "--seed",
            "7",
            "--poses",
            "10",
            "--synline-poses",
            "3",
            "--contact-sheet",
            "x.ppm",
            "--arcs",
        ]))
        .unwrap();
        assert_eq!((p.seed, p.poses, p.synline_poses), (7, 10, 3));
        assert_eq!(p.contact_sheet, Some(PathBuf::from("x.ppm")));
        assert!(p.arcs);
        assert!(parse(&s(&["--poses", "0"])).is_err());
        assert!(parse(&s(&["--synline-poses"])).is_err());
        assert!(parse(&s(&["--seed", "x"])).is_err());
        assert!(parse(&s(&["--nope"])).is_err());
    }
}
