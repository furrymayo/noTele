//! Explicit diagnosis of an already-opened clean native regression row.
//! No reset tuning/hold-out inputs or preset search are permitted here.
//!
//! R14 evidence: under D-050's box (gain 0.5..2 per channel, Y offset
//! unbounded) an independent witness fits the admitted wood patches with
//! gainY 0.5 and predicts far from the proposal over the drawn plate. Since
//! D-055 the production check searches the declared family instead; this
//! test keeps the independent box witness, asserts it is OUTSIDE the family,
//! and reports (does not assert) what the checked fit now decides.
use super::*;

#[test]
#[ignore = "explicit already-opened clean g0 regression input only; not acceptance or tuning"]
fn reset_clean_floor_has_a_physical_material_alternative() {
    let dir = PathBuf::from(std::env::var("NOTELE_RESET_EXISTING_CLIP").unwrap());
    assert_eq!(dir.file_name().unwrap(), "bb-ncaa-static-g0-s2401");
    let mut clip = crate::matte::clip::SynthClip::open(&dir).unwrap();
    assert_eq!(clip.clip["seed"], 2401);
    assert_eq!(
        clip.clip["empty_floor"], true,
        "use the existing empty twin, not a played clip with players outside the logo"
    );
    let truth = clip.truth(0).unwrap();
    let cam = clip.camera(&truth).unwrap();
    let (pic, hash_ok) = clip.read_frame(0, &truth).unwrap();
    assert!(hash_ok);
    assert!(clip.matte(0).unwrap().iter().all(|m| *m == 0));
    let root = crate::workspace::root().unwrap();
    let rs = crate::matte::eval::clip_regions(&clip.clip, &root.join("data/graphics/bb-test.toml"))
        .unwrap()
        .unwrap();
    let preset = crate::matte::load_preset(&root.join("data/keyer/syn-bb-ncaa.toml")).unwrap();
    let params = preset.difference.unwrap();
    let session = Session::from_dir(
        Path::new(&std::env::var("NOTELE_RESET_EXISTING_PLATES").unwrap()),
        &rs,
        &preset,
    )
    .unwrap();
    let drawn: Vec<_> = session
        .regions
        .iter()
        .map(|r| plate::draw(&r.plate, &cam, &clip.surface, 0))
        .collect();
    let views: Vec<_> = drawn.iter().collect();
    let frame = FrameView::Planar16(PlanarFrame {
        width: pic.width,
        height: pic.height,
        y: &pic.y,
        cb: &pic.cb,
        cr: &pic.cr,
    });
    let raw = notele_matte::reference::raw_key(&frame, &session.lut);
    let (fit, detail) =
        plate::fit_correction_regions_checked_diagnostic(&frame, &views, &raw, &params).unwrap();
    let (point_fit, point_detail) =
        plate::fit_correction_regions_diagnostic(&frame, &views, &raw).unwrap();
    let proposed = point_fit.correction.unwrap();
    // Same admission as the checked fit; the point fit is never refused by
    // the guard, so its patch record exists in every case.
    let admitted: Vec<_> = point_detail
        .patches
        .iter()
        .filter(|p| matches!(p.reason, "used" | "consensus_outlier"))
        .collect();
    let mut range = [f64::INFINITY, f64::NEG_INFINITY];
    for view in &drawn {
        for (i, valid) in view.valid.iter().enumerate() {
            if *valid == 1 {
                range[0] = range[0].min(f64::from(view.y[i]));
                range[1] = range[1].max(f64::from(view.y[i]));
            }
        }
    }
    let mut found = None;
    'search: for a in 0..admitted.len() {
        for b in a + 1..admitted.len() {
            for c in b + 1..admitted.len() {
                for d in c + 1..admitted.len() {
                    let patches = [admitted[a], admitted[b], admitted[c], admitted[d]];
                    // Independent witness construction: no call to the production polygon
                    // routine. Identity chroma plus an endpoint Y gain must fit all four.
                    if !patches.iter().all(|p| {
                        (1..3).all(|ch| {
                            (p.frame_median[ch] - p.plate_median[ch]).abs()
                                <= p.consensus_budget_codes[ch]
                        })
                    }) {
                        continue;
                    }
                    for gain in [0.5, 2.0] {
                        let low = patches
                            .iter()
                            .map(|p| {
                                p.frame_median[0]
                                    - p.consensus_budget_codes[0]
                                    - gain * p.plate_median[0]
                            })
                            .fold(f64::NEG_INFINITY, f64::max);
                        let high = patches
                            .iter()
                            .map(|p| {
                                p.frame_median[0] + p.consensus_budget_codes[0]
                                    - gain * p.plate_median[0]
                            })
                            .fold(f64::INFINITY, f64::min);
                        if low > high {
                            continue;
                        }
                        let offset = (low + high) * 0.5;
                        let correction = Correction {
                            gain: [gain as f32, 1.0, 1.0],
                            offset: [offset as f32, 0.0, 0.0],
                        };
                        assert!(correction.check().is_ok());
                        let residuals: Vec<_> = patches
                            .iter()
                            .map(|p| {
                                let mut residual = [0.0; 3];
                                for ch in 0..3 {
                                    residual[ch] = (f64::from(correction.gain[ch])
                                        * p.plate_median[ch]
                                        + f64::from(correction.offset[ch])
                                        - p.frame_median[ch])
                                        .abs();
                                }
                                residual
                            })
                            .collect();
                        if !patches
                            .iter()
                            .zip(&residuals)
                            .all(|(p, r)| (0..3).all(|ch| r[ch] <= p.consensus_budget_codes[ch]))
                        {
                            continue;
                        }
                        let discrepancy = range.map(|x| {
                            (f64::from(correction.gain[0]) * x + f64::from(correction.offset[0])
                                - f64::from(proposed.gain[0]) * x
                                - f64::from(proposed.offset[0]))
                            .abs()
                        });
                        if discrepancy.iter().all(|x| *x <= f64::from(params.d_lo)) {
                            continue;
                        }
                        // D-055: the box witness is not a physical lighting state.
                        assert_eq!(correction.family_reason(), "outside_lighting_family");
                        found = Some(json!({"frame":0,"seed":2401,"occluder_pixels":0,
                "witness_family":correction.family_reason(),
                "checked_fit_d055":{"applied":fit.correction.map(|c| json!({"gain":c.gain,"offset":c.offset,"shift":c.family_shift()})),
                    "reason":detail.failure_reason},
                "d_lo":params.d_lo,"plate_y_range":range,"proposed":{"gain":proposed.gain,"offset":proposed.offset},
                "alternative":{"gain":correction.gain,"offset":correction.offset},"endpoint_y_discrepancy":discrepancy,
                "patches":patches.iter().zip(residuals).map(|(p,r)| json!({"region":p.region,"patch":p.patch,"plate":p.plate_median,"frame":p.frame_median,"budget":p.consensus_budget_codes,"residual":r})).collect::<Vec<_>>() }));
                        break 'search;
                    }
                }
            }
        }
    }
    let report = found.expect("must independently witness the clean-row release refusal");
    std::fs::write(
        std::env::var("NOTELE_RESET_DIAG_OUT").unwrap(),
        serde_json::to_string_pretty(&report).unwrap() + "\n",
    )
    .unwrap();
    println!("CLEAN_PHYSICAL_ALTERNATIVE {report}");
}

