//! Offline hold/budget observations; all temporal decisions call the live fit/hold.
use super::*;

#[test]
fn r3_fixed_hold_observations_use_the_operator_bundle_surface() {
    // Pin the same fixed-view/surface wiring as eval::prepare_plates. Actual
    // post-freeze observations additionally reproduce the live fit and hold.
    let source = include_str!("r3_observe_tests.rs");
    let body = source
        .rsplit_once("\nfn r3_observe_holds_and_budgets() {")
        .unwrap()
        .1;
    assert!(body.contains("evidence.venue.surface.clone()"));
    assert!(body.contains("fixed_surface.as_ref().unwrap_or(&clip.surface)"));
    assert!(body.contains(".prepare(&pic, &cam, draw_surface)"));
}

#[test]
#[ignore = "explicit post-freeze rev3 hold observations; acceptance inputs only after pushed freeze"]
fn r3_observe_holds_and_budgets() {
    let manifest = input();
    let out = PathBuf::from(std::env::var("NOTELE_TUNING_OUTPUT").unwrap());
    std::fs::create_dir_all(&out).unwrap();
    for row in manifest["rows"].as_array().unwrap() {
        let preset =
            crate::matte::load_preset(Path::new(row["preset_path"].as_str().unwrap())).unwrap();
        assert_eq!(preset.revision, 3);
        let mut clip = SynthClip::open(Path::new(row["clip"].as_str().unwrap())).unwrap();
        let rs = eval::clip_regions(
            &clip.clip,
            &crate::workspace::root()
                .unwrap()
                .join("data/graphics/bb-test.toml"),
        )
        .unwrap()
        .unwrap();
        let mut fixed = None;
        let mut fixed_surface = None;
        let mut session = if let Some(path) = row["venue"].as_str() {
            let path = Path::new(path);
            let evidence = EvidenceSet::open(path, Path::new(".")).unwrap();
            let shot = row["shot"].as_str().unwrap();
            fixed = Some(evidence.fixed_camera_for_shot(shot).unwrap());
            fixed_surface = Some(evidence.venue.surface.clone());
            Session::from_venue(path, &evidence, shot, &preset).unwrap()
        } else {
            Session::from_dir(Path::new(row["plates"].as_str().unwrap()), &rs, &preset).unwrap()
        };
        let mut hold = LightingHold::default();
        let mut frames = Vec::new();
        let mut lengths = Vec::<u32>::new();
        let mut previous = false;
        for n in 0..clip.frames {
            let truth = clip.truth(n).unwrap();
            let truth_cam = clip.camera(&truth).unwrap();
            let cam = fixed.clone().unwrap_or_else(|| truth_cam.clone());
            let (pic, ok) = clip.read_frame(n, &truth).unwrap();
            assert!(ok);
            let draw_surface = fixed_surface.as_ref().unwrap_or(&clip.surface);
            let fitted = session.prepare(&pic, &cam, draw_surface).unwrap();
            let frame = FrameView::Planar16(PlanarFrame {
                width: pic.width,
                height: pic.height,
                y: &pic.y,
                cb: &pic.cb,
                cr: &pic.cr,
            });
            let views: Vec<_> = session
                .regions
                .iter()
                .map(|r| &r.cached.as_ref().unwrap().1)
                .collect();
            let raw = notele_matte::reference::raw_key(&frame, &session.lut);
            let (fit, detail) =
                plate::fit_correction_regions_diagnostic(&frame, &views, &raw).unwrap();
            assert_eq!(
                fit,
                plate::fit_correction_regions(&frame, &views, &raw).unwrap()
            );
            let state = hold.update(fit.correction);
            let mut reproduced = fitted.clone();
            reproduced.valid.fill(0);
            reproduced.y.fill(0.0);
            reproduced.cb.fill(0.0);
            reproduced.cr.fill(0.0);
            let mut oracle = reproduced.clone();
            for view in &views {
                correct_into(&mut reproduced, view, state.correction).unwrap();
                correct_into(&mut oracle, view, Correction::IDENTITY).unwrap();
            }
            assert_eq!(reproduced, fitted);
            let fp =
                footprint::footprint_regions(&truth_cam, &clip.surface, &clip.extent, Some(&rs), 0);
            let brightest = fp
                .mask
                .iter()
                .enumerate()
                .filter(|(i, v)| **v != 0 && oracle.valid[*i] != 0)
                .filter(|(i, _)| {
                    let [x, y] = fp.field_xy[*i].map(f64::from);
                    rs.iter().any(|r| {
                        (r.graphic[0]..=r.graphic[1]).contains(&x)
                            && (r.graphic[2]..=r.graphic[3]).contains(&y)
                    })
                })
                .map(|(i, _)| f64::from(oracle.y[i]))
                .fold(64.0, f64::max);
            let mut gain_equiv = 0.0_f64;
            for p in &detail.patches {
                if matches!(p.reason, "used" | "consensus_outlier") && p.plate_median[0] > 64.0 {
                    gain_equiv =
                        gain_equiv.max(p.consensus_budget_codes[0] / (p.plate_median[0] - 64.0));
                }
            }
            let truth_gain = truth["light_gain"].as_f64().unwrap_or(1.0);
            let unsupported = state.held_frames > 0;
            if unsupported {
                if previous {
                    *lengths.last_mut().unwrap() += 1;
                } else {
                    lengths.push(1);
                }
            }
            previous = unsupported;
            frames.push(json!({"frame":n,"truth_gain":truth_gain,"gain":state.correction.gain,"offset":state.correction.offset,"gain_error":(f64::from(state.correction.gain[0])-truth_gain).abs(),"held_frames":state.held_frames,"alarm":state.alarm,"reason":if !fit.unsupported_reason.is_empty(){fit.unsupported_reason}else{detail.failure_reason},"residual_budget_codes":detail.residual_budget_codes,"brightest_logo_Y":brightest,"budget_gain_equivalent":gain_equiv,"budget_logo_bias_codes":gain_equiv*(brightest-64.0)}));
        }
        let report = json!({"clip":row["clip"],"seed":clip.clip["seed"],"kind":row["kind"],"court":row["court"],"preset_sha256":crate::fileio::sha256(Path::new(row["preset_path"].as_str().unwrap())).unwrap(),"hold_events":lengths.len(),"unsupported_run_lengths":lengths,"plate_stats":session.stats.json(),"frames":frames});
        let id = clip.dir.file_name().unwrap().to_str().unwrap();
        std::fs::write(
            out.join(format!("{id}.json")),
            serde_json::to_string_pretty(&report).unwrap(),
        )
        .unwrap();
        eprintln!("HOLD_OBSERVATION {id}");
    }
}
