//! R24 (rayleigh's R23 item 1): ring-2 patch attribution on the regression
//! empty twins whose plate-range check refuses under D-063
//! (`unbounded_plate_prediction`). Offline diagnostic, never acceptance or
//! selection; the regression twins are a control here, never a tuning input.
//!
//! Per case and frame it runs the checked fit exactly as `eval matte` draws
//! it (the clip's own camera, `--plates` plates, the clip's preset) with its
//! diagnostic twin, and records per sensor patch: ring, station, centre and
//! side relative to the graphic, pixels in view, the fit's reason, plate and
//! frame medians, difference MAD and consensus budget. Per frame: the
//! decision's distance, the sensor-colour-only distance (no extrapolation
//! from wood to paint), the proposal, and the four-patch subsets ranked by
//! their peak distance with the colour, gain and per-channel terms at the
//! peak; the largest subset distance by ring composition (number of ring-2
//! members); and two hypothetical fits on the same frame with only ring 1's
//! or only ring 2's patch labels kept.
use super::*;
use crate::matte::clip::SynthClip;
use notele_matte::plate::{FitDiagnostics, SubsetDistanceDiagnostic};

const TOP_SUBSETS: usize = 8;

/// Which side of the graphic rectangle `[x0, x1, y0, y1]` a point lies on.
fn side(g: [f64; 4], p: [f64; 2]) -> &'static str {
    let (lx, hx, ly, hy) = (p[0] < g[0], p[0] > g[1], p[1] < g[2], p[1] > g[3]);
    match (lx, hx, ly, hy) {
        (true, _, true, _) => "low_x_low_y",
        (true, _, _, true) => "low_x_high_y",
        (_, true, true, _) => "high_x_low_y",
        (_, true, _, true) => "high_x_high_y",
        (true, ..) => "low_x",
        (_, true, ..) => "high_x",
        (_, _, true, _) => "low_y",
        (_, _, _, true) => "high_y",
        _ => "inside",
    }
}

fn outside(g: [f64; 4], p: [f64; 2]) -> f64 {
    let dx = (g[0] - p[0]).max(p[0] - g[1]);
    let dy = (g[2] - p[1]).max(p[1] - g[3]);
    dx.max(dy)
}

/// A copy of `view` keeping only the patch labels whose ring is `keep`.
fn keep_ring(view: &PlateView, plate: &Plate, keep: u8) -> PlateView {
    let mut out = view.clone();
    for label in &mut out.patch {
        if *label != 0 && plate.patches()[usize::from(*label) - 1].ring != keep {
            *label = 0;
        }
    }
    out
}

fn reason(fit: &plate::Fit, d: &FitDiagnostics) -> &'static str {
    if fit.correction.is_some() {
        "applied"
    } else if !fit.no_fit_reason.is_empty() {
        fit.no_fit_reason
    } else if !fit.unsupported_reason.is_empty() {
        fit.unsupported_reason
    } else {
        d.failure_reason
    }
}