#[test]
#[ignore = "explicit already-opened empty-twin control only; not acceptance or tuning"]
fn reset_empty_twin_control_reports_the_plate_range_mechanism() {
    // R15 review F2: an identity-lit empty floor (zero occluders, no lighting
    // change) through the checked fit, every frame. Reports, per frame, the
    // decision, the plate-range distance against `d_lo`, the same check over
    // the sensor colours only (residual budgets, no wood-to-paint
    // extrapolation) and, for ambiguous frames, how far the competing
    // explanation is from the proposal. Asserts only the control's premise.
    let dir = PathBuf::from(std::env::var("NOTELE_RESET_TWIN_CLIP").unwrap());
    // NOTELE_RESET_PLAYED: the same per-frame split on an already-opened
    // played clip (occluders, synthetic lighting); premises not asserted.
    let played = std::env::var_os("NOTELE_RESET_PLAYED").is_some();
    let mut clip = crate::matte::clip::SynthClip::open(&dir).unwrap();
    assert!(
        played || clip.clip["empty_floor"] == true,
        "control needs the empty twin"
    );
    let court = clip.clip["preset"]["name"].as_str().unwrap().to_owned();
    let root = crate::workspace::root().unwrap();
    let rs = crate::matte::eval::clip_regions(&clip.clip, &root.join("data/graphics/bb-test.toml"))
        .unwrap()
        .unwrap();
    let preset_path = root.join(format!("data/keyer/syn-{court}.toml"));
    let preset = crate::matte::load_preset(&preset_path).unwrap();
    let params = preset.difference.unwrap();
    let session = Session::from_dir(
        Path::new(&std::env::var("NOTELE_RESET_TWIN_PLATES").unwrap()),
        &rs,
        &preset,
    )
    .unwrap();
    let frames = clip.clip["frames"].as_u64().unwrap() as u32;
    let mut rows = Vec::new();
    for n in 0..frames {
        let truth = clip.truth(n).unwrap();
        let gain = truth
            .get("light_gain")
            .and_then(|v| v.as_f64())
            .unwrap_or(1.0);
        assert!(played || gain == 1.0, "identity-lit control: frame {n}");
        let cam = clip.camera(&truth).unwrap();
        let (pic, hash_ok) = clip.read_frame(n, &truth).unwrap();
        assert!(hash_ok);
        assert!(
            played || clip.matte(n).unwrap().iter().all(|m| *m == 0),
            "frame {n} has occluders"
        );
        let drawn: Vec<_> = session
            .regions
            .iter()
            .map(|r| plate::draw(&r.plate, &cam, &clip.surface, 0))
            .collect();
        let views: Vec<_> = drawn.iter().collect();
        let frame = FrameView::Planar16(PlanarFrame {
            width: pic.width,
            height: pic.height,
            y: &pic.y,
            cb: &pic.cb,
            cr: &pic.cr,
        });
        let raw = notele_matte::reference::raw_key(&frame, &session.lut);
        let (fit, detail) =
            plate::fit_correction_regions_checked_diagnostic(&frame, &views, &raw, &params)
                .unwrap();
        let range = detail.plate_range.clone().unwrap_or_default();
        rows.push(json!({
            "frame": n,
            "light_gain": gain,
            "applied": fit.correction.is_some(),
            "reason": if fit.correction.is_some() { "" } else { detail.failure_reason },
            "patches_used": fit.patches_used,
            "consensus_rejected": detail.consensus_rejected,
            "residual_budget_max_codes": detail.residual_budget_codes,
            "immaterial_ambiguity": fit.immaterial_ambiguity,
            "distance_codes": range.distance_codes,
            "box_distance_codes": range.box_distance_codes,
            "support_vertices": range.support_vertices,
            "spread_codes": range.spread_codes,
            "sensor_range_distance_codes": range.sensor_range_distance_codes,
            "sensor_range_spread_codes": range.sensor_range_spread_codes,
            "alternative_distance_codes": range.alternative_distance_codes,
            "support_distance_bounds_codes": range.support_distance_bounds_codes,
            "support_colours": range.support_colours,
            "plate_range_codes": range.plate_range_codes,
            "sensor_range_codes": range.sensor_range_codes,
            "proposal": detail.initial.map(|c| json!({"gain": c.gain, "offset": c.offset})),
            "alternative": detail.alternative.map(|c| json!({"gain": c.gain, "offset": c.offset})),
        }));
    }
    let report = json!({
        "clip": dir.file_name().unwrap().to_string_lossy(),
        "court": court,
        "d_lo": params.d_lo,
        "w_c": params.w_c,
        "scope": if played {
            "already-opened played clip; mechanism diagnostic, not acceptance"
        } else {
            "already-opened empty twin, identity lighting, zero occluders; control, not acceptance"
        },
        "frames": rows,
    });
    std::fs::write(
        std::env::var("NOTELE_RESET_DIAG_OUT").unwrap(),
        serde_json::to_string_pretty(&report).unwrap() + "\n",
    )
    .unwrap();
    let applied = rows.iter().filter(|r| r["applied"] == true).count();
    println!(
        "EMPTY_TWIN_CONTROL {} applied {applied}/{frames}",
        report["clip"]
    );
}

