//! `eval confcal --pose fixed`: what the gate would do with each fixed
//! pose's floor e95 map (card M3-07, D-054), and, on synthetic evidence,
//! whether the map is honest against the true camera.
//!
//! The held-out lines (`eval acc-real --hand`) check the map against the
//! floor-equivalent error of each held-out annotation. That is not truth:
//! the held-out frames of a locked shot share every bias of its tuning
//! frames (the same markings in the same picture), so they measure
//! repeatability, not accuracy. On a synthetic venue the true camera is
//! known, so here every evidenced map node is checked against the floor
//! error the calibrated pose really has there (ACCEPTANCE T-CONFCAL: the
//! published value covers at least 95 %, none above 2x).

use super::evidence::EvidenceSet;
use notele_core::camera::{CameraModel, Projection};
use notele_core::field::{Surface, SurfaceModel};
use notele_core::gate::GateThresholds;
use notele_core::gate::fixed::{FIXED_E95_SAFETY, FloorE95Map, area_samples, graphic_e95_m};
use notele_core::geometry::{ImagePoint, SurfacePoint};
use notele_core::scene::Shape;
use notele_core::sport::graphics::GraphicsFile;
use std::path::Path;

const INCH: f64 = 0.0254;

/// Floor distance between a floor point and where the true camera sees the
/// pixel the calibrated camera draws it at; `None` when it is not drawn in
/// the raster or not seen on the floor.
fn true_error_m(
    drawn: &CameraModel,
    drawn_surface: &SurfaceModel,
    truth: &CameraModel,
    true_surface: &SurfaceModel,
    p: [f64; 2],
) -> Option<f64> {
    let px = drawn.project(drawn_surface.point(SurfacePoint::new(p[0], p[1])))?;
    let (w, h) = (
        f64::from(drawn.raster.width),
        f64::from(drawn.raster.height),
    );
    if !(px.u >= 0.0 && px.v >= 0.0 && px.u < w && px.v < h) {
        return None;
    }
    let ray = truth.pixel_ray(ImagePoint::new(px.u, px.v))?;
    let q = true_surface.intersect(&ray)?;
    Some((q.x - p[0]).hypot(q.y - p[1]))
}

fn quantile(sorted: &[f64], f: f64) -> f64 {
    if sorted.is_empty() {
        return f64::NAN;
    }
    sorted[((sorted.len() as f64 - 1.0) * f).round() as usize]
}

fn finite_nodes(map: &FloorE95Map) -> Vec<([f64; 2], f64)> {
    let mut out = Vec::new();
    for j in 0..map.ny {
        for i in 0..map.nx {
            let v = map.e95_m[(j * map.nx + i) as usize];
            if v.is_finite() {
                out.push((
                    [
                        map.x0_m + f64::from(i) * map.step_m,
                        map.y0_m + f64::from(j) * map.step_m,
                    ],
                    v,
                ));
            }
        }
    }
    out
}

/// Synthetic T-CONFCAL of one map against the true camera. Returns PASS.
fn judge_truth(
    shot: &str,
    nodes: &[([f64; 2], f64)],
    drawn: &CameraModel,
    drawn_surface: &SurfaceModel,
    truth: &CameraModel,
    true_surface: &SurfaceModel,
) -> bool {
    let (mut n, mut raw_cover, mut pub_cover, mut above_15, mut above_2) = (0, 0, 0, 0, 0);
    let mut errors = Vec::new();
    let mut worst_ratio: f64 = 0.0;
    for (p, e95) in nodes {
        let Some(err) = true_error_m(drawn, drawn_surface, truth, true_surface, *p) else {
            continue;
        };
        let published = FIXED_E95_SAFETY * e95;
        n += 1;
        raw_cover += usize::from(err <= *e95);
        pub_cover += usize::from(err <= published);
        above_15 += usize::from(err > 1.5 * published);
        above_2 += usize::from(err > 2.0 * published);
        worst_ratio = worst_ratio.max(err / e95);
        errors.push(err / INCH);
    }
    errors.sort_by(f64::total_cmp);
    let coverage = 100.0 * pub_cover as f64 / n.max(1) as f64;
    let pass = n > 0 && coverage >= 95.0 && above_2 == 0;
    println!(
        "  T-CONFCAL (synthetic truth, fixed pose {shot}): {n} evidenced nodes; true floor error median {:.3} p95 {:.3} max {:.3} in; covered by the map value (no safety factor) {:.1} %, by the published value (x{FIXED_E95_SAFETY}) {coverage:.1} % (>= 95 %); above 1.5x published {above_15}, above 2x published {above_2} (none allowed); worst true error / map value {worst_ratio:.2}; {}",
        quantile(&errors, 0.5),
        quantile(&errors, 0.95),
        quantile(&errors, 1.0),
        100.0 * raw_cover as f64 / n.max(1) as f64,
        if pass { "PASS" } else { "FAIL" }
    );
    pass
}