#[test]
#[ignore = "explicit R24 ring-2 attribution on regression empty twins; control only, never acceptance or selection"]
fn r24_empty_twin_ring_attribution() {
    let input: Value = serde_json::from_str(
        &std::fs::read_to_string(std::env::var("NOTELE_R24_INPUT").unwrap()).unwrap(),
    )
    .unwrap();
    let out_path = PathBuf::from(std::env::var("NOTELE_R24_OUT").unwrap());
    let graphics = crate::workspace::root()
        .unwrap()
        .join("data/graphics/bb-test.toml");
    let mut cases_out = Vec::new();
    for case in input["cases"].as_array().unwrap() {
        let label = case["label"].as_str().unwrap();
        let dir = PathBuf::from(case["clip"].as_str().unwrap());
        let plates = PathBuf::from(case["plates"].as_str().unwrap());
        let preset_path = PathBuf::from(case["preset"].as_str().unwrap());
        let mut clip = SynthClip::open(&dir).unwrap();
        let preset = crate::matte::load_preset(&preset_path).unwrap();
        let params = preset.difference.unwrap();
        let regions = crate::matte::eval::clip_regions(&clip.clip, &graphics)
            .unwrap()
            .unwrap();
        let session = Session::from_dir(&plates, &regions, &preset).unwrap();
        let plate_list: Vec<&Plate> = session.regions.iter().map(|r| &r.plate).collect();
        let mut frames = Vec::new();
        let mut counts: std::collections::BTreeMap<String, u32> = Default::default();
        for n in 0..clip.frames {
            let line = clip.truth(n).unwrap();
            let cam = clip.camera(&line).unwrap();
            let (pic, ok) = clip.read_frame(n, &line).unwrap();
            assert!(ok, "{label} frame {n}: hash mismatch");
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let raw = notele_matte::reference::raw_key(&frame, &session.lut);
            let drawn: Vec<PlateView> = plate_list
                .iter()
                .map(|p| plate::draw(p, &cam, &clip.surface, 0))
                .collect();
            let views: Vec<&PlateView> = drawn.iter().collect();
            let (fit, d) = plate::fit_correction_regions_checked_subset_diagnostic(
                &frame, &views, &raw, &params,
            )
            .unwrap();
            let why = reason(&fit, &d);
            *counts.entry(why.to_owned()).or_default() += 1;
            // Per patch identity, in FitDiagnostics::patches order.
            let identity = |i: usize| -> Value {
                let p = &d.patches[i];
                let plate = plate_list[p.region];
                let s = &plate.patches()[p.patch - 1];
                let g = plate.region().graphic;
                json!({"index": i, "graphic_id": plate.region().graphic_id, "patch": p.patch,
                       "ring": s.ring, "station": s.station, "centre_m": s.centre,
                       "side": side(g, s.centre), "outside_graphic_m": outside(g, s.centre)})
            };
            let patches: Vec<Value> = d
                .patches
                .iter()
                .enumerate()
                .filter(|(_, p)| p.patch <= plate_list[p.region].patches().len())
                .map(|(i, p)| {
                    let mut v = identity(i);
                    let budget = p.consensus_budget_codes;
                    let o = v.as_object_mut().unwrap();
                    o.insert("pixels".into(), json!(p.pixels));
                    o.insert("reason".into(), json!(p.reason));
                    o.insert("plate_median".into(), json!(p.plate_median));
                    o.insert("frame_median".into(), json!(p.frame_median));
                    o.insert("difference_mad".into(), json!(p.difference_mad));
                    o.insert("plate_mad".into(), json!(p.plate_mad));
                    o.insert("consensus_budget_codes".into(), json!(budget));
                    o.insert("residual_codes".into(), json!(p.residual_codes));
                    v
                })
                .collect();
            let ring_of = |i: usize| -> u8 {
                let p = &d.patches[i];
                plate_list[p.region].patches()[p.patch - 1].ring
            };
            let range = d.plate_range.clone().unwrap_or_default();
            let mut subsets: Vec<&SubsetDistanceDiagnostic> = range.subsets.iter().collect();
            subsets.sort_by(|a, b| b.distance.total_cmp(&a.distance));
            let mut by_ring2 = [f64::NAN; 5];
            let mut count_ring2 = [0u32; 5];
            let mut over_d_lo = [0u32; 5];
            for s in &range.subsets {
                let k = s.patch_indices.iter().filter(|i| ring_of(**i) == 2).count();
                count_ring2[k] += 1;
                over_d_lo[k] += u32::from(s.distance > f64::from(params.d_lo));
                if by_ring2[k].is_nan() || s.distance > by_ring2[k] {
                    by_ring2[k] = s.distance;
                }
            }
            let top: Vec<Value> = subsets
                .iter()
                .take(TOP_SUBSETS)
                .map(|s| {
                    json!({"members": s.patch_indices.iter().map(|i| identity(*i)).collect::<Vec<_>>(),
                           "distance": s.distance, "gain": s.gain, "gain_interval": s.gain_interval,
                           "colour": s.colour, "channel_codes": s.channel_codes, "slope": s.slope,
                           "half_width_codes": s.half_width_codes})
                })
                .collect();
            // Hypothetical: the same frame with only one ring's patch labels.
            let mut rings = Vec::new();
            for keep in [1u8, 2u8] {
                let only: Vec<PlateView> = drawn
                    .iter()
                    .zip(&plate_list)
                    .map(|(v, p)| keep_ring(v, p, keep))
                    .collect();
                let only_views: Vec<&PlateView> = only.iter().collect();
                let (f1, d1) = plate::fit_correction_regions_checked_diagnostic(
                    &frame,
                    &only_views,
                    &raw,
                    &params,
                )
                .unwrap();
                rings.push(json!({"ring": keep, "reason": reason(&f1, &d1),
                    "patches_seen": f1.patches_seen, "patches_used": f1.patches_used,
                    "distance": f1.prediction_distance_codes,
                    "sensor_range_distance": d1.plate_range.as_ref().and_then(|r| r.sensor_range_distance_codes)}));
            }
            frames.push(json!({
                "frame": n, "reason": why, "patches_seen": fit.patches_seen,
                "patches_used": fit.patches_used, "consensus_rejected": d.consensus_rejected,
                "proposal": range.proposal.map(|c| json!({"gain": c.gain, "offset": c.offset})),
                "distance": range.distance_codes, "sensor_range_distance": range.sensor_range_distance_codes,
                "box_distance": range.box_distance_codes, "plate_range_codes": range.plate_range_codes,
                "sensor_range_codes": range.sensor_range_codes, "support_vertices": range.support_vertices,
                "subsets": range.subsets.len(),
                "max_distance_by_ring2_members": by_ring2.map(|v| if v.is_nan() { Value::Null } else { json!(v) }),
                "subsets_by_ring2_members": count_ring2, "over_d_lo_by_ring2_members": over_d_lo,
                "top_subsets": top, "patches": patches, "ring_only": rings,
                "truth_light_gain": line["light_gain"],
            }));
        }
        println!("R24_ATTRIBUTION {label} {}", json!(counts));
        cases_out.push(json!({
            "label": label, "clip": dir, "plates": plates, "preset": preset_path,
            "d_lo": params.d_lo, "w_c": params.w_c,
            "plates_list": plate_list.iter().map(|p| json!({"graphic_id": p.region().graphic_id,
                "graphic_m": p.region().graphic, "region_m": p.region().region,
                "patches": p.patches().iter().map(|s| json!({"ring": s.ring, "station": s.station, "centre_m": s.centre})).collect::<Vec<_>>()})).collect::<Vec<_>>(),
            "frame_reasons": counts, "frames": frames,
        }));
    }
    std::fs::write(
        out_path,
        serde_json::to_string_pretty(&json!({
            "scope": "R24 ring-2 attribution (regression empty twins as control; offline diagnostic, not acceptance or selection)",
            "cases": cases_out,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
}