#[test]
#[ignore = "explicit timing of the plate colour support on already-opened clips; not acceptance"]
fn r16_plate_support_timing_on_the_largest_plates() {
    // R16 decision 1: per-frame cost of the checked fit with the plate-range
    // check over the plate colour support, and the support's build cost, on
    // already-opened played clips (NOTELE_R16_TIMING_CLIPS, colon-separated
    // relative paths under NOTELE_R16_TIMING_CLIP_ROOT; plates under
    // NOTELE_R16_TIMING_PLATES). Release build, one thread, wall clock.
    use std::time::Instant;
    let clip_root = PathBuf::from(std::env::var("NOTELE_R16_TIMING_CLIP_ROOT").unwrap());
    let plate_root = PathBuf::from(std::env::var("NOTELE_R16_TIMING_PLATES").unwrap());
    let root = crate::workspace::root().unwrap();
    let mut out = Vec::new();
    for rel in std::env::var("NOTELE_R16_TIMING_CLIPS").unwrap().split(':') {
        let dir = clip_root.join(rel);
        let mut clip = crate::matte::clip::SynthClip::open(&dir).unwrap();
        let court = clip.clip["preset"]["name"].as_str().unwrap().to_owned();
        let rs =
            crate::matte::eval::clip_regions(&clip.clip, &root.join("data/graphics/bb-test.toml"))
                .unwrap()
                .unwrap();
        let preset =
            crate::matte::load_preset(&root.join(format!("data/keyer/syn-{court}.toml"))).unwrap();
        let params = preset.difference.unwrap();
        let session = Session::from_dir(&plate_root.join(rel), &rs, &preset).unwrap();
        let mut plates = Vec::new();
        for r in &session.regions {
            let support = r.plate.support().expect("loaded plate has a support");
            let start = Instant::now();
            let rebuilt = plate::PlateSupport::of_plate(&r.plate).unwrap();
            let build_ms = start.elapsed().as_secs_f64() * 1e3;
            assert_eq!(&rebuilt, support.as_ref());
            plates.push(json!({
                "texels": r.plate.valid().iter().filter(|v| **v == 1).count(),
                "grid_colours": support.colours(),
                "vertices": support.vertices().len(),
                "build_ms": build_ms,
            }));
        }
        let frames = clip.clip["frames"].as_u64().unwrap() as u32;
        let mut fit_ms = Vec::new();
        let mut observe_ms = Vec::new();
        let mut applied = 0;
        for n in 0..frames {
            let truth = clip.truth(n).unwrap();
            let cam = clip.camera(&truth).unwrap();
            let (pic, _) = clip.read_frame(n, &truth).unwrap();
            let drawn: Vec<_> = session
                .regions
                .iter()
                .map(|r| plate::draw(&r.plate, &cam, &clip.surface, 0))
                .collect();
            let views: Vec<_> = drawn.iter().collect();
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let raw = notele_matte::reference::raw_key(&frame, &session.lut);
            let start = Instant::now();
            let fit = plate::fit_correction_regions_checked(&frame, &views, &raw, &params).unwrap();
            fit_ms.push(start.elapsed().as_secs_f64() * 1e3);
            applied += usize::from(fit.correction.is_some());
            // Baseline: the observation-only fit (same consensus and
            // feasibility search, no plate-range or materiality check).
            let start = Instant::now();
            let _ = plate::fit_correction_regions(&frame, &views, &raw).unwrap();
            observe_ms.push(start.elapsed().as_secs_f64() * 1e3);
        }
        let summary = |ms: &[f64]| {
            let mut sorted = ms.to_vec();
            sorted.sort_by(f64::total_cmp);
            let at = |q: f64| sorted[((sorted.len() - 1) as f64 * q).round() as usize];
            json!({
                "mean": ms.iter().sum::<f64>() / ms.len() as f64,
                "p50": at(0.5),
                "p99": at(0.99),
                "max": at(1.0),
            })
        };
        let row = json!({
            "clip": rel,
            "court": court,
            "plates": plates,
            "frames": frames,
            "applied": applied,
            "checked_fit_ms": summary(&fit_ms),
            "observation_fit_ms": summary(&observe_ms),
        });
        println!("R16_SUPPORT_TIMING {row}");
        out.push(row);
    }
    std::fs::write(
        std::env::var("NOTELE_RESET_DIAG_OUT").unwrap(),
        serde_json::to_string_pretty(&json!({
            "scope": "timing on already-opened clips; release build, one thread; not acceptance",
            "clips": out,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
}