/// Per fixed pose: the map's evidenced share and values, what the gate
/// does with each area graphic of `graphics`, and the synthetic truth check
/// when the venue's held-out files are synthetic clips.
pub(crate) fn fixed_maps(
    venue: &Path,
    dir: &Path,
    graphics: Option<&Path>,
) -> Result<bool, String> {
    let set = EvidenceSet::open(venue, dir)?;
    let t = GateThresholds::for_limit(set.sport.wrong_limit_m());
    let file = match graphics {
        Some(g) => {
            let text = std::fs::read_to_string(g).map_err(|e| format!("{}: {e}", g.display()))?;
            Some(
                GraphicsFile::from_toml_str(&g.display().to_string(), &text, &set.sport)
                    .map_err(|e| {
                        let lines: Vec<String> = e.errors.iter().map(|x| x.to_string()).collect();
                        format!("graphics file did not load:\n{}", lines.join("\n"))
                    })
                    .and_then(|f| {
                        crate::logo::ground_graphics_only(&f, g, "the fixed-pose floor maps")
                            .map(|()| f)
                    })?,
            )
        }
        None => None,
    };
    println!(
        "fixed-pose gate inputs (D-054): published e95 = {FIXED_E95_SAFETY} x the map's largest value over the graphic's SPEC §8.2 samples, infinite when any sample is outside the evidenced region; gate show <= {:.2} in, fade > {:.2} in, cut > {:.2} in",
        t.show_e95_m / INCH,
        t.fade_e95_m / INCH,
        t.cut_e95_m / INCH
    );
    let held_out = set.held_out()?;
    let mut pass = true;
    let mut truth_checked = 0;
    for p in &set.venue.fixed_poses {
        let Some(source) = held_out
            .iter()
            .find(|(s, _)| s.shot.as_ref() == Some(&p.shot))
            .map(|(s, a)| (s.clone(), a.clone()))
        else {
            println!("fixed {}: no held-out file; not evaluated", p.shot);
            continue;
        };
        let Some(map) = &p.floor_e95 else {
            println!(
                "fixed {}: no floor e95 map (venue written before D-054): the gate never shows a graphic on this pose",
                p.shot
            );
            continue;
        };
        let nodes = finite_nodes(map);
        let mut values: Vec<f64> = nodes.iter().map(|(_, v)| v / INCH).collect();
        values.sort_by(f64::total_cmp);
        let showable = values
            .iter()
            .filter(|v| FIXED_E95_SAFETY * **v * INCH <= t.show_e95_m)
            .count();
        println!(
            "fixed {}: floor e95 map {} x {} nodes at {} m, evidenced {:.1} % ({} nodes); map value median {:.3} min {:.3} max {:.3} in; nodes whose published value is at or below the show threshold {showable} of {}",
            p.shot,
            map.nx,
            map.ny,
            map.step_m,
            100.0 * map.evidenced_fraction(),
            nodes.len(),
            quantile(&values, 0.5),
            quantile(&values, 0.0),
            quantile(&values, 1.0),
            nodes.len()
        );
        let cam = set.fixed_camera(&source.0)?;
        if let Some(file) = &file {
            for (g, name) in file.graphics().iter().zip(file.graphic_names()) {
                let Shape::Area { vertices, .. } = &g.shape else {
                    continue;
                };
                let xy: Vec<[f64; 2]> = vertices.iter().map(|v| [v.x, v.y]).collect();
                let samples = area_samples(&xy);
                let in_frame = samples
                    .iter()
                    .filter(|s| {
                        cam.project(set.venue.surface.point(SurfacePoint::new(s[0], s[1])))
                            .is_some_and(|q| {
                                q.u >= 0.0
                                    && q.v >= 0.0
                                    && q.u < f64::from(cam.raster.width)
                                    && q.v < f64::from(cam.raster.height)
                            })
                    })
                    .count();
                if in_frame == 0 {
                    println!("  graphic {name}: not in this frame");
                    continue;
                }
                let outside = samples
                    .iter()
                    .filter(|s| !map.at(s[0], s[1]).is_finite())
                    .count();
                let e95 = graphic_e95_m(Some(map), &samples);
                let word = if !e95.is_finite() {
                    "never shown (samples outside the evidenced region)"
                } else if e95 <= t.show_e95_m {
                    "shows"
                } else if e95 <= t.fade_e95_m {
                    "not shown (above show; would hold if already on)"
                } else if e95 <= t.cut_e95_m {
                    "not shown (fades)"
                } else {
                    "not shown (cut)"
                };
                println!(
                    "  graphic {name}: {in_frame} of {} samples in frame, {outside} outside the evidenced region; published e95 {} in: {word}",
                    samples.len(),
                    if e95.is_finite() {
                        format!("{:.3}", e95 / INCH)
                    } else {
                        "infinite".into()
                    }
                );
            }
        }
        let (_, ann) = source;
        let truth = set.truth(&ann)?;
        if let Some(truth) = truth {
            let n = *ann.frames.keys().next().ok_or("empty annotation file")?;
            let true_cam = truth.camera(n).ok_or("missing synthetic frame truth")?;
            pass &= judge_truth(
                &p.shot,
                &nodes,
                &cam,
                &set.venue.surface,
                true_cam,
                &truth.surface,
            );
            truth_checked += 1;
        }
    }
    if truth_checked == 0 {
        println!(
            "  no synthetic truth in these annotations: the map is checked against held-out floor-equivalent error only (lines above), which a shared snap bias cannot show"
        );
    }
    Ok(pass)
}
